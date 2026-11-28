//! Extended header (system control info part only).

use crate::{invalid, le_u16, le_u32, le_u64};
use kitsune_errors::Result;

const PAGE: u64 = 0x1000;

/// Code segment placement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CodeSet {
    /// Guest virtual address.
    pub address: u32,
    /// Pages reserved for the segment.
    pub pages: u32,
    /// Size in bytes.
    pub size: u32,
}

/// Parsed system control info.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExHeader {
    /// Application name (up to 8 characters).
    pub name: String,
    /// Whether ExeFS `.code` is compressed.
    pub code_compressed: bool,
    /// Remaster version.
    pub remaster_version: u16,
    /// `.text` segment.
    pub text: CodeSet,
    /// `.rodata` segment.
    pub rodata: CodeSet,
    /// `.data` segment.
    pub data: CodeSet,
    /// `.bss` size in bytes.
    pub bss_size: u32,
    /// Main thread stack size in bytes.
    pub stack_size: u32,
    /// Save data size in bytes.
    pub save_data_size: u64,
}

fn code_set(b: &[u8], o: usize, what: &str) -> Result<CodeSet> {
    let cs = CodeSet {
        address: le_u32(b, o),
        pages: le_u32(b, o + 4),
        size: le_u32(b, o + 8),
    };
    if u64::from(cs.size) > u64::from(cs.pages) * PAGE {
        return Err(invalid(format!(
            "{what} segment larger than its reserved pages"
        )));
    }
    Ok(cs)
}

impl ExHeader {
    /// Parses the first 0x200 bytes of the extended header.
    pub fn parse(b: &[u8]) -> Result<Self> {
        if b.len() < 0x200 {
            return Err(invalid("extended header truncated"));
        }
        let name_raw = &b[0..8];
        let end = name_raw.iter().position(|&c| c == 0).unwrap_or(8);
        Ok(Self {
            name: String::from_utf8_lossy(&name_raw[..end]).into_owned(),
            code_compressed: b[0x0D] & 1 != 0,
            remaster_version: le_u16(b, 0x0E),
            text: code_set(b, 0x10, "text")?,
            stack_size: le_u32(b, 0x1C),
            rodata: code_set(b, 0x20, "rodata")?,
            data: code_set(b, 0x30, "data")?,
            bss_size: le_u32(b, 0x3C),
            save_data_size: le_u64(b, 0x1C0),
        })
    }
}
