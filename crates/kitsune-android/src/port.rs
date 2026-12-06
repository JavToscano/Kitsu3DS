//! Generating a port: checking a game dump and laying out what the runtime needs in a
//! directory of the app's library.
//!
//! A port directory holds:
//! - `rom.3ds`: the dump. Cartridge images are padded to the size of the cartridge; only the
//!   part up to the end of the last partition is copied, and the rest of the file is a hole
//!   that takes no storage;
//! - `icon.png`: the title's 48x48 icon, when it has one, enlarged for the library (see
//!   [`crate::icon`]);
//! - `foretold.bin`: the graphics programs the game's files foretell (see
//!   [`kitsune_gpu::pica::foresee`]), which are linked for the device's graphics driver
//!   before the game is played ([`compile`], and again when a session starts if the driver
//!   has changed), so that the game does not stop to link them the first time it draws
//!   with each;
//! - `port.json`: the manifest (what the library shows, and the versions needed to tell whether
//!   a port must be generated again);
//! - later, written by the session: `save.bin` (the game's own save data), `states/` and
//!   `programs/` (the linked graphics programs).
//!
//! The directory is built under a temporary name and renamed at the end, so the library never
//! sees half a port.

use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};

use kitsune_formats::ncsd::Ncsd;
use kitsune_formats::{ReadAt, SeekSource};
use kitsune_gpu::pica::foresee::{Foreseer, Foretold};

/// The file of a port that holds the graphics programs its game's files foretell.
pub const FORETOLD: &str = "foretold.bin";

/// Version of the port layout. A port with another number has to be generated again.
pub const PORT_FORMAT: u32 = 1;

/// The stages of generating a port, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    /// Recognising the format and reading the title's metadata (this reads the whole file once,
    /// for its hash).
    Inspect = 0,
    /// Unpacking the executable and mapping it, as starting the game will.
    Executable = 1,
    /// Copying the game data into the library.
    Copy = 2,
    /// Reading the game's files for the graphics programs it will ask for.
    Shaders = 3,
    /// Writing the icon and the manifest.
    Finish = 4,
    /// Linking those programs for this device's graphics driver ([`compile`]): not part of
    /// [`generate`], whoever calls it does this afterwards.
    Compile = 5,
}

/// The graphics programs the files of the game in `source` foretell. `progress` is told how
/// many of the game's files have been read and how many there are, and says whether to go
/// on; told to stop, this fails.
pub fn foretell(
    source: &dyn ReadAt,
    progress: &mut dyn FnMut(usize, usize) -> bool,
) -> Result<Foretold, String> {
    let ncch = crate::loader::executable(source)?;
    let mut foreseer = Foreseer::default();
    // The game's own code holds material lists too: what it draws without a model.
    if let Ok(code) = ncch.code(source) {
        foreseer.take(&code);
    }
    // A title without files of its own has only its code.
    let files = ncch.romfs(source).map(|r| r.files).unwrap_or_default();
    for (i, file) in files.iter().enumerate() {
        if !progress(i, files.len()) {
            return Err("stopped".to_string());
        }
        let Ok(size) = usize::try_from(file.size) else {
            continue;
        };
        let mut data = vec![0u8; size];
        source
            .read_at(file.offset, &mut data)
            .map_err(|e| format!("cannot read the game data: {e}"))?;
        kitsune_formats::unpack::each_piece(&data, &mut |piece| foreseer.take(piece));
    }
    progress(files.len(), files.len());
    Ok(foreseer.foretold())
}

/// The programs foretold for the port in the directory `port`: those its file holds, or,
/// for a port made before ports had one (or whose file another version wrote), those read
/// now from its game data, which are then written there. `progress` as in [`foretell`].
pub fn foretold(port: &Path, progress: &mut dyn FnMut(usize, usize) -> bool) -> Option<Foretold> {
    let file = port.join(FORETOLD);
    let kept = std::fs::read(&file)
        .ok()
        .and_then(|bytes| Foretold::from_bytes(&bytes));
    if kept.is_some() {
        return kept;
    }
    let source = SeekSource::new(File::open(port.join("rom.3ds")).ok()?).ok()?;
    let foretold = foretell(&source, progress).ok()?;
    // Written beside and renamed: half a file would read as programs missing.
    let building = port.join(".foretold.building");
    let _ = std::fs::write(&building, foretold.to_bytes())
        .and_then(|()| std::fs::rename(&building, &file));
    Some(foretold)
}

/// Links the programs foretold for the port in `port` that this device's graphics driver
/// has not linked yet, with a renderer of its own (no game is running), and keeps them in
/// the port. `progress` is told how many are done and of how many, and says whether to go
/// on. Returns how many were linked; none where the driver gives no linked programs back.
pub fn compile(port: &Path, progress: &mut dyn FnMut(usize, usize) -> bool) -> usize {
    let foretold = std::fs::read(port.join(FORETOLD))
        .ok()
        .and_then(|bytes| Foretold::from_bytes(&bytes));
    let Some(foretold) = foretold else { return 0 };
    let Ok(mut renderer) = kitsune_gl::Renderer::headless_with_outputs(1, false, None) else {
        return 0;
    };
    if !renderer.keep_programs(&port.join("programs")) || !renderer.link_in_background() {
        return 0;
    }
    renderer.foretell(foretold.vertex, foretold.fragment);
    renderer.link_kept_sources(progress)
}

/// What the library knows about a port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    /// Title to show.
    pub title: String,
    /// Publisher, when the title names one.
    pub publisher: Option<String>,
    /// Region, when the title is locked to one.
    pub region: Option<String>,
    /// Product code (`CTR-P-XXXX`).
    pub product_code: String,
    /// Program id.
    pub program_id: u64,
    /// Lowercase hex SHA-256 of the dump the port was made from.
    pub source_hash: String,
    /// Bytes of game data copied.
    pub rom_size: u64,
    /// Whether the title has an icon.
    pub has_icon: bool,
}

impl Manifest {
    /// The directory name of this title's port inside the library.
    pub fn directory_name(&self) -> String {
        format!("{:016x}", self.program_id)
    }

    /// The manifest as JSON.
    pub fn to_json(&self) -> String {
        let text = |s: &Option<String>| s.as_deref().map_or("null".to_string(), json_string);
        format!(
            "{{\n  \"format\": {PORT_FORMAT},\n  \"runtime\": {},\n  \"execution\": \"interpreter\",\n  \
             \"title\": {},\n  \"publisher\": {},\n  \"region\": {},\n  \"product_code\": {},\n  \
             \"program_id\": \"{:016x}\",\n  \"source_sha256\": {},\n  \"rom_size\": {},\n  \
             \"has_icon\": {}\n}}\n",
            json_string(env!("CARGO_PKG_VERSION")),
            json_string(&self.title),
            text(&self.publisher),
            text(&self.region),
            json_string(&self.product_code),
            self.program_id,
            json_string(&self.source_hash),
            self.rom_size,
            self.has_icon
        )
    }
}

/// A string as a JSON literal.
pub fn json_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Generates the port of the dump `rom` inside `library`, replacing an earlier port of the same
/// title, and returns its directory and manifest. `progress` is told each stage as it starts
/// and, while copying, how far along it is (0.0..=1.0).
///
/// Only decrypted cartridge images (`.3ds`/`.cci`) are accepted; the errors say what is wrong
/// with anything else.
pub fn generate(
    rom: File,
    library: &Path,
    progress: &mut dyn FnMut(Stage, f32),
) -> Result<(PathBuf, Manifest), String> {
    progress(Stage::Inspect, 0.0);
    let source = SeekSource::new(rom).map_err(|e| format!("the file cannot be read: {e}"))?;
    let inspection = kitsune_formats::inspect(&source).map_err(|e| e.to_string())?;
    let ncsd = Ncsd::parse(&source)
        .map_err(|e| format!("only cartridge images (.3ds, .cci) can be made into a port: {e}"))?;
    let ncch = crate::loader::executable(&source)?;

    progress(Stage::Executable, 0.0);
    let process = crate::loader::load(&source)?;
    kitsune_kernel::KernelConfig::old3ds(process.system_mode)
        .map_err(|e| format!("this title needs a memory layout that is not supported: {e}"))?;

    // The image ends with its last partition; what follows is padding.
    let used = ncsd
        .partitions
        .iter()
        .map(|p| p.offset.saturating_add(p.size))
        .max()
        .unwrap_or(0);
    let rom_size = used.min(source.len());
    let icon = inspection.smdh.as_ref().map(|s| s.large_icon_image());
    let manifest = Manifest {
        title: inspection.metadata.title.trim().to_string(),
        publisher: inspection.metadata.publisher.clone(),
        region: inspection.metadata.region.clone(),
        product_code: inspection.product_code.clone(),
        program_id: ncch.program_id,
        source_hash: inspection.metadata.source_hash.clone(),
        rom_size,
        has_icon: icon.is_some(),
    };

    let target = library.join(manifest.directory_name());
    let building = library.join(format!(".{}.building", manifest.directory_name()));
    let io = |what: &str, e: std::io::Error| format!("{what}: {e}");
    let _ = std::fs::remove_dir_all(&building);
    std::fs::create_dir_all(&building).map_err(|e| io("cannot create the port's folder", e))?;
    let built = (|| {
        progress(Stage::Copy, 0.0);
        let mut output = File::create(building.join("rom.3ds"))
            .map_err(|e| io("cannot write the game data", e))?;
        let mut buffer = vec![0u8; 1 << 20];
        let mut copied = 0u64;
        while copied < rom_size {
            let want = usize::try_from((rom_size - copied).min(buffer.len() as u64))
                .unwrap_or(buffer.len());
            source
                .read_at(copied, &mut buffer[..want])
                .map_err(|e| format!("cannot read the game data: {e}"))?;
            output
                .write_all(&buffer[..want])
                .map_err(|e| io("cannot write the game data (is the storage full?)", e))?;
            copied += want as u64;
            progress(Stage::Copy, copied as f32 / rom_size.max(1) as f32);
        }
        // The image's header states its full size, so the file keeps it: the padding becomes a
        // hole at the end.
        output
            .set_len(source.len())
            .and_then(|()| output.sync_all())
            .map_err(|e| io("cannot write the game data", e))?;

        // What cannot be foretold is linked when the game first draws with it, as before.
        progress(Stage::Shaders, 0.0);
        let mut read = |done: usize, total: usize| {
            progress(Stage::Shaders, done as f32 / total.max(1) as f32);
            true
        };
        if let Ok(foretold) = foretell(&source, &mut read) {
            std::fs::write(building.join(FORETOLD), foretold.to_bytes()).map_err(|e| {
                io(
                    "cannot write the graphics programs (is the storage full?)",
                    e,
                )
            })?;
        }

        progress(Stage::Finish, 0.0);
        if let Some(icon) = &icon {
            std::fs::write(building.join("icon.png"), icon_png(icon))
                .map_err(|e| io("cannot write the icon", e))?;
        }
        std::fs::write(building.join("port.json"), manifest.to_json())
            .map_err(|e| io("cannot write the manifest", e))?;
        // A port generated again keeps the game's save data and the saved states, and what
        // does not depend on how it was generated: its cover and the linked programs.
        for kept in [
            "save.bin",
            "states",
            "settings.json",
            "cover.jpg",
            "programs",
        ] {
            let old = target.join(kept);
            if old.exists() {
                std::fs::rename(&old, building.join(kept))
                    .map_err(|e| io("cannot keep the earlier port's save data", e))?;
            }
        }
        let _ = std::fs::remove_dir_all(&target);
        std::fs::rename(&building, &target).map_err(|e| io("cannot finish the port", e))
    })();
    if let Err(e) = built {
        let _ = std::fs::remove_dir_all(&building);
        return Err(e);
    }
    Ok((target, manifest))
}

/// The file kept as a port's `icon.png`: the title's icon, enlarged.
fn icon_png(icon: &kitsune_formats::smdh::IconImage) -> Vec<u8> {
    let large = crate::icon::enlarge(icon);
    kitsune_formats::png::encode_rgba(large.width, large.height, &large.rgba)
}

/// Writes a port's `icon.png` again from the icon inside its `rom.3ds`. For ports made
/// before icons were enlarged; the port is otherwise left as it is. `Ok(false)` when the
/// title has no icon.
pub fn refresh_icon(port: &Path) -> Result<bool, String> {
    let source = File::open(port.join("rom.3ds"))
        .map_err(|e| format!("cannot open the game data: {e}"))
        .and_then(|f| SeekSource::new(f).map_err(|e| e.to_string()))?;
    let ncch = crate::loader::executable(&source)?;
    let Some((offset, size)) = ncch.exefs(&source).ok().and_then(|e| e.file_range("icon")) else {
        return Ok(false);
    };
    // An icon file is a few kilobytes; one that claims more is not one.
    let size = usize::try_from(size).ok().filter(|s| *s <= 1 << 20);
    let Some(size) = size else {
        return Ok(false);
    };
    let mut bytes = vec![0u8; size];
    source
        .read_at(offset, &mut bytes)
        .map_err(|e| format!("cannot read the icon: {e}"))?;
    let Ok(smdh) = kitsune_formats::smdh::Smdh::parse(&bytes) else {
        return Ok(false);
    };
    // Written beside and renamed, so the library never reads half a file.
    let building = port.join(".icon.png.building");
    std::fs::write(&building, icon_png(&smdh.large_icon_image()))
        .and_then(|()| std::fs::rename(&building, port.join("icon.png")))
        .map_err(|e| format!("cannot write the icon: {e}"))?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strings_are_escaped_for_json() {
        assert_eq!(
            json_string("a\"b\\c\nd\u{1}é"),
            "\"a\\\"b\\\\c\\nd\\u0001é\""
        );
    }

    #[test]
    fn the_manifest_names_what_the_library_shows() {
        let manifest = Manifest {
            title: "Zorro \"Lunar\"".into(),
            publisher: None,
            region: Some("USA".into()),
            product_code: "CTR-P-TEST".into(),
            program_id: 0x0004_0000_0012_3400,
            source_hash: "ab".into(),
            rom_size: 512,
            has_icon: true,
        };
        assert_eq!(manifest.directory_name(), "0004000000123400");
        let json = manifest.to_json();
        for part in [
            "\"format\": 1",
            "\"execution\": \"interpreter\"",
            "\"title\": \"Zorro \\\"Lunar\\\"\"",
            "\"publisher\": null",
            "\"region\": \"USA\"",
            "\"program_id\": \"0004000000123400\"",
            "\"rom_size\": 512",
            "\"has_icon\": true",
        ] {
            assert!(json.contains(part), "{part} in {json}");
        }
    }
}
