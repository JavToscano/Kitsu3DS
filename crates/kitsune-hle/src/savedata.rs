//! The running title's save data archive (`fs:USER` archive `0x4`, "SaveData"), kept in memory.
//!
//! Layouts follow 3dbrew's FS command pages (`OpenArchive`, `GetFormatInfo`, `FormatSaveData`,
//! `OpenFile`, `CreateFile`, ...). The storage starts *unformatted*, like a fresh cartridge save,
//! and is formatted by the title itself. Nothing is written to disk yet, so a save does not
//! survive the emulator process. Files have the fixed size given when they are created.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use kitsune_kernel::ResultCode;

/// "Object does already exist / failed to create object" (documented on 3dbrew).
pub const ALREADY_EXISTS: ResultCode = ResultCode(0xC82044BE);
/// "Object doesn't exist / failed to open object" (documented).
pub const NOT_FOUND: ResultCode = ResultCode(0xC880_4478);
/// A file was opened under a directory that does not exist (documented).
pub const PARENT_MISSING: ResultCode = ResultCode(0xC880_4471);
/// A write would exceed the file's size (documented).
pub const WRITE_TOO_LARGE: ResultCode = ResultCode(0xE0E0_46D1);
/// The longest a file can be here.
const MAX_FILE: u64 = 256 << 20;
/// Read at a position past the end of the file (documented).
pub const BAD_POSITION: ResultCode = ResultCode(0xE0E0_46C1);
/// Invalid path or archive id (documented).
pub const INVALID_PATH: ResultCode = ResultCode(0xE0E0_46BE);
/// The archive has not been formatted yet (FS module, description 340, "invalid state"). The
/// pages read list no value for this; the number is from memory and **unverified**.
pub const NOT_FORMATTED: ResultCode = ResultCode(0xC8A0_4554);

/// Parameters the title passed to `FormatSaveData`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FormatInfo {
    /// Block size (0x200 or 0x1000).
    pub block_size: u32,
    /// Maximum number of directories.
    pub directories: u32,
    /// Maximum number of files.
    pub files: u32,
    /// Whether data is duplicated.
    pub duplicate: bool,
}

/// An in-memory save file system.
#[derive(Debug, Default)]
pub struct SaveStorage {
    format: Option<FormatInfo>,
    files: BTreeMap<String, Vec<u8>>,
    directories: BTreeSet<String>,
    /// Identity of the store among those of the filesystem service (0 is the title's save
    /// data); snapshots use it to restore which sessions share a store.
    pub(crate) id: u64,
}

kitsune_memory::impl_state!(FormatInfo {
    block_size,
    directories,
    files,
    duplicate
});
kitsune_memory::impl_state!(SaveStorage {
    format,
    files,
    directories,
    id
});

/// Shared handle to the storage (file sessions keep one).
pub type SharedSave = Arc<Mutex<SaveStorage>>;

/// Makes a path absolute and slash-separated with no trailing slash (except the root).
pub fn normalize(path: &str) -> String {
    let mut out = String::from("/");
    out.push_str(path.trim_matches(|c| c == '/' || c == '\0'));
    out
}

/// Replaces the `src` prefix of `path` with `dst` (exact match or a `src/...` subtree).
fn renamed(path: &str, src: &str, dst: &str) -> String {
    if path == src {
        dst.to_string()
    } else if let Some(rest) = path.strip_prefix(src).and_then(|r| r.strip_prefix('/')) {
        format!("{dst}/{rest}")
    } else {
        path.to_string()
    }
}

fn parent(path: &str) -> &str {
    match path.rfind('/') {
        Some(0) | None => "/",
        Some(i) => &path[..i],
    }
}

impl SaveStorage {
    /// The parameters it was formatted with, if it has been formatted.
    pub fn format_info(&self) -> Option<FormatInfo> {
        self.format
    }

    /// Erases everything and records the new format.
    pub fn format(&mut self, info: FormatInfo) {
        self.files.clear();
        self.directories.clear();
        self.format = Some(info);
    }

    fn parent_exists(&self, path: &str) -> bool {
        let p = parent(path);
        p == "/" || self.directories.contains(p)
    }

    /// Creates a zero-filled file of `size` bytes.
    pub fn create_file(&mut self, path: &str, size: u64) -> Result<(), ResultCode> {
        let path = normalize(path);
        if self.format.is_none() {
            return Err(NOT_FORMATTED);
        }
        if !self.parent_exists(&path) {
            return Err(PARENT_MISSING);
        }
        if self.files.contains_key(&path) || self.directories.contains(&path) {
            return Err(ALREADY_EXISTS);
        }
        let size = usize::try_from(size).map_err(|_| WRITE_TOO_LARGE)?;
        if size as u64 > MAX_FILE {
            return Err(WRITE_TOO_LARGE);
        }
        self.files.insert(path, vec![0; size]);
        Ok(())
    }

    /// Creates a directory.
    pub fn create_directory(&mut self, path: &str) -> Result<(), ResultCode> {
        let path = normalize(path);
        if !self.parent_exists(&path) {
            return Err(PARENT_MISSING);
        }
        if self.files.contains_key(&path) || !self.directories.insert(path) {
            return Err(ALREADY_EXISTS);
        }
        Ok(())
    }

    /// Whether a file exists.
    pub fn has_file(&self, path: &str) -> bool {
        self.files.contains_key(&normalize(path))
    }

    /// Deletes a file.
    pub fn delete_file(&mut self, path: &str) -> Result<(), ResultCode> {
        self.files
            .remove(&normalize(path))
            .map(|_| ())
            .ok_or(NOT_FOUND)
    }

    /// Renames a file within the archive.
    pub fn rename_file(&mut self, src: &str, dst: &str) -> Result<(), ResultCode> {
        let data = self.files.remove(&normalize(src)).ok_or(NOT_FOUND)?;
        self.files.insert(normalize(dst), data);
        Ok(())
    }

    /// Renames a directory and everything under it.
    pub fn rename_directory(&mut self, src: &str, dst: &str) -> Result<(), ResultCode> {
        let (src, dst) = (normalize(src), normalize(dst));
        if !self.directories.contains(&src) {
            return Err(NOT_FOUND);
        }
        let rename = |p: &str| renamed(p, &src, &dst);
        self.directories = self.directories.iter().map(|p| rename(p)).collect();
        self.files = self
            .files
            .iter()
            .map(|(p, d)| (rename(p), d.clone()))
            .collect();
        Ok(())
    }

    /// Deletes an empty directory (or, when `recursive`, a directory and everything in it).
    pub fn delete_directory(&mut self, path: &str, recursive: bool) -> Result<(), ResultCode> {
        let path = normalize(path);
        if !self.directories.contains(&path) {
            return Err(NOT_FOUND);
        }
        let prefix = format!("{path}/");
        let busy = self.files.keys().any(|f| f.starts_with(&prefix))
            || self.directories.iter().any(|d| d.starts_with(&prefix));
        if busy && !recursive {
            return Err(ALREADY_EXISTS);
        }
        self.files.retain(|f, _| !f.starts_with(&prefix));
        self.directories
            .retain(|d| d != &path && !d.starts_with(&prefix));
        Ok(())
    }

    /// Whether a directory exists (the root always does once formatted).
    pub fn has_directory(&self, path: &str) -> bool {
        let p = normalize(path);
        self.format.is_some() && (p == "/" || self.directories.contains(&p))
    }

    /// Lists a directory: `(name, is_directory, size)` for each direct child, directories first,
    /// each group sorted by name.
    pub fn list(&self, path: &str) -> Option<Vec<(String, bool, u64)>> {
        if !self.has_directory(path) {
            return None;
        }
        let dir = normalize(path);
        let prefix = if dir == "/" {
            "/".to_string()
        } else {
            format!("{dir}/")
        };
        let child = |p: &str| -> Option<String> {
            let rest = p.strip_prefix(&prefix)?;
            (!rest.is_empty() && !rest.contains('/')).then(|| rest.to_string())
        };
        let mut out: Vec<(String, bool, u64)> = self
            .directories
            .iter()
            .filter_map(|d| child(d).map(|n| (n, true, 0)))
            .collect();
        out.extend(
            self.files
                .iter()
                .filter_map(|(f, data)| child(f).map(|n| (n, false, data.len() as u64))),
        );
        Some(out)
    }

    /// Size of a file.
    pub fn size(&self, path: &str) -> Option<u64> {
        self.files.get(&normalize(path)).map(|f| f.len() as u64)
    }

    /// Reads up to `len` bytes at `offset`.
    pub fn read(&self, path: &str, offset: u64, len: usize) -> Result<Vec<u8>, ResultCode> {
        let file = self.files.get(&normalize(path)).ok_or(NOT_FOUND)?;
        if offset > file.len() as u64 {
            return Err(BAD_POSITION);
        }
        let start = offset as usize;
        let end = (start + len).min(file.len());
        Ok(file[start..end].to_vec())
    }

    /// Writes `data` at `offset`. A write past the end makes the file longer (the bytes in
    /// between are zero): Mario Kart 7 opens its files with the "create" flag, which makes
    /// them empty, and writes them whole. Whether the console also lets a file made with a
    /// size grow this way is not known.
    pub fn write(&mut self, path: &str, offset: u64, data: &[u8]) -> Result<(), ResultCode> {
        let file = self.files.get_mut(&normalize(path)).ok_or(NOT_FOUND)?;
        let end = offset
            .checked_add(data.len() as u64)
            .filter(|&end| end <= MAX_FILE)
            .ok_or(WRITE_TOO_LARGE)?;
        if end > file.len() as u64 {
            file.resize(end as usize, 0);
        }
        file[offset as usize..end as usize].copy_from_slice(data);
        Ok(())
    }

    /// Resizes a file (new bytes are zero).
    pub fn set_size(&mut self, path: &str, size: u64) -> Result<(), ResultCode> {
        let file = self.files.get_mut(&normalize(path)).ok_or(NOT_FOUND)?;
        file.resize(usize::try_from(size).map_err(|_| WRITE_TOO_LARGE)?, 0);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn formatted() -> SaveStorage {
        let mut s = SaveStorage::default();
        s.format(FormatInfo {
            block_size: 0x200,
            directories: 10,
            files: 10,
            duplicate: true,
        });
        s
    }

    #[test]
    fn renames_files_and_directories() {
        let mut s = formatted();
        s.create_file("/a", 4).unwrap();
        s.rename_file("/a", "/b").unwrap();
        assert!(s.has_file("/b"));
        assert!(!s.has_file("/a"));
        s.create_directory("/d").unwrap();
        s.create_file("/d/x", 2).unwrap();
        s.rename_directory("/d", "/e").unwrap();
        assert!(s.has_file("/e/x"));
        assert!(!s.has_file("/d/x"));
        assert_eq!(s.rename_file("/nope", "/z"), Err(NOT_FOUND));
    }

    #[test]
    fn starts_unformatted_and_refuses_files() {
        let mut s = SaveStorage::default();
        assert_eq!(s.format_info(), None);
        assert_eq!(s.create_file("/a", 4), Err(NOT_FORMATTED));
    }

    #[test]
    fn files_start_with_zero_contents_and_grow_when_written_past_their_end() {
        let mut s = formatted();
        s.create_file("/data.bin", 8).unwrap();
        assert_eq!(s.read("/data.bin", 0, 100).unwrap(), vec![0; 8]);
        s.write("/data.bin", 2, &[1, 2, 3]).unwrap();
        assert_eq!(s.read("data.bin", 1, 4).unwrap(), vec![0, 1, 2, 3]);
        assert_eq!(s.read("/data.bin", 9, 1), Err(BAD_POSITION));
        // A write past the end makes the file longer.
        s.write("/data.bin", 9, &[1, 2, 3]).unwrap();
        assert_eq!(s.read("/data.bin", 6, 100).unwrap(), vec![0, 0, 0, 1, 2, 3]);
        assert_eq!(s.write("/data.bin", MAX_FILE, &[1]), Err(WRITE_TOO_LARGE));
        assert_eq!(s.create_file("/data.bin", 1), Err(ALREADY_EXISTS));
    }

    #[test]
    fn directories_hold_files_and_formatting_erases_everything() {
        let mut s = formatted();
        assert_eq!(s.create_file("/d/x", 1), Err(PARENT_MISSING));
        s.create_directory("/d").unwrap();
        s.create_file("/d/x", 1).unwrap();
        assert_eq!(s.delete_directory("/d", false), Err(ALREADY_EXISTS));
        s.delete_directory("/d", true).unwrap();
        assert!(!s.has_file("/d/x"));
        s.create_file("/y", 1).unwrap();
        s.format(FormatInfo {
            block_size: 0x1000,
            directories: 1,
            files: 1,
            duplicate: false,
        });
        assert!(!s.has_file("/y"));
        assert_eq!(s.delete_file("/y"), Err(NOT_FOUND));
    }

    #[test]
    fn paths_are_normalised() {
        assert_eq!(normalize("a/b\0"), "/a/b");
        assert_eq!(normalize("/a/b/"), "/a/b");
        assert_eq!(normalize("/"), "/");
    }
}
