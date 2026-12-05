//! ExeFS: the small file table holding `.code`, `icon`, `banner` and `logo`.

use crate::reader::{ReadAt, read_array, read_vec};
use crate::{invalid, le_u32};
use kitsune_errors::Result;

/// Size of the ExeFS header; file offsets are relative to its end.
pub const HEADER_SIZE: u64 = 0x200;
const MAX_FILES: usize = 10;
const ALIGN: u64 = 0x200;

/// One ExeFS file entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExeFsEntry {
    /// File name, for example `.code`.
    pub name: String,
    /// Offset from the end of the ExeFS header.
    pub offset: u64,
    /// Size in bytes.
    pub size: u64,
}

/// A parsed ExeFS located inside a source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExeFs {
    base: u64,
    /// Files in table order.
    pub entries: Vec<ExeFsEntry>,
}

impl ExeFs {
    /// Parses the ExeFS at absolute offset `base` spanning `size` bytes.
    pub fn parse(src: &dyn ReadAt, base: u64, size: u64) -> Result<Self> {
        if size < HEADER_SIZE {
            return Err(invalid("ExeFS smaller than its header"));
        }
        let h: [u8; HEADER_SIZE as usize] = read_array(src, base)?;
        let mut entries: Vec<ExeFsEntry> = Vec::new();
        for i in 0..MAX_FILES {
            let e = i * 16;
            let raw = &h[e..e + 8];
            if raw.iter().all(|&c| c == 0) {
                continue;
            }
            let end = raw.iter().position(|&c| c == 0).unwrap_or(raw.len());
            let name_bytes = &raw[..end];
            if !name_bytes.iter().all(|c| (0x20..0x7f).contains(c)) {
                return Err(invalid("ExeFS file name is not printable ASCII")
                    .with_context("entry", i.to_string()));
            }
            let name = String::from_utf8_lossy(name_bytes).into_owned();
            if entries.iter().any(|x| x.name == name) {
                return Err(invalid("duplicate ExeFS file name").with_context("name", name));
            }
            let offset = u64::from(le_u32(&h, e + 8));
            let fsize = u64::from(le_u32(&h, e + 12));
            if offset % ALIGN != 0 {
                return Err(
                    invalid("ExeFS file offset is not 0x200-aligned").with_context("name", name)
                );
            }
            let end = HEADER_SIZE + offset + fsize; // cannot overflow: both are u32-derived
            if end > size {
                return Err(invalid("ExeFS file outside ExeFS").with_context("name", name));
            }
            entries.push(ExeFsEntry {
                name,
                offset,
                size: fsize,
            });
        }
        let mut sorted: Vec<&ExeFsEntry> = entries.iter().filter(|e| e.size > 0).collect();
        sorted.sort_by_key(|e| e.offset);
        for w in sorted.windows(2) {
            if w[0].offset + w[0].size > w[1].offset {
                return Err(invalid("ExeFS files overlap")
                    .with_context("a", w[0].name.clone())
                    .with_context("b", w[1].name.clone()));
            }
        }
        Ok(Self { base, entries })
    }

    /// Looks up a file entry by name.
    pub fn entry(&self, name: &str) -> Option<&ExeFsEntry> {
        self.entries.iter().find(|e| e.name == name)
    }

    /// The absolute offset and size of a file inside the source.
    pub fn file_range(&self, name: &str) -> Option<(u64, u64)> {
        self.entry(name)
            .map(|e| (self.base + HEADER_SIZE + e.offset, e.size))
    }

    /// Reads a file's raw bytes (`.code` may still be compressed).
    pub fn read_file(&self, src: &dyn ReadAt, name: &str) -> Result<Vec<u8>> {
        let e = self
            .entry(name)
            .ok_or_else(|| invalid("ExeFS file not found").with_context("name", name))?;
        read_vec(src, self.base + HEADER_SIZE + e.offset, e.size)
    }
}
