//! `fs:USER`, the filesystem service, and the file sessions it hands out.
//!
//! Layouts follow the public 3dbrew pages for each command. Implemented: session set-up
//! (`InitializeWithSdkVersion`, `SetPriority`), `OpenFileDirectly` for the process's own RomFS
//! (archive `0x3`, "SelfNCCH") and the file commands `GetSize`, `Read`, `Close`, `SetPriority`;
//! `OpenArchive`/`OpenFile` on SelfNCCH for the RomFS and the ExeFS `icon`; and the save-data
//! archives (see `save_command`).

use crate::savedata::{self, FormatInfo, SharedSave};
use kitsune_errors::Result;
use kitsune_formats::ReadAt;
use kitsune_kernel::{HleService, IpcRequest, IpcResponse, ResultCode, ServiceContext};
use std::collections::HashMap;
use std::sync::Arc;

/// Appends an `fs` command to `/tmp/kitsu-fs.log` when `KITSUNE_FS_TRACE` is set (debugging aid,
/// written to a file so a frontend without a captured terminal can still be inspected).
fn trace(request: &IpcRequest) {
    if std::env::var_os("KITSUNE_FS_TRACE").is_none() {
        return;
    }
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open("/tmp/kitsu-fs.log")
    {
        use std::io::Write;
        let _ = writeln!(
            f,
            "cmd {:#06x} n={:x?} t={:x?}",
            request.command_id, request.normal, request.translate
        );
    }
}

/// Builds the reply of a save-data secure-value get: result, whether it exists, the gamecard
/// override flag, and the 64-bit value.
fn secure_value_reply(id: u16, map: &HashMap<u32, u64>, slot: u32) -> Option<IpcResponse> {
    let value = map.get(&slot).copied().unwrap_or(0);
    let exists = u32::from(map.contains_key(&slot));
    Some(IpcResponse::new(
        id,
        &[
            ResultCode::SUCCESS.0,
            exists,
            0,
            value as u32,
            (value >> 32) as u32,
        ],
        &[],
    ))
}

mod cmd {
    pub const OPEN_FILE_DIRECTLY: u16 = 0x0803;
    pub const INITIALIZE: u16 = 0x0801;
    pub const INITIALIZE_WITH_SDK_VERSION: u16 = 0x0861;
    pub const SET_PRIORITY: u16 = 0x0862;
    pub const GET_PRIORITY: u16 = 0x0863;
    pub const OPEN_FILE: u16 = 0x0802;
    pub const DELETE_FILE: u16 = 0x0804;
    pub const RENAME_FILE: u16 = 0x0805;
    pub const RENAME_DIRECTORY: u16 = 0x080A;
    pub const DELETE_DIRECTORY: u16 = 0x0806;
    pub const DELETE_DIRECTORY_RECURSIVELY: u16 = 0x0807;
    pub const CREATE_FILE: u16 = 0x0808;
    pub const CREATE_DIRECTORY: u16 = 0x0809;
    pub const OPEN_ARCHIVE: u16 = 0x080C;
    pub const CONTROL_ARCHIVE: u16 = 0x080D;
    pub const CLOSE_ARCHIVE: u16 = 0x080E;
    pub const GET_FREE_BYTES: u16 = 0x0812;
    pub const GET_FORMAT_INFO: u16 = 0x0845;
    pub const CREATE_EXT_SAVE_DATA: u16 = 0x0851;
    pub const GET_CARD_TYPE: u16 = 0x0813;
    pub const IS_SDMC_DETECTED: u16 = 0x0817;
    pub const IS_SDMC_WRITABLE: u16 = 0x0818;
    pub const CARD_SLOT_IS_INSERTED: u16 = 0x0821;
    pub const GET_SPECIAL_CONTENT_INDEX: u16 = 0x083A;
    pub const DELETE_EXT_SAVE_DATA: u16 = 0x0852;
    pub const CREATE_SYSTEM_SAVE_DATA: u16 = 0x0856;
    pub const DELETE_SYSTEM_SAVE_DATA: u16 = 0x0857;
    pub const OPEN_DIRECTORY: u16 = 0x080B;
    pub const FORMAT_SAVE_DATA: u16 = 0x084C;
    pub const SET_SAVE_DATA_SECURE_VALUE_OLD: u16 = 0x0865;
    pub const GET_SAVE_DATA_SECURE_VALUE_OLD: u16 = 0x0866;
    pub const CONTROL_SECURE_SAVE: u16 = 0x0867;
    pub const SET_THIS_SAVE_DATA_SECURE_VALUE: u16 = 0x086E;
    pub const GET_THIS_SAVE_DATA_SECURE_VALUE: u16 = 0x086F;
    pub const SET_SAVE_DATA_SECURE_VALUE: u16 = 0x0875;
    pub const GET_SAVE_DATA_SECURE_VALUE: u16 = 0x0876;
}

/// Command IDs of file sessions.
mod file_cmd {
    pub const READ: u16 = 0x0802;
    pub const GET_SIZE: u16 = 0x0804;
    pub const CLOSE: u16 = 0x0808;
    pub const SET_PRIORITY: u16 = 0x080A;
}

/// Archive id of "SelfNCCH": the running title's own RomFS/ExeFS.
pub const ARCHIVE_SELF_NCCH: u32 = 0x0000_0003;
/// Path type `EMPTY`.
const PATH_EMPTY: u32 = 1;
/// Path type `BINARY`.
const PATH_BINARY: u32 = 2;
/// Open flag: read.
const OPEN_READ: u32 = 1;
/// Error documented for opening SelfNCCH with the file-path access types 1 and 3.
const SELF_NCCH_ACCESS_ERROR: ResultCode = ResultCode(0xE0E0_46BE);
/// Archive id of "Title access": NCCH contents of any installed title (by program id).
pub const ARCHIVE_TITLE_ACCESS: u32 = 0x2345_678A;
/// Returned when a requested title, file or archive does not exist ("Object doesn't exist",
/// documented on 3dbrew; also used for titles missing from the database).
pub const NOT_FOUND: ResultCode = ResultCode(0xC880_4478);
/// Archive id of the running title's save data.
pub const ARCHIVE_SAVE_DATA: u32 = 0x0000_0004;
/// Largest read served in one request.
const MAX_READ: u32 = 64 << 20;

/// The level-3 RomFS image of the running title: where its bytes are in the game file.
#[derive(Clone)]
pub struct RomImage {
    source: Arc<dyn ReadAt + Send + Sync>,
    offset: u64,
    size: u64,
    /// Offset and size of the ExeFS `icon` file (the title's SMDH) inside `source`, when known.
    icon: Option<(u64, u64)>,
}

impl RomImage {
    /// Adds the location of the ExeFS `icon` file inside the source, so the title can read its
    /// own SMDH through the SelfNCCH archive.
    #[must_use]
    pub fn with_icon(mut self, offset: u64, size: u64) -> Self {
        self.icon = Some((offset, size));
        self
    }

    /// The `icon` file as an image of its own.
    fn icon_image(&self) -> Option<Self> {
        self.icon.map(|(offset, size)| Self {
            source: self.source.clone(),
            offset,
            size,
            icon: None,
        })
    }

    /// Describes the level-3 image at `offset`, `size` bytes long, inside `source`.
    pub fn new(source: Arc<dyn ReadAt + Send + Sync>, offset: u64, size: u64) -> Self {
        Self {
            source,
            offset,
            size,
            icon: None,
        }
    }
}

/// The filesystem service.
#[derive(Default)]
pub struct Fs {
    rom: Option<RomImage>,
    /// SDK version given to `InitializeWithSdkVersion`.
    pub sdk_version: Option<u32>,
    /// Process id given with the initialisation.
    pub process_id: Option<u32>,
    /// Priority given to `SetPriority`.
    pub priority: Option<u32>,
    /// The title's save data.
    save: SharedSave,
    /// Open archives: handle -> archive id.
    archives: HashMap<u64, SharedSave>,
    /// Lazily created, pre-formatted stores for ExtSaveData-style archives, by archive id.
    extra: HashMap<u32, SharedSave>,
    next_archive: u64,
    /// Save-data "secure values" (anti-tampering), stored in memory by slot so a title's
    /// set/verify round-trip succeeds within the session.
    secure: HashMap<u32, u64>,
    /// Stores read from a snapshot, by the identity they had when it was written, so restored
    /// file sessions share them again.
    restored: HashMap<u64, SharedSave>,
    /// Identity given to the most recently created store.
    next_store: u64,
    /// Host file the title's save data and secure values are kept in, when there is one.
    save_file: Option<std::path::PathBuf>,
    /// System archives a title may open by program id, as level-3 RomFS images.
    system: HashMap<u64, RomImage>,
}

/// First bytes of a save file written by [`Fs::persist`].
const SAVE_FILE_MAGIC: &[u8; 8] = b"K3DSSAV1";

/// Creates an empty store with the next free identity.
fn new_store(next: &mut u64) -> SharedSave {
    *next += 1;
    let store = SharedSave::default();
    if let Ok(mut s) = store.lock() {
        s.id = *next;
    }
    store
}

/// Identity of a shared store (see `SaveStorage::id`).
fn store_id(store: &SharedSave) -> u64 {
    store.lock().map_or(u64::MAX, |s| s.id)
}

fn write_store(w: &mut kitsune_memory::state::Writer, store: &SharedSave) -> Result<()> {
    w.put(&store_id(store));
    w.put(&*store.lock().map_err(poisoned)?);
    Ok(())
}

impl Fs {
    /// Service name.
    pub const NAME: &'static str = "fs:USER";

    /// Creates the service. Without a [`RomImage`] the SelfNCCH archive cannot be opened.
    pub fn new(rom: Option<RomImage>) -> Self {
        let mut fs = Self {
            rom,
            ..Self::default()
        };
        let mii = crate::mii::level3(crate::mii::FILE, &crate::mii::resource());
        let size = mii.len() as u64;
        fs.system
            .insert(crate::mii::PROGRAM, RomImage::new(Arc::new(mii), 0, size));
        if std::env::var_os("KITSUNE_SAVE_PREFORMAT").is_some()
            && let Ok(mut s) = fs.save.lock()
        {
            s.format(FormatInfo {
                block_size: 0x200,
                directories: 0,
                files: 0,
                duplicate: false,
            });
        }
        fs
    }

    /// Keeps the title's save data in the host file `path`: what the file holds, if it exists,
    /// becomes the save data now, and the file is rewritten whenever the title commits, formats
    /// or closes its save archive. A file that cannot be read is reported and left alone until
    /// the title saves again.
    pub fn with_save_file(mut self, path: impl Into<std::path::PathBuf>) -> Self {
        let path = path.into();
        match std::fs::read(&path) {
            Ok(data) => match Self::parse_save_file(&data) {
                Ok((mut storage, secure)) => {
                    storage.id = 0;
                    self.save = Arc::new(std::sync::Mutex::new(storage));
                    self.secure = secure;
                }
                Err(e) => eprintln!("save file {} is not usable: {e}", path.display()),
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => eprintln!("cannot read save file {}: {e}", path.display()),
        }
        self.save_file = Some(path);
        self
    }

    fn parse_save_file(data: &[u8]) -> Result<(savedata::SaveStorage, HashMap<u32, u64>)> {
        let mut r = kitsune_memory::state::Reader::new(data);
        if r.bytes(SAVE_FILE_MAGIC.len())? != SAVE_FILE_MAGIC {
            return Err(kitsune_memory::state::invalid("save file header"));
        }
        Ok((r.get()?, r.get()?))
    }

    /// Writes the title's save data to the save file, if there is one. The file is replaced in
    /// one step so an interrupted write leaves the previous save. Failures are reported, not
    /// returned: the title's save succeeded as far as it can tell either way.
    fn persist(&self) {
        let Some(path) = &self.save_file else {
            return;
        };
        let Ok(storage) = self.save.lock() else {
            return;
        };
        let mut w = kitsune_memory::state::Writer::new();
        w.bytes(SAVE_FILE_MAGIC);
        w.put(&*storage);
        w.put(&self.secure);
        drop(storage);
        let tmp = path.with_extension("tmp");
        if let Err(e) =
            std::fs::write(&tmp, w.into_bytes()).and_then(|()| std::fs::rename(&tmp, path))
        {
            eprintln!("cannot write save file {}: {e}", path.display());
        }
    }

    /// Whether archive handle `h` is the title's save data.
    fn is_title_save(&self, h: u64) -> bool {
        self.archives
            .get(&h)
            .is_some_and(|store| Arc::ptr_eq(store, &self.save))
    }

    /// `OpenFileDirectly(transaction, archive id, archive path type/size, file path type/size,
    /// flags, attributes)` with the two path buffers in the translate parameters.
    fn open_file_directly(
        &mut self,
        request: &IpcRequest,
        ctx: &mut ServiceContext<'_>,
    ) -> Result<IpcResponse> {
        let id = cmd::OPEN_FILE_DIRECTLY;
        let [
            _transaction,
            archive,
            archive_path_type,
            archive_path_size,
            file_path_type,
            file_path_size,
            flags,
            _attributes,
        ] = request.normal[..]
        else {
            return Ok(ctx.unsupported_command(Self::NAME, request));
        };
        let (a_desc, a_ptr, f_desc, f_ptr) = (
            request.translate[0],
            request.translate[1],
            request.translate[2],
            request.translate[3],
        );
        if a_desc != (archive_path_size << 14) | 0x802
            || f_desc != (file_path_size << 14) | 2
            || archive_path_size > 0x1000
            || file_path_size > 0x1000
        {
            return Ok(ctx.unsupported_command(Self::NAME, request));
        }
        let file_path = ctx.mem.read_bytes(f_ptr, file_path_size as usize)?;
        let _archive_path = ctx.mem.read_bytes(a_ptr, archive_path_size as usize)?;

        // The running title's own RomFS, opened read-only, and the system archives there are.
        let mut kind = ROMFS_FILE;
        let image = match (archive, archive_path_type, file_path_type, &self.rom) {
            (ARCHIVE_SELF_NCCH, PATH_EMPTY, PATH_BINARY, Some(rom))
                if file_path.len() == 12 && flags == OPEN_READ =>
            {
                // The first word selects what to open: 0 is the base title's RomFS; 1 and 3 are
                // documented errors; anything not listed here is not available.
                match u32::from_le_bytes([file_path[0], file_path[1], file_path[2], file_path[3]]) {
                    // 5 is the RomFS as an installed update leaves it: with no update, the
                    // title's own.
                    0 | 5 => rom.clone(),
                    1 | 3 => return Ok(IpcResponse::result(id, SELF_NCCH_ACCESS_ERROR)),
                    // 2 is the ExeFS, with the file's name in the eight bytes that follow.
                    2 if &file_path[4..] == b"icon\0\0\0\0" && rom.icon_image().is_some() => {
                        kind = ICON_FILE;
                        rom.icon_image().unwrap_or_else(|| rom.clone())
                    }
                    _ => {
                        ctx.log(
                            Self::NAME,
                            format!("OpenFileDirectly on SelfNCCH {file_path:02x?}: not available"),
                        );
                        return Ok(IpcResponse::result(id, NOT_FOUND));
                    }
                }
            }
            // The only other titles there are are the system archives given to the service.
            (ARCHIVE_TITLE_ACCESS, PATH_BINARY, PATH_BINARY, _) => {
                let program = _archive_path
                    .get(..8)
                    .map_or(0, |b| u64::from_le_bytes(b.try_into().unwrap_or([0; 8])));
                match self.system.get(&program) {
                    Some(image) => {
                        kind = MII_FILE;
                        image.clone()
                    }
                    None => {
                        ctx.log(
                            Self::NAME,
                            format!("title access to {program:016x}: not installed"),
                        );
                        return Ok(IpcResponse::result(id, NOT_FOUND));
                    }
                }
            }
            _ => {
                ctx.log(
                    Self::NAME,
                    format!(
                        "OpenFileDirectly archive {archive:#x} (path type {archive_path_type}) {:02x?} file (path type {file_path_type}) {file_path:02x?} flags {flags:#x}",
                        _archive_path
                    ),
                );
                return Ok(ctx.unsupported_command(Self::NAME, request));
            }
        };
        let handle = ctx.open_session(Box::new(RomFsFile { image, kind }));
        // Reply: result, "move one handle" descriptor, file session handle.
        Ok(IpcResponse::new(
            id,
            &[ResultCode::SUCCESS.0],
            &[0x10, handle],
        ))
    }
}

/// Free bytes reported for the save archive (the real value depends on its format; this is a
/// fixed, generous figure).
const SAVE_FREE_BYTES: u64 = 0x0100_0000;

/// Reads the path described by an (`type`, `size`, static descriptor, pointer) group.
fn read_path(
    ctx: &ServiceContext<'_>,
    kind: u32,
    size: u32,
    desc: u32,
    ptr: u32,
) -> Option<String> {
    if desc != (size << 14) | 2 || size > 0x1000 {
        return None;
    }
    let bytes = ctx.mem.read_bytes(ptr, size as usize).ok()?;
    match kind {
        // ASCII
        3 => Some(
            bytes
                .iter()
                .take_while(|&&b| b != 0)
                .map(|&b| b as char)
                .collect(),
        ),
        // UTF-16
        4 => {
            let units: Vec<u16> = bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_le_bytes(*c))
                .take_while(|&u| u != 0)
                .collect();
            Some(String::from_utf16_lossy(&units))
        }
        // EMPTY
        1 => Some(String::new()),
        _ => None,
    }
}

/// The handle every open of the SelfNCCH archive gets (it has no state to tell opens apart). Save
/// archive handles count up from 1 and never reach it.
const SELF_NCCH_HANDLE: u64 = 0x5E1F_0000_0000_0003;

/// The 64-bit archive handle at `normal[at..at + 2]`.
fn raw_handle(normal: &[u32], at: usize) -> Option<u64> {
    Some(u64::from(*normal.get(at)?) | (u64::from(*normal.get(at + 1)?) << 32))
}

impl Fs {
    fn archive_handle(&self, request: &IpcRequest, at: usize) -> Option<u64> {
        let h =
            u64::from(*request.normal.get(at)?) | (u64::from(*request.normal.get(at + 1)?) << 32);
        self.archives.contains_key(&h).then_some(h)
    }

    /// The save-data commands. Returns `Ok(None)` when the command is not one of them or its
    /// shape is unexpected (the caller reports it).
    fn save_command(
        &mut self,
        request: &IpcRequest,
        ctx: &mut ServiceContext<'_>,
    ) -> Result<Option<IpcResponse>> {
        let id = request.command_id;
        let (n, t) = (&request.normal, &request.translate);
        let result = |code: ResultCode| Some(IpcResponse::result(id, code));
        let r2c = |r: std::result::Result<(), ResultCode>| match r {
            Ok(()) => ResultCode::SUCCESS,
            Err(c) => c,
        };
        Ok(match id {
            // GetFormatInfo(archive id, path type, path size) -> total size, directories, files, duplicate
            cmd::GET_FORMAT_INFO if n.len() == 3 && t.len() == 2 => {
                let store = match n[0] {
                    ARCHIVE_SAVE_DATA => self.save.clone(),
                    // A title's own ExtSaveData does not exist until the title creates it.
                    6 => match self.extra.get(&6) {
                        Some(store) => store.clone(),
                        None => return Ok(result(NOT_FOUND)),
                    },
                    7..=8 => {
                        // ExtSaveData-style archives exist, empty and formatted, once opened.
                        self.extra.get(&n[0]).cloned().unwrap_or_else(|| {
                            let s = new_store(&mut self.next_store);
                            if let Ok(mut g) = s.lock() {
                                g.format(FormatInfo {
                                    block_size: 0x200,
                                    directories: 0x1000,
                                    files: 0x1000,
                                    duplicate: false,
                                });
                            }
                            self.extra.insert(n[0], s.clone());
                            s
                        })
                    }
                    _ => return Ok(result(savedata::INVALID_PATH)),
                };
                let info = store.lock().map_err(poisoned)?.format_info();
                match info {
                    Some(f) => Some(IpcResponse::new(
                        id,
                        &[
                            ResultCode::SUCCESS.0,
                            0,
                            f.directories,
                            f.files,
                            u32::from(f.duplicate),
                        ],
                        &[],
                    )),
                    None => result(savedata::NOT_FORMATTED),
                }
            }
            // FormatSaveData(archive id, path type/size, block size, directories, files,
            // directory buckets, file buckets, duplicate)
            cmd::FORMAT_SAVE_DATA if n.len() == 9 && t.len() == 2 => {
                if n[0] != ARCHIVE_SAVE_DATA || !matches!(n[3], 0x200 | 0x1000) {
                    return Ok(result(savedata::INVALID_PATH));
                }
                ctx.log(
                    Self::NAME,
                    format!(
                        "FormatSaveData block {:#x} dirs {} files {} buckets {}/{} duplicate {}",
                        n[3],
                        n[4],
                        n[5],
                        n[6],
                        n[7],
                        n[8] & 0xFF
                    ),
                );
                self.save.lock().map_err(poisoned)?.format(FormatInfo {
                    block_size: n[3],
                    directories: n[4],
                    files: n[5],
                    duplicate: n[8] & 0xFF != 0,
                });
                self.persist();
                result(ResultCode::SUCCESS)
            }
            // OpenArchive(SelfNCCH, empty path): the running title's own content. Every open gets
            // the same handle, so nothing needs tracking.
            cmd::OPEN_ARCHIVE
                if n.len() == 3
                    && t.len() == 2
                    && n[0] == ARCHIVE_SELF_NCCH
                    && n[1] == PATH_EMPTY
                    && self.rom.is_some() =>
            {
                Some(IpcResponse::new(
                    id,
                    &[
                        ResultCode::SUCCESS.0,
                        SELF_NCCH_HANDLE as u32,
                        (SELF_NCCH_HANDLE >> 32) as u32,
                    ],
                    &[],
                ))
            }
            cmd::CLOSE_ARCHIVE
                if n.len() == 2 && t.is_empty() && raw_handle(n, 0) == Some(SELF_NCCH_HANDLE) =>
            {
                result(ResultCode::SUCCESS)
            }
            // OpenFile on the SelfNCCH archive: the binary path's first word selects the content,
            // as in `OpenFileDirectly`. Only the RomFS (0), read-only, is available.
            cmd::OPEN_FILE
                if n.len() == 7 && t.len() == 2 && raw_handle(n, 1) == Some(SELF_NCCH_HANDLE) =>
            {
                let (kind, size, flags) = (n[3], n[4], n[5]);
                if kind != PATH_BINARY || size > 0x1000 || t[0] != (size << 14) | 2 {
                    return Ok(None);
                }
                let path = ctx.mem.read_bytes(t[1], size as usize)?;
                let selector = path
                    .get(..4)
                    .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
                // Selector 2 is the ExeFS, with the file name in the following eight bytes.
                let icon = self.rom.as_ref().and_then(RomImage::icon_image);
                let file = match (selector, &self.rom) {
                    _ if path.len() != 12 || flags != OPEN_READ => None,
                    (Some(0), Some(rom)) => Some((rom.clone(), ROMFS_FILE)),
                    (Some(2), _) if &path[4..] == b"icon\0\0\0\0" => icon.map(|i| (i, ICON_FILE)),
                    _ => None,
                };
                match file {
                    Some((image, kind)) => {
                        let handle = ctx.open_session(Box::new(RomFsFile { image, kind }));
                        Some(IpcResponse::new(
                            id,
                            &[ResultCode::SUCCESS.0],
                            &[0x10, handle],
                        ))
                    }
                    None => {
                        ctx.log(
                            Self::NAME,
                            format!(
                                "OpenFile on SelfNCCH {path:02x?} flags {flags:#x}: not available"
                            ),
                        );
                        result(NOT_FOUND)
                    }
                }
            }
            // OpenArchive(archive id, path type, path size) -> archive handle (u64)
            cmd::OPEN_ARCHIVE if n.len() == 3 && t.len() == 2 && n[0] == ARCHIVE_SAVE_DATA => {
                if self.save.lock().map_err(poisoned)?.format_info().is_none() {
                    return Ok(result(savedata::NOT_FORMATTED));
                }
                self.next_archive += 1;
                let handle = self.next_archive;
                self.archives.insert(handle, self.save.clone());
                Some(IpcResponse::new(
                    id,
                    &[ResultCode::SUCCESS.0, handle as u32, (handle >> 32) as u32],
                    &[],
                ))
            }
            // ExtSaveData (6), shared ExtSaveData (7) and SystemSaveData (8): empty, already
            // formatted stores, one per archive id (the path selecting a particular save is
            // ignored).
            cmd::OPEN_ARCHIVE
                if n.len() == 3
                    && t.len() == 2
                    && (matches!(n[0], 7..=8) || (n[0] == 6 && self.extra.contains_key(&6))) =>
            {
                let store = self
                    .extra
                    .entry(n[0])
                    .or_insert_with(|| {
                        let s = new_store(&mut self.next_store);
                        if let Ok(mut g) = s.lock() {
                            g.format(FormatInfo {
                                block_size: 0x200,
                                directories: 0x1000,
                                files: 0x1000,
                                duplicate: false,
                            });
                        }
                        s
                    })
                    .clone();
                ctx.log(Self::NAME, format!("OpenArchive {:#x}: empty store", n[0]));
                self.next_archive += 1;
                let handle = self.next_archive;
                self.archives.insert(handle, store);
                Some(IpcResponse::new(
                    id,
                    &[ResultCode::SUCCESS.0, handle as u32, (handle >> 32) as u32],
                    &[],
                ))
            }
            // SDMC (9) and the BOSS ExtSaveData (0x12345678) do not exist in this environment.
            cmd::OPEN_ARCHIVE
                if n.len() == 3 && t.len() == 2 && matches!(n[0], 6..=9 | 0x1234_5678) =>
            {
                ctx.log(
                    Self::NAME,
                    format!("OpenArchive {:#x}: not available", n[0]),
                );
                result(NOT_FOUND)
            }
            // CreateExtSaveData(info (4 words), directories, files, size limit u64, SMDH size,
            // SMDH buffer): the extdata (all of them share one store here) now exists and is empty.
            cmd::CREATE_EXT_SAVE_DATA if n.len() == 9 && t.len() == 2 => {
                ctx.log(
                    Self::NAME,
                    format!(
                        "CreateExtSaveData media {} id {:#x}:{:#x} dirs {} files {}",
                        n[0], n[2], n[1], n[4], n[5]
                    ),
                );
                let store = new_store(&mut self.next_store);
                if let Ok(mut g) = store.lock() {
                    g.format(FormatInfo {
                        block_size: 0x200,
                        directories: n[4],
                        files: n[5],
                        duplicate: false,
                    });
                }
                self.extra.insert(6, store);
                result(ResultCode::SUCCESS)
            }
            // OpenDirectory(handle, path type/size) -> directory session
            cmd::OPEN_DIRECTORY if n.len() == 4 && t.len() == 2 => {
                let (Some(h), Some(path)) = (
                    self.archive_handle(request, 0),
                    read_path(ctx, n[2], n[3], t[0], t[1]),
                ) else {
                    return Ok(None);
                };
                let listing = self.archives[&h].lock().map_err(poisoned)?.list(&path);
                match listing {
                    None => result(savedata::NOT_FOUND),
                    Some(entries) => {
                        let handle = ctx.open_session(Box::new(SaveDirectory { entries, next: 0 }));
                        Some(IpcResponse::new(
                            id,
                            &[ResultCode::SUCCESS.0],
                            &[0x10, handle],
                        ))
                    }
                }
            }
            // CloseArchive(handle)
            cmd::CLOSE_ARCHIVE if n.len() == 2 && t.is_empty() => {
                match self.archive_handle(request, 0) {
                    Some(h) => {
                        if self.is_title_save(h) {
                            self.persist();
                        }
                        self.archives.remove(&h);
                        result(ResultCode::SUCCESS)
                    }
                    None => return Ok(None),
                }
            }
            // ControlArchive(handle, action, in size, out size, buffers): commit and friends are
            // accepted; on the title's save data they flush it to the save file.
            cmd::CONTROL_ARCHIVE if n.len() == 5 && t.len() == 4 => {
                match self.archive_handle(request, 0) {
                    Some(h) => {
                        if self.is_title_save(h) {
                            self.persist();
                        }
                        result(ResultCode::SUCCESS)
                    }
                    None => return Ok(None),
                }
            }
            // GetFreeBytes(handle) -> u64
            cmd::GET_FREE_BYTES if n.len() == 2 => match self.archive_handle(request, 0) {
                Some(_) => Some(IpcResponse::new(
                    id,
                    &[
                        ResultCode::SUCCESS.0,
                        SAVE_FREE_BYTES as u32,
                        (SAVE_FREE_BYTES >> 32) as u32,
                    ],
                    &[],
                )),
                None => return Ok(None),
            },
            // Save-data "secure values" (anti-tampering). A title stores a value tied to the save
            // and verifies it on load; keeping the value in memory lets a set/get round-trip
            // succeed so a legitimate save is not rejected.
            cmd::SET_THIS_SAVE_DATA_SECURE_VALUE if n.len() == 3 => {
                self.secure
                    .insert(n[0], u64::from(n[1]) | (u64::from(n[2]) << 32));
                // The title sets the value after committing the save it belongs to: a file
                // holding the new save with the old value reads as a rolled-back save.
                self.persist();
                result(ResultCode::SUCCESS)
            }
            cmd::GET_THIS_SAVE_DATA_SECURE_VALUE if n.len() == 1 => {
                secure_value_reply(id, &self.secure, n[0])
            }
            cmd::SET_SAVE_DATA_SECURE_VALUE | cmd::SET_SAVE_DATA_SECURE_VALUE_OLD
                if n.len() >= 5 =>
            {
                self.secure
                    .insert(n[2], u64::from(n[3]) | (u64::from(n[4]) << 32));
                self.persist();
                result(ResultCode::SUCCESS)
            }
            cmd::GET_SAVE_DATA_SECURE_VALUE | cmd::GET_SAVE_DATA_SECURE_VALUE_OLD
                if n.len() == 3 =>
            {
                secure_value_reply(id, &self.secure, n[2])
            }
            cmd::CONTROL_SECURE_SAVE => result(ResultCode::SUCCESS),
            // No SD card in this environment (the game then skips SD/extdata instead of reading an
            // empty archive as corrupt); a game card is inserted.
            cmd::IS_SDMC_DETECTED | cmd::IS_SDMC_WRITABLE if n.is_empty() => {
                Some(IpcResponse::new(id, &[ResultCode::SUCCESS.0, 0], &[]))
            }
            cmd::CARD_SLOT_IS_INSERTED if n.is_empty() => {
                Some(IpcResponse::new(id, &[ResultCode::SUCCESS.0, 1], &[]))
            }
            cmd::GET_CARD_TYPE if n.is_empty() => {
                Some(IpcResponse::new(id, &[ResultCode::SUCCESS.0, 0], &[]))
            }
            cmd::GET_SPECIAL_CONTENT_INDEX if n.len() == 4 => {
                Some(IpcResponse::new(id, &[ResultCode::SUCCESS.0, 0], &[]))
            }
            cmd::DELETE_EXT_SAVE_DATA if n.len() == 4 => result(ResultCode::SUCCESS),
            cmd::CREATE_SYSTEM_SAVE_DATA | cmd::DELETE_SYSTEM_SAVE_DATA => {
                result(ResultCode::SUCCESS)
            }
            // RenameFile / RenameDirectory(transaction, src handle, src type/size, dst handle,
            // dst type/size). Only renames within an archive (the save case).
            cmd::RENAME_FILE | cmd::RENAME_DIRECTORY if n.len() == 9 && t.len() == 4 => {
                let (Some(h), Some(src), Some(dst)) = (
                    self.archive_handle(request, 1),
                    read_path(ctx, n[3], n[4], t[0], t[1]),
                    read_path(ctx, n[7], n[8], t[2], t[3]),
                ) else {
                    return Ok(None);
                };
                let mut save = self.archives[&h].lock().map_err(poisoned)?;
                result(r2c(if id == cmd::RENAME_FILE {
                    save.rename_file(&src, &dst)
                } else {
                    save.rename_directory(&src, &dst)
                }))
            }
            // CreateFile(transaction, handle, path type/size, attributes, file size u64)
            cmd::CREATE_FILE if n.len() == 8 && t.len() == 2 => {
                let (Some(h), Some(path)) = (
                    self.archive_handle(request, 1),
                    read_path(ctx, n[3], n[4], t[0], t[1]),
                ) else {
                    return Ok(None);
                };
                let size = u64::from(n[6]) | (u64::from(n[7]) << 32);
                result(r2c(self.archives[&h]
                    .lock()
                    .map_err(poisoned)?
                    .create_file(&path, size)))
            }
            // CreateDirectory(transaction, handle, path type/size, attributes)
            cmd::CREATE_DIRECTORY if n.len() == 6 && t.len() == 2 => {
                let (Some(h), Some(path)) = (
                    self.archive_handle(request, 1),
                    read_path(ctx, n[3], n[4], t[0], t[1]),
                ) else {
                    return Ok(None);
                };
                result(r2c(self.archives[&h]
                    .lock()
                    .map_err(poisoned)?
                    .create_directory(&path)))
            }
            // DeleteFile / DeleteDirectory[Recursively](transaction, handle, path type/size)
            cmd::DELETE_FILE | cmd::DELETE_DIRECTORY | cmd::DELETE_DIRECTORY_RECURSIVELY
                if n.len() == 5 && t.len() == 2 =>
            {
                let (Some(h), Some(path)) = (
                    self.archive_handle(request, 1),
                    read_path(ctx, n[3], n[4], t[0], t[1]),
                ) else {
                    return Ok(None);
                };
                let mut save = self.archives[&h].lock().map_err(poisoned)?;
                result(r2c(match id {
                    cmd::DELETE_FILE => save.delete_file(&path),
                    cmd::DELETE_DIRECTORY => save.delete_directory(&path, false),
                    _ => save.delete_directory(&path, true),
                }))
            }
            // OpenFile(transaction, handle, path type/size, flags, attributes) -> file session
            cmd::OPEN_FILE if n.len() == 7 && t.len() == 2 => {
                let (Some(h), Some(path)) = (
                    self.archive_handle(request, 1),
                    read_path(ctx, n[3], n[4], t[0], t[1]),
                ) else {
                    return Ok(None);
                };
                let flags = n[5];
                let mut save = self.archives[&h].lock().map_err(poisoned)?;
                if !save.has_file(&path) {
                    // Bit 2 is "create": the file is created empty.
                    if flags & 4 == 0 {
                        return Ok(result(savedata::NOT_FOUND));
                    }
                    if let Err(c) = save.create_file(&path, 0) {
                        return Ok(result(c));
                    }
                }
                drop(save);
                let handle = ctx.open_session(Box::new(SaveFile {
                    storage: self.archives[&h].clone(),
                    path,
                }));
                Some(IpcResponse::new(
                    id,
                    &[ResultCode::SUCCESS.0],
                    &[0x10, handle],
                ))
            }
            _ => None,
        })
    }
}

fn poisoned<T>(_: std::sync::PoisonError<T>) -> kitsune_errors::KitsuneError {
    kitsune_errors::KitsuneError::new(
        kitsune_errors::ErrorKind::InvalidMemoryAccess,
        "save storage lock poisoned",
    )
}

/// An open directory: a snapshot of its entries.
struct SaveDirectory {
    entries: Vec<(String, bool, u64)>,
    next: usize,
}

/// Size of one directory entry (3dbrew "DirectoryEntry").
const DIRECTORY_ENTRY_SIZE: usize = 0x228;

impl HleService for SaveDirectory {
    fn name(&self) -> &str {
        "fs:dir"
    }

    service_state!(entries, next);

    fn session_owner(&self) -> Option<(&str, &str)> {
        Some((Fs::NAME, "save-directory"))
    }

    fn dispatch(
        &mut self,
        request: &IpcRequest,
        ctx: &mut ServiceContext<'_>,
    ) -> Result<IpcResponse> {
        let (n, t) = (&request.normal, &request.translate);
        trace(request);
        Ok(match request.command_id {
            // Read(count) with a write-only mapped buffer -> entries read
            0x0801 if n.len() == 1 && t.len() == 2 => {
                let want = n[0] as usize;
                if t[0] != ((want * DIRECTORY_ENTRY_SIZE) as u32) << 4 | 0xC {
                    return Ok(ctx.unsupported_command("fs:dir", request));
                }
                let take = want.min(self.entries.len() - self.next);
                let mut out = vec![0u8; take * DIRECTORY_ENTRY_SIZE];
                for (i, (name, is_dir, size)) in
                    self.entries[self.next..self.next + take].iter().enumerate()
                {
                    let e = &mut out[i * DIRECTORY_ENTRY_SIZE..(i + 1) * DIRECTORY_ENTRY_SIZE];
                    for (k, u) in name.encode_utf16().take(0x105).enumerate() {
                        e[k * 2..k * 2 + 2].copy_from_slice(&u.to_le_bytes());
                    }
                    e[0x21A] = 1;
                    e[0x21C] = u8::from(*is_dir);
                    e[0x220..0x228].copy_from_slice(&size.to_le_bytes());
                }
                self.next += take;
                ctx.mem.write_bytes(t[1], &out)?;
                IpcResponse::new(request.command_id, &[0, take as u32], &[t[0], t[1]])
            }
            0x0802 if n.is_empty() => IpcResponse::result(request.command_id, ResultCode::SUCCESS),
            0x0803 if n.len() == 1 => IpcResponse::result(request.command_id, ResultCode::SUCCESS),
            _ => ctx.unsupported_command("fs:dir", request),
        })
    }
}

/// An open file in the save archive.
struct SaveFile {
    storage: SharedSave,
    path: String,
}

impl HleService for SaveFile {
    fn name(&self) -> &str {
        "fs:file"
    }

    fn save_state(
        &mut self,
        w: &mut kitsune_memory::state::Writer,
        _mem: &mut kitsune_memory::AddressSpace,
    ) -> Result<()> {
        w.put(&self.path);
        write_store(w, &self.storage)
    }

    fn session_owner(&self) -> Option<(&str, &str)> {
        Some((Fs::NAME, "save-file"))
    }

    fn dispatch(
        &mut self,
        request: &IpcRequest,
        ctx: &mut ServiceContext<'_>,
    ) -> Result<IpcResponse> {
        let (n, t) = (&request.normal, &request.translate);
        trace(request);
        let id = request.command_id;
        let mut save = self.storage.lock().map_err(poisoned)?;
        let code = |r: std::result::Result<(), ResultCode>| match r {
            Ok(()) => ResultCode::SUCCESS,
            Err(c) => c,
        };
        Ok(match id {
            // GetSize() -> u64
            file_cmd::GET_SIZE if n.is_empty() => match save.size(&self.path) {
                Some(s) => IpcResponse::new(id, &[0, s as u32, (s >> 32) as u32], &[]),
                None => IpcResponse::result(id, savedata::NOT_FOUND),
            },
            // SetSize(size u64)
            0x0805 if n.len() == 2 => IpcResponse::result(
                id,
                code(save.set_size(&self.path, u64::from(n[0]) | (u64::from(n[1]) << 32))),
            ),
            // Read(offset u64, size) with a write-only mapped buffer -> bytes read
            file_cmd::READ if n.len() == 3 && t.len() == 2 => {
                let offset = u64::from(n[0]) | (u64::from(n[1]) << 32);
                let want = n[2];
                if t[0] != (want << 4) | 0xC || want > MAX_READ {
                    drop(save);
                    return Ok(ctx.unsupported_command("fs:file", request));
                }
                match save.read(&self.path, offset, want as usize) {
                    Ok(data) => {
                        ctx.mem.write_bytes(t[1], &data)?;
                        IpcResponse::new(id, &[0, data.len() as u32], &[t[0], t[1]])
                    }
                    Err(c) => IpcResponse::result(id, c),
                }
            }
            // Write(offset u64, size, write option) with a read-only mapped buffer -> bytes written
            0x0803 if n.len() == 4 && t.len() == 2 => {
                let offset = u64::from(n[0]) | (u64::from(n[1]) << 32);
                let size = n[2];
                if t[0] != (size << 4) | 0xA || size > MAX_READ {
                    drop(save);
                    return Ok(ctx.unsupported_command("fs:file", request));
                }
                let data = ctx.mem.read_bytes(t[1], size as usize)?;
                match save.write(&self.path, offset, &data) {
                    Ok(()) => IpcResponse::new(id, &[0, size], &[t[0], t[1]]),
                    Err(c) => IpcResponse::result(id, c),
                }
            }
            // OpenLinkFile() -> another session on the same file.
            0x080C if n.is_empty() => {
                let link = SaveFile {
                    storage: self.storage.clone(),
                    path: self.path.clone(),
                };
                drop(save);
                let handle = ctx.open_session(Box::new(link));
                IpcResponse::new(id, &[0], &[0x10, handle])
            }
            // Close(), Flush(), SetPriority(priority)
            file_cmd::CLOSE | 0x0809 if n.is_empty() => {
                IpcResponse::result(id, ResultCode::SUCCESS)
            }
            file_cmd::SET_PRIORITY if n.len() == 1 => IpcResponse::result(id, ResultCode::SUCCESS),
            _ => {
                drop(save);
                ctx.unsupported_command("fs:file", request)
            }
        })
    }
}

impl HleService for Fs {
    fn name(&self) -> &str {
        Self::NAME
    }

    fn save_state(
        &mut self,
        w: &mut kitsune_memory::state::Writer,
        _mem: &mut kitsune_memory::AddressSpace,
    ) -> Result<()> {
        w.put(&self.sdk_version);
        w.put(&self.process_id);
        w.put(&self.priority);
        w.put(&self.next_archive);
        w.put(&self.secure);
        w.put(&self.next_store);
        // Every distinct store once, then which store each user refers to.
        let mut pool: Vec<&SharedSave> = vec![&self.save];
        let mut extra: Vec<_> = self.extra.iter().collect();
        extra.sort_by_key(|(id, _)| **id);
        let mut archives: Vec<_> = self.archives.iter().collect();
        archives.sort_by_key(|(handle, _)| **handle);
        for store in extra
            .iter()
            .map(|(_, s)| *s)
            .chain(archives.iter().map(|(_, s)| *s))
        {
            if !pool.iter().any(|p| Arc::ptr_eq(p, store)) {
                pool.push(store);
            }
        }
        w.put(&pool.len());
        for store in pool {
            write_store(w, store)?;
        }
        w.put(&store_id(&self.save));
        w.put(
            &extra
                .iter()
                .map(|(id, s)| (**id, store_id(s)))
                .collect::<Vec<_>>(),
        );
        w.put(
            &archives
                .iter()
                .map(|(handle, s)| (**handle, store_id(s)))
                .collect::<Vec<_>>(),
        );
        Ok(())
    }

    fn load_state(&mut self, r: &mut kitsune_memory::state::Reader<'_>) -> Result<()> {
        use kitsune_memory::state::invalid;
        self.sdk_version = r.get()?;
        self.process_id = r.get()?;
        self.priority = r.get()?;
        self.next_archive = r.get()?;
        self.secure = r.get()?;
        self.next_store = r.get()?;
        self.restored.clear();
        for _ in 0..r.get::<usize>()? {
            let id: u64 = r.get()?;
            let store: savedata::SaveStorage = r.get()?;
            self.restored
                .insert(id, Arc::new(std::sync::Mutex::new(store)));
        }
        let restored = &self.restored;
        let find = |id: u64| {
            restored
                .get(&id)
                .cloned()
                .ok_or_else(|| invalid("unknown save store"))
        };
        self.save = find(r.get()?)?;
        self.extra = r
            .get::<Vec<(u32, u64)>>()?
            .into_iter()
            .map(|(k, id)| Ok((k, find(id)?)))
            .collect::<Result<_>>()?;
        self.archives = r
            .get::<Vec<(u64, u64)>>()?
            .into_iter()
            .map(|(k, id)| Ok((k, find(id)?)))
            .collect::<Result<_>>()?;
        Ok(())
    }

    fn restore_session(
        &mut self,
        kind: &str,
        r: &mut kitsune_memory::state::Reader<'_>,
    ) -> Result<Option<Box<dyn HleService>>> {
        Ok(match kind {
            "save-directory" => Some(Box::new(SaveDirectory {
                entries: r.get()?,
                next: r.get()?,
            })),
            "save-file" => {
                let path = r.get()?;
                let id: u64 = r.get()?;
                let content: savedata::SaveStorage = r.get()?;
                // A file can outlive its archive: then the store is known only to its sessions.
                let storage = self
                    .restored
                    .entry(id)
                    .or_insert_with(|| Arc::new(std::sync::Mutex::new(content)))
                    .clone();
                Some(Box::new(SaveFile { storage, path }))
            }
            ROMFS_FILE => self.rom.clone().map(|image| {
                Box::new(RomFsFile {
                    image,
                    kind: ROMFS_FILE,
                }) as Box<dyn HleService>
            }),
            MII_FILE => self.system.get(&crate::mii::PROGRAM).map(|image| {
                Box::new(RomFsFile {
                    image: image.clone(),
                    kind: MII_FILE,
                }) as Box<dyn HleService>
            }),
            ICON_FILE => self
                .rom
                .as_ref()
                .and_then(RomImage::icon_image)
                .map(|image| {
                    Box::new(RomFsFile {
                        image,
                        kind: ICON_FILE,
                    }) as Box<dyn HleService>
                }),
            _ => None,
        })
    }

    fn dispatch(
        &mut self,
        request: &IpcRequest,
        ctx: &mut ServiceContext<'_>,
    ) -> Result<IpcResponse> {
        if std::env::var_os("KITSUNE_FS_TRACE").is_some() {
            trace(request);
            ctx.log(
                Self::NAME,
                format!(
                    "cmd {:#06x} normal {:x?} translate {:x?}",
                    request.command_id, request.normal, request.translate
                ),
            );
        }
        Ok(match request.command_id {
            // InitializeWithSdkVersion(version) + process id header (0x20) and the id.
            cmd::INITIALIZE_WITH_SDK_VERSION
                if request.normal.len() == 1
                    && request.translate.len() == 2
                    && request.translate[0] == 0x20 =>
            {
                self.sdk_version = Some(request.normal[0]);
                self.process_id = Some(request.translate[1]);
                IpcResponse::result(cmd::INITIALIZE_WITH_SDK_VERSION, ResultCode::SUCCESS)
            }
            // Initialize() + process id header (0x20) and the id: the older way to start.
            cmd::INITIALIZE
                if request.normal.is_empty()
                    && request.translate.len() == 2
                    && request.translate[0] == 0x20 =>
            {
                self.process_id = Some(request.translate[1]);
                IpcResponse::result(cmd::INITIALIZE, ResultCode::SUCCESS)
            }
            // SetPriority(priority)
            cmd::SET_PRIORITY if request.normal.len() == 1 => {
                self.priority = Some(request.normal[0]);
                IpcResponse::result(cmd::SET_PRIORITY, ResultCode::SUCCESS)
            }
            // GetPriority() -> priority (the value last set, 0 initially)
            cmd::GET_PRIORITY if request.normal.is_empty() => IpcResponse::new(
                cmd::GET_PRIORITY,
                &[ResultCode::SUCCESS.0, self.priority.unwrap_or(0)],
                &[],
            ),
            cmd::OPEN_FILE_DIRECTLY
                if request.normal.len() == 8 && request.translate.len() == 4 =>
            {
                self.open_file_directly(request, ctx)?
            }
            _ => match self.save_command(request, ctx)? {
                Some(reply) => reply,
                None => ctx.unsupported_command(Self::NAME, request),
            },
        })
    }
}

/// An open read-only file backed by the title's RomFS level-3 image.
struct RomFsFile {
    image: RomImage,
    /// Which content this is ([`ROMFS_FILE`], [`ICON_FILE`] or [`MII_FILE`]), to reopen it
    /// from a snapshot.
    kind: &'static str,
}

/// Session kinds of the read-only files of the title's own content.
const ROMFS_FILE: &str = "romfs-file";
const ICON_FILE: &str = "exefs-icon";
const MII_FILE: &str = "system-mii";

impl HleService for RomFsFile {
    fn name(&self) -> &str {
        "fs:file"
    }

    fn session_owner(&self) -> Option<(&str, &str)> {
        Some((Fs::NAME, self.kind))
    }

    fn dispatch(
        &mut self,
        request: &IpcRequest,
        ctx: &mut ServiceContext<'_>,
    ) -> Result<IpcResponse> {
        let size = self.image.size;
        if std::env::var_os("KITSUNE_FS_TRACE").is_some() {
            ctx.log(
                "fs:file",
                format!(
                    "romfs cmd {:#06x} normal {:x?} translate {:x?}",
                    request.command_id, request.normal, request.translate
                ),
            );
        }
        Ok(match request.command_id {
            // GetSize() -> u64
            file_cmd::GET_SIZE if request.normal.is_empty() => IpcResponse::new(
                file_cmd::GET_SIZE,
                &[ResultCode::SUCCESS.0, size as u32, (size >> 32) as u32],
                &[],
            ),
            // Read(offset u64, size) with a write-only mapped buffer -> bytes read
            file_cmd::READ if request.normal.len() == 3 && request.translate.len() == 2 => {
                let offset = u64::from(request.normal[0]) | (u64::from(request.normal[1]) << 32);
                let want = request.normal[2];
                let (desc, ptr) = (request.translate[0], request.translate[1]);
                if desc != (want << 4) | 0xC || want > MAX_READ {
                    return Ok(ctx.unsupported_command("fs:file", request));
                }
                let count = u64::from(want).min(size.saturating_sub(offset)) as usize;
                let mut data = vec![0u8; count];
                if count > 0 {
                    let reading = std::time::Instant::now();
                    self.image
                        .source
                        .read_at(self.image.offset + offset, &mut data)?;
                    kitsune_gpu::pica::spent(kitsune_gpu::pica::FILES, reading);
                    ctx.mem.write_bytes(ptr, &data)?;
                }
                IpcResponse::new(file_cmd::READ, &[ResultCode::SUCCESS.0, count as u32], &[])
            }
            // OpenLinkFile() -> another session on the same file.
            0x080C if request.normal.is_empty() => {
                let handle = ctx.open_session(Box::new(RomFsFile {
                    image: self.image.clone(),
                    kind: self.kind,
                }));
                IpcResponse::new(0x080C, &[ResultCode::SUCCESS.0], &[0x10, handle])
            }
            file_cmd::CLOSE if request.normal.is_empty() => {
                IpcResponse::result(file_cmd::CLOSE, ResultCode::SUCCESS)
            }
            file_cmd::SET_PRIORITY if request.normal.len() == 1 => {
                IpcResponse::result(file_cmd::SET_PRIORITY, ResultCode::SUCCESS)
            }
            _ => ctx.unsupported_command("fs:file", request),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testbed::TestBed;
    use kitsune_kernel::Object;
    use kitsune_memory::Perm;

    const PATHS: u32 = 0x0030_0000;
    const OUT: u32 = 0x0031_0000;

    #[test]
    fn save_data_written_to_the_save_file_is_found_by_the_next_start() {
        let path = std::env::temp_dir().join(format!("kitsune-save-{}.sav", std::process::id()));
        let _ = std::fs::remove_file(&path);
        // No file yet: the save data starts empty and unformatted.
        let mut fs = Fs::new(None).with_save_file(&path);
        assert!(fs.save.lock().unwrap().format_info().is_none());
        {
            let mut save = fs.save.lock().unwrap();
            save.format(FormatInfo {
                block_size: 0x200,
                directories: 1,
                files: 2,
                duplicate: true,
            });
            save.create_file("/main", 8).unwrap();
            save.write("/main", 0, b"progress").unwrap();
        }
        fs.secure.insert(0, 0x1234_5678_9ABC);
        fs.persist();
        let again = Fs::new(None).with_save_file(&path);
        let save = again.save.lock().unwrap();
        assert!(save.format_info().is_some());
        assert_eq!(save.read("/main", 0, 8).unwrap(), b"progress");
        assert_eq!(again.secure.get(&0), Some(&0x1234_5678_9ABC));
        drop(save);
        // A file that is not a save file is left alone and the save data starts empty.
        std::fs::write(&path, b"not a save").unwrap();
        let broken = Fs::new(None).with_save_file(&path);
        assert!(broken.save.lock().unwrap().format_info().is_none());
        assert_eq!(std::fs::read(&path).unwrap(), b"not a save");
        let _ = std::fs::remove_file(&path);
    }

    /// A fake game file: byte `i` of the level-3 image (at offset 0x100) is `i as u8`.
    fn image(len: usize) -> RomImage {
        let mut bytes = vec![0xEEu8; 0x100];
        bytes.extend((0..len).map(|i| i as u8));
        RomImage::new(Arc::new(bytes), 0x100, len as u64)
    }

    fn bed() -> TestBed {
        let mut bed = TestBed::new();
        bed.mem.map_zeroed(PATHS, 0x1000, Perm::RW).unwrap();
        bed.mem.map_zeroed(OUT, 0x1000, Perm::RW).unwrap();
        bed
    }

    /// Builds and sends `OpenFileDirectly` for the given archive and file paths.
    fn open(
        fs: &mut Fs,
        bed: &mut TestBed,
        archive: u32,
        a_type: u32,
        file_path: &[u8],
        f_type: u32,
        flags: u32,
    ) -> IpcResponse {
        bed.mem.write_bytes(PATHS, &[0]).unwrap();
        bed.mem.write_bytes(PATHS + 0x100, file_path).unwrap();
        let (a_size, f_size) = (1u32, file_path.len() as u32);
        bed.call_words(
            fs,
            &[
                0x0803_0204,
                0,
                archive,
                a_type,
                a_size,
                f_type,
                f_size,
                flags,
                0,
                (a_size << 14) | 0x802,
                PATHS,
                (f_size << 14) | 2,
                PATHS + 0x100,
            ],
        )
    }

    #[test]
    fn session_setup() {
        let (mut fs, mut bed) = (Fs::new(None), TestBed::new());
        let r = bed.call_words(&mut fs, &[0x0861_0042, 0x0701_01C8, 0x20, 0x11A]);
        assert_eq!(r.words(), &[0x0861_0040, 0]);
        assert_eq!(
            (fs.sdk_version, fs.process_id),
            (Some(0x0701_01C8), Some(0x11A))
        );
        assert_eq!(
            bed.call_words(&mut fs, &[0x0862_0040, 0]).words(),
            &[0x0862_0040, 0]
        );
        assert_eq!(fs.priority, Some(0));
        assert_eq!(bed.call_words(&mut fs, &[0x0862_0040, 7]).words()[1], 0);
        assert_eq!(
            bed.call_words(&mut fs, &[0x0863_0000]).words(),
            &[0x0863_0080, 0, 7],
            "GetPriority returns what SetPriority stored"
        );
        assert!(bed.events.is_empty());
        let r = bed.call_words(&mut fs, &[0x0861_0042, 1, 0x30, 5]);
        assert_eq!(
            r.words()[1],
            ResultCode::INVALID_COMMAND_HEADER.0,
            "needs the process id header"
        );
    }

    #[test]
    fn the_own_content_archive_serves_the_romfs_and_the_icon() {
        // The source holds an "icon" of 0x40 bytes of 0xEE at offset 0xC0 and the RomFS after it.
        let (mut fs, mut bed) = (Fs::new(Some(image(5000).with_icon(0xC0, 0x40))), bed());
        bed.mem.write_bytes(PATHS, &[0]).unwrap();
        // OpenArchive(SelfNCCH, empty path) -> handle.
        let r = bed.call_words(
            &mut fs,
            &[
                0x080C_00C2,
                ARCHIVE_SELF_NCCH,
                PATH_EMPTY,
                1,
                (1 << 14) | 2,
                PATHS,
            ],
        );
        assert_eq!(&r.words()[..2], &[0x080C_00C0, 0]);
        let (lo, hi) = (r.words()[2], r.words()[3]);
        let open = |fs: &mut Fs, bed: &mut TestBed, path: &[u8; 12]| {
            bed.mem.write_bytes(PATHS + 0x100, path).unwrap();
            bed.call_words(
                fs,
                &[
                    0x0802_01C2,
                    0,
                    lo,
                    hi,
                    PATH_BINARY,
                    12,
                    OPEN_READ,
                    0,
                    (12 << 14) | 2,
                    PATHS + 0x100,
                ],
            )
        };
        // Selector 2 with the name "icon": the ExeFS icon.
        let r = open(&mut fs, &mut bed, b"\x02\0\0\0icon\0\0\0\0");
        assert_eq!(&r.words()[..3], &[0x0802_0042, 0, 0x10]);
        let mut icon = bed.new_services.pop().expect("an icon session").1;
        assert_eq!(icon.session_owner(), Some((Fs::NAME, ICON_FILE)));
        let r = bed.call_words(&mut *icon, &[0x0804_0000]);
        assert_eq!(r.words(), &[0x0804_00C0, 0, 0x40, 0], "the icon's size");
        let r = bed.call_words(&mut *icon, &[0x0802_00C2, 0x3E, 0, 8, (8 << 4) | 0xC, OUT]);
        assert_eq!(r.words()[2], 2, "reads stop at the icon's end");
        assert_eq!(bed.mem.read_bytes(OUT, 2).unwrap(), [0xEE, 0xEE]);
        // Selector 0: the RomFS.
        let r = open(&mut fs, &mut bed, &[0; 12]);
        assert_eq!(r.words()[1], 0);
        let mut rom = bed.new_services.pop().expect("a RomFS session").1;
        let r = bed.call_words(&mut *rom, &[0x0804_0000]);
        assert_eq!(r.words(), &[0x0804_00C0, 0, 5000, 0]);
        // Other ExeFS files are not served.
        let r = open(&mut fs, &mut bed, b"\x02\0\0\0logo\0\0\0\0");
        assert_eq!(r.words()[1], NOT_FOUND.0);
        // CloseArchive.
        let r = bed.call_words(&mut fs, &[0x080E_0080, lo, hi]);
        assert_eq!(r.words(), &[0x080E_0040, 0]);
    }

    #[test]
    fn opens_the_own_romfs_and_reads_it() {
        let (mut fs, mut bed) = (Fs::new(Some(image(5000))), bed());
        let r = open(
            &mut fs,
            &mut bed,
            ARCHIVE_SELF_NCCH,
            PATH_EMPTY,
            &[0; 12],
            PATH_BINARY,
            OPEN_READ,
        );
        assert_eq!(
            &r.words()[..3],
            &[0x0803_0042, 0, 0x10],
            "result, move-handle descriptor"
        );
        assert!(matches!(
            bed.handles.get(r.words()[3]),
            Some(Object::Session { .. })
        ));
        let mut file = bed
            .new_services
            .pop()
            .expect("a file session was created")
            .1;

        let r = bed.call_words(&mut *file, &[0x0804_0000]);
        assert_eq!(r.words(), &[0x0804_00C0, 0, 5000, 0], "GetSize");

        let r = bed.call_words(&mut *file, &[0x0802_00C2, 10, 0, 6, (6 << 4) | 0xC, OUT]);
        assert_eq!(
            r.words(),
            &[0x0802_0080, 0, 6],
            "Read returns the byte count"
        );
        assert_eq!(
            bed.mem.read_bytes(OUT, 6).unwrap(),
            [10, 11, 12, 13, 14, 15],
            "from the level-3 offset, not the file start"
        );

        // A read past the end is short; one entirely past the end reads nothing.
        let r = bed.call_words(
            &mut *file,
            &[0x0802_00C2, 4998, 0, 16, (16 << 4) | 0xC, OUT],
        );
        assert_eq!(r.words()[2], 2);
        let r = bed.call_words(
            &mut *file,
            &[0x0802_00C2, 6000, 0, 16, (16 << 4) | 0xC, OUT],
        );
        assert_eq!((r.words()[1], r.words()[2]), (0, 0));

        assert_eq!(
            bed.call_words(&mut *file, &[0x080A_0040, 0]).words(),
            &[0x080A_0040, 0]
        );
        assert_eq!(
            bed.call_words(&mut *file, &[0x0808_0000]).words(),
            &[0x0808_0040, 0],
            "Close"
        );
        assert!(bed.events.is_empty());
    }

    #[test]
    fn a_title_s_extdata_does_not_exist_until_it_is_created() {
        let (mut fs, mut bed) = (Fs::new(Some(image(100))), bed());
        let open = [0x080C_00C2, 6, PATH_BINARY, 12, (12 << 14) | 2, PATHS];
        let info = [0x0845_00C2, 6, PATH_BINARY, 12, (12 << 14) | 2, PATHS];
        assert_eq!(bed.call_words(&mut fs, &open).words()[1], NOT_FOUND.0);
        assert_eq!(bed.call_words(&mut fs, &info).words()[1], NOT_FOUND.0);
        // CreateExtSaveData(info, 15 directories, 817 files, size limit, SMDH).
        let create = [
            0x0851_0242,
            1,
            0x11C5,
            0,
            0,
            15,
            817,
            u32::MAX,
            u32::MAX,
            0,
            0xA,
            OUT,
        ];
        assert_eq!(bed.call_words(&mut fs, &create).words()[1], 0);
        assert_eq!(bed.call_words(&mut fs, &open).words()[1], 0);
        let r = bed.call_words(&mut fs, &info);
        assert_eq!(&r.words()[1..5], &[0, 0, 15, 817]);
    }

    #[test]
    fn refused_archives_paths_and_modes_are_reported() {
        let (mut fs, mut bed) = (Fs::new(Some(image(100))), bed());
        // SaveData archive: not implemented.
        let r = open(
            &mut fs,
            &mut bed,
            4,
            PATH_EMPTY,
            &[0; 12],
            PATH_BINARY,
            OPEN_READ,
        );
        assert_eq!(r.words()[1], ResultCode::INVALID_COMMAND_HEADER.0);
        // Write access to the RomFS.
        let r = open(
            &mut fs,
            &mut bed,
            ARCHIVE_SELF_NCCH,
            PATH_EMPTY,
            &[0; 12],
            PATH_BINARY,
            3,
        );
        assert_eq!(r.words()[1], ResultCode::INVALID_COMMAND_HEADER.0);
        // With no update installed, the update RomFS (first word 5) is the title's own.
        let mut update = [0u8; 12];
        update[0] = 5;
        let r = open(
            &mut fs,
            &mut bed,
            ARCHIVE_SELF_NCCH,
            PATH_EMPTY,
            &update,
            PATH_BINARY,
            OPEN_READ,
        );
        assert_eq!(r.words()[1], ResultCode::SUCCESS.0);
        assert_eq!(bed.new_services.len(), 1);
        bed.new_services.clear();
        // A content that is not known is not found.
        update[0] = 9;
        let r = open(
            &mut fs,
            &mut bed,
            ARCHIVE_SELF_NCCH,
            PATH_EMPTY,
            &update,
            PATH_BINARY,
            OPEN_READ,
        );
        assert_eq!(r.words()[1], NOT_FOUND.0);
        // Access types 1 and 3 have a documented error.
        update[0] = 1;
        let r = open(
            &mut fs,
            &mut bed,
            ARCHIVE_SELF_NCCH,
            PATH_EMPTY,
            &update,
            PATH_BINARY,
            OPEN_READ,
        );
        assert_eq!(r.words()[1], SELF_NCCH_ACCESS_ERROR.0);
        assert!(bed.new_services.is_empty(), "no session was created");
        // Without a game image nothing can be opened.
        let mut empty = Fs::new(None);
        let r = open(
            &mut empty,
            &mut bed,
            ARCHIVE_SELF_NCCH,
            PATH_EMPTY,
            &[0; 12],
            PATH_BINARY,
            OPEN_READ,
        );
        assert_eq!(r.words()[1], ResultCode::INVALID_COMMAND_HEADER.0);
    }

    #[test]
    fn read_validates_its_descriptor_and_buffer() {
        let (mut fs, mut bed) = (Fs::new(Some(image(64))), bed());
        open(
            &mut fs,
            &mut bed,
            ARCHIVE_SELF_NCCH,
            PATH_EMPTY,
            &[0; 12],
            PATH_BINARY,
            OPEN_READ,
        );
        let mut file = bed.new_services.pop().unwrap().1;
        // Wrong descriptor for the requested size.
        let r = bed.call_words(&mut *file, &[0x0802_00C2, 0, 0, 8, (4 << 4) | 0xC, OUT]);
        assert_eq!(r.words()[1], ResultCode::INVALID_COMMAND_HEADER.0);
        // Unknown file command.
        assert_eq!(
            bed.call_words(&mut *file, &[0x0809_0000]).words()[1],
            ResultCode::INVALID_COMMAND_HEADER.0
        );
    }

    #[test]
    fn a_snapshot_keeps_file_sessions_sharing_their_store() {
        use kitsune_memory::state::{Reader, Writer};
        let mut mem = kitsune_memory::AddressSpace::new();
        let mut fs = Fs::new(None);
        fs.save.lock().unwrap().format(FormatInfo {
            block_size: 0x200,
            directories: 1,
            files: 1,
            duplicate: false,
        });
        fs.save.lock().unwrap().create_file("/a", 4).unwrap();
        fs.archives.insert(7, fs.save.clone());
        let private = new_store(&mut fs.next_store);
        let mut shared_file = SaveFile {
            storage: fs.save.clone(),
            path: "/a".into(),
        };
        // A file whose archive was already closed: only the session knows its store.
        let mut orphan_file = SaveFile {
            storage: private,
            path: "/b".into(),
        };
        let (mut fs_blob, mut shared_blob, mut orphan_blob) =
            (Writer::new(), Writer::new(), Writer::new());
        fs.save_state(&mut fs_blob, &mut mem).unwrap();
        shared_file.save_state(&mut shared_blob, &mut mem).unwrap();
        orphan_file.save_state(&mut orphan_blob, &mut mem).unwrap();
        assert_eq!(shared_file.session_owner(), Some((Fs::NAME, "save-file")));

        let mut restored = Fs::new(None);
        restored
            .load_state(&mut Reader::new(&fs_blob.into_bytes()))
            .unwrap();
        assert!(Arc::ptr_eq(&restored.archives[&7], &restored.save));
        assert_eq!(restored.save.lock().unwrap().size("/a"), Some(4));
        let before = Arc::strong_count(&restored.save);
        let mut sessions = Vec::new();
        for blob in [shared_blob, orphan_blob] {
            let session = restored
                .restore_session("save-file", &mut Reader::new(&blob.into_bytes()))
                .unwrap();
            sessions.push(session.expect("a save file session"));
        }
        assert_eq!(
            Arc::strong_count(&restored.save),
            before + 1,
            "the restored file shares the service's store instead of owning a copy"
        );
        assert!(
            restored
                .restore_session("unknown", &mut Reader::new(&[]))
                .unwrap()
                .is_none()
        );
    }
}
