//! Format detection and metadata extraction.

use crate::ncch::Ncch;
use crate::ncsd::Ncsd;
use crate::reader::{ReadAt, read_array};
use crate::smdh::Smdh;
use crate::{invalid, le_u32};
use kitsune_errors::{ErrorKind, KitsuneError, Result};
use kitsune_types::{GameFormat, GameId, GameMetadata};
use sha2::{Digest, Sha256};

/// Result of inspecting a game file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inspection {
    /// Identity and descriptive metadata.
    pub metadata: GameMetadata,
    /// Product code from the NCCH header.
    pub product_code: String,
    /// Parsed SMDH, when the ExeFS has a valid `icon` file.
    pub smdh: Option<Smdh>,
}

/// Identifies the container type from magic numbers.
pub fn detect_format(src: &dyn ReadAt) -> Result<GameFormat> {
    if let Ok(m) = read_array::<4>(src, 0x100) {
        match &m {
            b"NCSD" => return Ok(GameFormat::Cci),
            b"NCCH" => return Ok(GameFormat::Cxi),
            _ => {}
        }
    }
    let head: [u8; 4] = read_array(src, 0).map_err(|_| invalid("file too small to identify"))?;
    if &head == b"3DSX" {
        return Ok(GameFormat::ThreeDsx);
    }
    if &head == b"\x7fELF" {
        return Ok(GameFormat::Elf);
    }
    if le_u32(&head, 0) == 0x2020 {
        return Ok(GameFormat::Cia);
    }
    Err(KitsuneError::new(
        ErrorKind::UnsupportedFormat,
        "unrecognised file format",
    ))
}

/// Streams the whole source through SHA-256 and returns lowercase hex.
pub fn sha256_hex(src: &dyn ReadAt) -> Result<String> {
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    let mut off = 0u64;
    while off < src.len() {
        let n = usize::try_from((src.len() - off).min(buf.len() as u64)).unwrap_or(buf.len());
        src.read_at(off, &mut buf[..n])?;
        hasher.update(&buf[..n]);
        off += n as u64;
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

/// Validates a CCI/CXI game file and extracts its metadata.
///
/// Encrypted content yields `UnsupportedEncryption`; CIA, 3DSX and ELF yield `UnsupportedFormat`
/// until they are implemented.
pub fn inspect(src: &dyn ReadAt) -> Result<Inspection> {
    let format = detect_format(src)?;
    let ncch = match format {
        GameFormat::Cci => {
            let ncsd = Ncsd::parse(src)?;
            let p0 = ncsd
                .partition(0)
                .ok_or_else(|| invalid("NCSD has no executable partition"))?;
            let ncch = Ncch::parse(src, p0.offset)?;
            if ncch.content_size > p0.size {
                return Err(invalid("NCCH content larger than its NCSD partition"));
            }
            ncch
        }
        GameFormat::Cxi => Ncch::parse(src, 0)?,
        other => {
            return Err(KitsuneError::new(
                ErrorKind::UnsupportedFormat,
                format!("{other:?} import is not implemented yet"),
            ));
        }
    };

    // Reading the ExeFS is where encryption is reported.
    let exefs = ncch.exefs(src)?;
    let smdh = match exefs.entry("icon") {
        Some(_) => Smdh::parse(&exefs.read_file(src, "icon")?).ok(),
        None => None,
    };

    let source_hash = sha256_hex(src)?;
    let preferred = smdh.as_ref().and_then(Smdh::preferred_title);
    let title = preferred.map_or_else(|| ncch.product_code.clone(), |t| t.short.clone());
    let publisher = preferred
        .map(|t| t.publisher.clone())
        .filter(|p| !p.is_empty());
    let game_id = GameId(format!("{:016x}-{}", ncch.program_id, &source_hash[..12]));

    Ok(Inspection {
        metadata: GameMetadata {
            game_id,
            title_id: Some(ncch.program_id),
            title,
            publisher,
            region: smdh.as_ref().and_then(Smdh::region_name),
            source_hash,
            format,
        },
        product_code: ncch.product_code,
        smdh,
    })
}
