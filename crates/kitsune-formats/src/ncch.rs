//! NCCH container (the content inside a `.cxi`, or partition 0 of an NCSD).

use crate::exefs::ExeFs;
use crate::exheader::ExHeader;
use crate::reader::{ReadAt, read_array};
use crate::romfs::RomFs;
use crate::{invalid, le_u16, le_u32, le_u64};
use kitsune_errors::{ErrorKind, KitsuneError, Result};

const HEADER_SIZE: usize = 0x200;
const FLAGS_OFFSET: usize = 0x188;
const MAX_UNIT_SHIFT: u8 = 6;
/// `flags[7]` bit meaning the content is not encrypted.
const FLAG_NO_CRYPTO: u8 = 0x04;
const EXHEADER_OFFSET: u64 = 0x200;

/// A byte range relative to the start of the NCCH.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Region {
    /// Offset from the NCCH start.
    pub offset: u64,
    /// Size in bytes.
    pub size: u64,
}

/// Parsed NCCH header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ncch {
    /// Absolute offset of the NCCH in the source.
    pub base: u64,
    /// Content size in bytes.
    pub content_size: u64,
    /// Partition ID.
    pub partition_id: u64,
    /// Program (title) ID.
    pub program_id: u64,
    /// Two-character maker code.
    pub maker_code: [u8; 2],
    /// Header version.
    pub version: u16,
    /// Product code, for example `CTR-P-XXXX`.
    pub product_code: String,
    /// The 8 flag bytes.
    pub flags: [u8; 8],
    /// Declared extended header size.
    pub exheader_size: u32,
    /// ExeFS region, if any.
    pub exefs: Option<Region>,
    /// RomFS region, if any.
    pub romfs: Option<Region>,
}

fn region(h: &[u8], at: usize, unit: u64, content_size: u64, what: &str) -> Result<Option<Region>> {
    let size_units = u64::from(le_u32(h, at + 4));
    if size_units == 0 {
        return Ok(None);
    }
    let offset = u64::from(le_u32(h, at)) * unit;
    let size = size_units * unit;
    let end = offset
        .checked_add(size)
        .ok_or_else(|| invalid(format!("{what} range overflows")))?;
    if offset < HEADER_SIZE as u64 || end > content_size {
        return Err(invalid(format!("{what} outside NCCH content"))
            .with_context("offset", format!("{offset:#x}"))
            .with_context("size", format!("{size:#x}")));
    }
    Ok(Some(Region { offset, size }))
}

impl Ncch {
    /// Parses the NCCH header at `base` in `src`.
    pub fn parse(src: &dyn ReadAt, base: u64) -> Result<Self> {
        let h: [u8; HEADER_SIZE] = read_array(src, base)?;
        if &h[0x100..0x104] != b"NCCH" {
            return Err(invalid("bad NCCH magic"));
        }
        let mut flags = [0u8; 8];
        flags.copy_from_slice(&h[FLAGS_OFFSET..FLAGS_OFFSET + 8]);
        if flags[6] > MAX_UNIT_SHIFT {
            return Err(invalid("unreasonable NCCH media unit size"));
        }
        let unit = 0x200u64 << flags[6];
        let content_size = u64::from(le_u32(&h, 0x104)) * unit;
        let available = src.len().saturating_sub(base);
        if content_size < HEADER_SIZE as u64 || content_size > available {
            return Err(invalid("NCCH content size is inconsistent with the file")
                .with_context("declared", format!("{content_size:#x}"))
                .with_context("available", format!("{available:#x}")));
        }

        let exheader_size = le_u32(&h, 0x180);
        if exheader_size != 0 && !(0x200..=0x10000).contains(&exheader_size) {
            return Err(invalid("unreasonable extended header size"));
        }

        let exefs = region(&h, 0x1A0, unit, content_size, "ExeFS")?;
        let romfs = region(&h, 0x1B0, unit, content_size, "RomFS")?;
        if let (Some(a), Some(b)) = (exefs, romfs)
            && a.offset < b.offset + b.size
            && b.offset < a.offset + a.size
        {
            return Err(invalid("ExeFS and RomFS overlap"));
        }

        let code = &h[0x150..0x160];
        let end = code.iter().position(|&c| c == 0).unwrap_or(code.len());
        Ok(Self {
            base,
            content_size,
            partition_id: le_u64(&h, 0x108),
            program_id: le_u64(&h, 0x118),
            maker_code: [h[0x110], h[0x111]],
            version: le_u16(&h, 0x112),
            product_code: String::from_utf8_lossy(&code[..end]).into_owned(),
            flags,
            exheader_size,
            exefs,
            romfs,
        })
    }

    /// Whether the content sections are encrypted (the no-crypto flag is not set).
    pub fn is_encrypted(&self) -> bool {
        self.flags[7] & FLAG_NO_CRYPTO == 0
    }

    fn require_plaintext(&self) -> Result<()> {
        if self.is_encrypted() {
            return Err(KitsuneError::new(
                ErrorKind::UnsupportedEncryption,
                "NCCH content is encrypted; decrypt the dump first",
            )
            .with_context("product_code", self.product_code.clone()));
        }
        Ok(())
    }

    /// Opens the ExeFS. Fails for encrypted content or when there is no ExeFS.
    pub fn exefs(&self, src: &dyn ReadAt) -> Result<ExeFs> {
        self.require_plaintext()?;
        let r = self.exefs.ok_or_else(|| invalid("NCCH has no ExeFS"))?;
        ExeFs::parse(src, self.base + r.offset, r.size)
    }

    /// Reads the system control info part of the extended header.
    pub fn exheader(&self, src: &dyn ReadAt) -> Result<ExHeader> {
        self.require_plaintext()?;
        if self.exheader_size == 0 {
            return Err(invalid("NCCH has no extended header"));
        }
        if EXHEADER_OFFSET + 0x400 > self.content_size {
            return Err(invalid("extended header outside NCCH content"));
        }
        let b: [u8; 0x400] = read_array(src, self.base + EXHEADER_OFFSET)?;
        ExHeader::parse(&b)
    }

    /// Reads ExeFS `.code`, decompressing it when the extended header says it is compressed.
    pub fn code(&self, src: &dyn ReadAt) -> Result<Vec<u8>> {
        let raw = self.exefs(src)?.read_file(src, ".code")?;
        if self.exheader(src)?.code_compressed {
            crate::blz::decompress(&raw)
        } else {
            Ok(raw)
        }
    }

    /// Opens the RomFS file tree. Fails for encrypted content or when there is no RomFS.
    pub fn romfs(&self, src: &dyn ReadAt) -> Result<RomFs> {
        self.require_plaintext()?;
        let r = self.romfs.ok_or_else(|| invalid("NCCH has no RomFS"))?;
        RomFs::parse(src, self.base + r.offset, r.size)
    }
}
