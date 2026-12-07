//! RomFS: IVFC wrapper around a level-3 directory/file tree.
//!
//! Hash levels are located but **not verified**.

use crate::reader::{ReadAt, read_array, read_vec};
use crate::{invalid, le_u32, le_u64};
use kitsune_errors::{ErrorKind, KitsuneError, Result};
use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};

const IVFC_MAGIC_NUMBER: u32 = 0x1_0000;
const LEVEL3_HEADER_LEN: u32 = 0x28;
const NONE: u32 = 0xFFFF_FFFF;
const MAX_TABLE: u64 = 128 << 20;
const MAX_ENTRIES: usize = 2_000_000;

/// A file in the RomFS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RomFsFile {
    /// Path with `/` separators and no leading slash.
    pub path: String,
    /// Absolute offset of the data in the source.
    pub offset: u64,
    /// Size in bytes.
    pub size: u64,
    /// Absolute offset in the source of the file's entry in the metadata table: the offset of
    /// its data from the start of the file data is the 8 bytes at `entry + 8` and its size
    /// the 8 at `entry + 16`.
    pub entry: u64,
}

/// A parsed RomFS file listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RomFs {
    /// Every file, in tree order.
    pub files: Vec<RomFsFile>,
    /// Number of directories, including the root.
    pub directory_count: usize,
    /// Absolute offset of the level-3 image (what software parses when it reads the RomFS).
    pub level3_offset: u64,
    /// Size of the level-3 image in bytes.
    pub level3_size: u64,
    /// Absolute offset of the file data, which the offsets in the files' entries count from.
    pub data_offset: u64,
}

fn align_up(v: u64, a: u64) -> Result<u64> {
    v.checked_add(a - 1)
        .map(|x| x / a * a)
        .ok_or_else(|| invalid("RomFS offset overflows"))
}

fn name_at(table: &[u8], at: usize, len_at: usize) -> Result<String> {
    let name_len = le_u32(table, len_at) as usize;
    let start = len_at + 4;
    let end = start
        .checked_add(name_len)
        .filter(|&e| e <= table.len() && name_len.is_multiple_of(2))
        .ok_or_else(|| {
            invalid("RomFS entry name is out of bounds").with_context("entry", at.to_string())
        })?;
    let units: Vec<u16> = table[start..end]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes(*c))
        .collect();
    let name = String::from_utf16_lossy(&units);
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.contains(['/', '\\', '\0'])
        || name.contains('\u{FFFD}')
    {
        return Err(invalid("RomFS entry has an unsafe or invalid name")
            .with_context("entry", at.to_string()));
    }
    Ok(name)
}

fn check_range(table: &[u8], off: u32, min: usize) -> Result<usize> {
    let o = off as usize;
    if o.checked_add(min).is_none_or(|e| e > table.len()) {
        return Err(
            invalid("RomFS table offset out of bounds").with_context("offset", format!("{off:#x}"))
        );
    }
    Ok(o)
}

impl RomFs {
    /// Parses the RomFS occupying `size` bytes at absolute offset `base`.
    pub fn parse(src: &dyn ReadAt, base: u64, size: u64) -> Result<Self> {
        let h: [u8; 0x5C] = read_array(src, base)?;
        if &h[0..4] != b"IVFC" || le_u32(&h, 4) != IVFC_MAGIC_NUMBER {
            return Err(invalid("bad IVFC header"));
        }
        let master_hash = u64::from(le_u32(&h, 8));
        let l3_size = le_u64(&h, 0x44);
        let l3_block = le_u32(&h, 0x4C);
        if !(9..=24).contains(&l3_block) {
            return Err(invalid("unreasonable IVFC block size"));
        }
        let data_start = align_up(0x60 + master_hash, 1u64 << l3_block)?;
        // Level 3 is stored first, right after the aligned header and master hash. The logical
        // offsets in the header describe the hash tree order, not where level 3 sits.
        let l3_start = data_start;
        let l3_end = l3_start
            .checked_add(l3_size)
            .ok_or_else(|| invalid("RomFS level 3 size overflows"))?;
        if l3_size < u64::from(LEVEL3_HEADER_LEN) || l3_end > size {
            return Err(invalid("RomFS level 3 is outside the RomFS"));
        }
        let l3_abs = base + l3_start;

        let l3: [u8; LEVEL3_HEADER_LEN as usize] = read_array(src, l3_abs)?;
        if le_u32(&l3, 0) != LEVEL3_HEADER_LEN {
            return Err(invalid("bad RomFS level 3 header length"));
        }
        let (dir_off, dir_len) = (u64::from(le_u32(&l3, 0x0C)), u64::from(le_u32(&l3, 0x10)));
        let (file_off, file_len) = (u64::from(le_u32(&l3, 0x1C)), u64::from(le_u32(&l3, 0x20)));
        let data_off = u64::from(le_u32(&l3, 0x24));
        for (off, len) in [(dir_off, dir_len), (file_off, file_len)] {
            if len > MAX_TABLE || off + len > l3_size {
                return Err(invalid("RomFS metadata table outside level 3"));
            }
        }
        if data_off > l3_size {
            return Err(invalid("RomFS file data offset outside level 3"));
        }
        let dirs = read_vec(src, l3_abs + dir_off, dir_len)?;
        let files = read_vec(src, l3_abs + file_off, file_len)?;

        // Walk the tree iteratively with visited sets so loops in hostile tables terminate.
        let mut out = Vec::new();
        let mut seen_dirs: HashSet<u32> = HashSet::new();
        let mut seen_files: HashSet<u32> = HashSet::new();
        let mut stack: Vec<(u32, String)> = vec![(0, String::new())];
        while let Some((dir, prefix)) = stack.pop() {
            if !seen_dirs.insert(dir) || seen_dirs.len() > MAX_ENTRIES {
                return Err(invalid("RomFS directory table loops or is too large"));
            }
            let d = check_range(&dirs, dir, 0x18)?;
            let first_dir = le_u32(&dirs, d + 8);
            let first_file = le_u32(&dirs, d + 12);

            let mut f = first_file;
            while f != NONE {
                if !seen_files.insert(f) || seen_files.len() > MAX_ENTRIES {
                    return Err(invalid("RomFS file table loops or is too large"));
                }
                let e = check_range(&files, f, 0x20)?;
                let name = name_at(&files, e, e + 0x1C)?;
                let rel = le_u64(&files, e + 8);
                let fsize = le_u64(&files, e + 16);
                let start = data_off
                    .checked_add(rel)
                    .ok_or_else(|| invalid("RomFS file offset overflows"))?;
                let end = start
                    .checked_add(fsize)
                    .ok_or_else(|| invalid("RomFS file size overflows"))?;
                if end > l3_size {
                    return Err(
                        invalid("RomFS file data outside level 3").with_context("name", name)
                    );
                }
                out.push(RomFsFile {
                    path: format!("{prefix}{name}"),
                    offset: l3_abs + start,
                    size: fsize,
                    entry: l3_abs + file_off + e as u64,
                });
                f = le_u32(&files, e + 4);
            }

            let mut c = first_dir;
            while c != NONE {
                let e = check_range(&dirs, c, 0x18)?;
                let name = name_at(&dirs, e, e + 0x14)?;
                stack.push((c, format!("{prefix}{name}/")));
                c = le_u32(&dirs, e + 4);
            }
        }
        Ok(Self {
            files: out,
            directory_count: seen_dirs.len(),
            level3_offset: l3_abs,
            level3_size: l3_size,
            data_offset: l3_abs + data_off,
        })
    }

    /// Finds a file by its `/`-separated path.
    pub fn file(&self, path: &str) -> Option<&RomFsFile> {
        self.files.iter().find(|f| f.path == path)
    }

    /// Reads a whole file into memory.
    pub fn read_file(&self, src: &dyn ReadAt, path: &str) -> Result<Vec<u8>> {
        let f = self
            .file(path)
            .ok_or_else(|| invalid("RomFS file not found").with_context("path", path))?;
        read_vec(src, f.offset, f.size)
    }

    /// Extracts every file under `out_dir`.
    ///
    /// Names were validated (no separators, `.`, `..` or NUL), so nothing can be written outside
    /// `out_dir`. Existing files are overwritten.
    pub fn extract_all(&self, src: &dyn ReadAt, out_dir: &Path) -> Result<()> {
        let io = |e: std::io::Error| {
            KitsuneError::new(ErrorKind::InternalError, format!("I/O error: {e}"))
        };
        let mut buf = vec![0u8; 1 << 20];
        for f in &self.files {
            let mut target: PathBuf = out_dir.to_path_buf();
            target.extend(f.path.split('/'));
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent).map_err(io)?;
            }
            let mut w = std::io::BufWriter::new(std::fs::File::create(&target).map_err(io)?);
            let mut done = 0u64;
            while done < f.size {
                let n = usize::try_from((f.size - done).min(buf.len() as u64)).unwrap_or(buf.len());
                src.read_at(f.offset + done, &mut buf[..n])?;
                w.write_all(&buf[..n]).map_err(io)?;
                done += n as u64;
            }
            w.flush().map_err(io)?;
        }
        Ok(())
    }
}
