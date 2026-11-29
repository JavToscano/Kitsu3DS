//! CRO0 / CRS0 relocatable modules ("DLLs" of 3DS software), read-only view of the header.
//!
//! Written from 3dbrew's "CRO0" page. A file starts with four SHA-256 hashes (0x80 bytes), then
//! the header; every `*_offset` field is a file offset (the runtime later turns them into
//! addresses). This parser only validates that every table lies inside the file and exposes the
//! fields; linking is done by the HLE `ldr:ro` service.

use crate::{invalid, le_u32};
use kitsune_errors::Result;

/// Size of the hash block before the magic.
pub const HASH_BLOCK: usize = 0x80;
/// Size of the header after the hash block, up to and including the last documented field.
pub const HEADER_END: usize = 0x138;

/// A table: file offset, entry count and entry size in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Table {
    /// File offset of the first entry.
    pub offset: u32,
    /// Number of entries.
    pub count: u32,
    /// Size of one entry in bytes.
    pub entry_size: u32,
}

impl Table {
    /// Byte size of the whole table.
    pub fn byte_len(&self) -> u64 {
        u64::from(self.count) * u64::from(self.entry_size)
    }

    /// File offset of entry `index`, if it exists.
    pub fn entry(&self, index: u32) -> Option<u32> {
        (index < self.count).then(|| self.offset + index * self.entry_size)
    }
}

/// Segment types of the segment table.
pub mod segment_type {
    /// Executable code (`.text`).
    pub const CODE: u32 = 0;
    /// Read-only data.
    pub const RODATA: u32 = 1;
    /// Read/write data (`.data`).
    pub const DATA: u32 = 2;
    /// Zero-initialised data (`.bss`).
    pub const BSS: u32 = 3;
}

/// The parsed CRO header (offsets still relative to the start of the file's magic field's
/// containing image, i.e. file offsets).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CroHeader {
    /// `true` when the magic is `FIXD` (already fixed up by the runtime).
    pub fixed: bool,
    /// Offset of the module name string.
    pub name_offset: u32,
    /// Size of the file in bytes.
    pub file_size: u32,
    /// Size of `.bss`.
    pub bss_size: u32,
    /// Segment tag of `nnroControlObject_` (0xFFFFFFFF in a CRS).
    pub control_object: u32,
    /// Segment tags of the `OnLoad`, `OnExit` and `OnUnresolved` functions (0xFFFFFFFF if none).
    pub on_load: u32,
    /// See [`CroHeader::on_load`].
    pub on_exit: u32,
    /// See [`CroHeader::on_load`].
    pub on_unresolved: u32,
    /// Code offset and size.
    pub code: (u32, u32),
    /// `.data` offset and size.
    pub data: (u32, u32),
    /// Module name offset and size.
    pub module_name: (u32, u32),
    /// Segment table (12-byte entries).
    pub segments: Table,
    /// Named export table (8-byte entries).
    pub named_exports: Table,
    /// Indexed export table (4-byte entries).
    pub indexed_exports: Table,
    /// Export strings: offset and size.
    pub export_strings: (u32, u32),
    /// Export trie (8-byte entries).
    pub export_trie: Table,
    /// Import module table (20-byte entries).
    pub import_modules: Table,
    /// Import relocations (12-byte entries).
    pub import_relocations: Table,
    /// Named import table (8-byte entries).
    pub named_imports: Table,
    /// Indexed import table (8-byte entries).
    pub indexed_imports: Table,
    /// Anonymous import table (8-byte entries).
    pub anonymous_imports: Table,
    /// Import strings: offset and size.
    pub import_strings: (u32, u32),
    /// Relocation base parameters of the "unknown" relocations (8-byte entries).
    pub unknown_base_params: Table,
    /// Internal relocations (12-byte entries).
    pub internal_relocations: Table,
    /// "Unknown" relocations (12-byte entries).
    pub unknown_relocations: Table,
}

impl CroHeader {
    /// Parses the header of the CRO or CRS in `file` and checks that every table is inside it.
    pub fn parse(file: &[u8]) -> Result<Self> {
        if file.len() < HEADER_END {
            return Err(invalid("CRO is smaller than its header"));
        }
        let fixed = match &file[0x80..0x84] {
            b"CRO0" => false,
            b"FIXD" => true,
            _ => return Err(invalid("not a CRO0 file (bad magic)")),
        };
        let w = |at: usize| le_u32(file, at);
        let table = |at: usize, entry_size: u32| Table {
            offset: w(at),
            count: w(at + 4),
            entry_size,
        };
        let h = Self {
            fixed,
            name_offset: w(0x84),
            file_size: w(0x90),
            bss_size: w(0x94),
            control_object: w(0xA0),
            on_load: w(0xA4),
            on_exit: w(0xA8),
            on_unresolved: w(0xAC),
            code: (w(0xB0), w(0xB4)),
            data: (w(0xB8), w(0xBC)),
            module_name: (w(0xC0), w(0xC4)),
            segments: table(0xC8, 12),
            named_exports: table(0xD0, 8),
            indexed_exports: table(0xD8, 4),
            export_strings: (w(0xE0), w(0xE4)),
            export_trie: table(0xE8, 8),
            import_modules: table(0xF0, 20),
            import_relocations: table(0xF8, 12),
            named_imports: table(0x100, 8),
            indexed_imports: table(0x108, 8),
            anonymous_imports: table(0x110, 8),
            import_strings: (w(0x118), w(0x11C)),
            unknown_base_params: table(0x120, 8),
            internal_relocations: table(0x128, 12),
            unknown_relocations: table(0x130, 12),
        };
        let len = file.len() as u64;
        if u64::from(h.file_size) > len || (h.file_size as usize) < HEADER_END {
            return Err(invalid("CRO file size field is inconsistent")
                .with_context("file_size", h.file_size.to_string()));
        }
        let size = u64::from(h.file_size);
        let tables = [
            ("segments", h.segments),
            ("named exports", h.named_exports),
            ("indexed exports", h.indexed_exports),
            ("export trie", h.export_trie),
            ("import modules", h.import_modules),
            ("import relocations", h.import_relocations),
            ("named imports", h.named_imports),
            ("indexed imports", h.indexed_imports),
            ("anonymous imports", h.anonymous_imports),
            ("unknown base params", h.unknown_base_params),
            ("internal relocations", h.internal_relocations),
            ("unknown relocations", h.unknown_relocations),
        ];
        for (name, t) in tables {
            if t.count != 0 && u64::from(t.offset) + t.byte_len() > size {
                return Err(invalid("CRO table is outside the file")
                    .with_context("table", name)
                    .with_context("offset", format!("{:#x}", t.offset))
                    .with_context("count", t.count.to_string()));
            }
        }
        for (name, (offset, len)) in [
            ("export strings", h.export_strings),
            ("import strings", h.import_strings),
            ("module name", h.module_name),
            ("code", h.code),
            ("data", h.data),
        ] {
            if u64::from(offset) + u64::from(len) > size {
                return Err(invalid("CRO region is outside the file")
                    .with_context("region", name)
                    .with_context("offset", format!("{offset:#x}")));
            }
        }
        Ok(h)
    }
}

/// One entry of the segment table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Segment {
    /// Offset of the segment in the file (for bss: its address-space position, unused).
    pub offset: u32,
    /// Size in bytes.
    pub size: u32,
    /// One of [`segment_type`].
    pub kind: u32,
}

/// Reads the segment table of `file` (already validated by [`CroHeader::parse`]).
pub fn segments(file: &[u8], header: &CroHeader) -> Vec<Segment> {
    (0..header.segments.count)
        .filter_map(|i| header.segments.entry(i))
        .map(|at| Segment {
            offset: le_u32(file, at as usize),
            size: le_u32(file, at as usize + 4),
            kind: le_u32(file, at as usize + 8),
        })
        .collect()
}

/// A segment tag: the low 4 bits select a segment, the rest is the offset inside it.
pub fn split_tag(tag: u32) -> (u32, u32) {
    (tag & 0xF, tag >> 4)
}

/// Reads a NUL-terminated string at `offset` in `file` (lossy ASCII), or `None` if it runs out
/// of bounds.
pub fn c_string(file: &[u8], offset: u32) -> Option<String> {
    let rest = file.get(offset as usize..)?;
    let end = rest.iter().position(|&b| b == 0)?;
    Some(String::from_utf8_lossy(&rest[..end]).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A minimal valid CRO: header only, every table empty, one name string.
    fn minimal() -> Vec<u8> {
        let mut f = vec![0u8; 0x200];
        f[0x80..0x84].copy_from_slice(b"CRO0");
        let mut put = |at: usize, v: u32| f[at..at + 4].copy_from_slice(&v.to_le_bytes());
        put(0x84, 0x140);
        put(0x90, 0x200);
        put(0xC0, 0x140);
        put(0xC4, 5);
        f[0x140..0x145].copy_from_slice(b"Test\0");
        f
    }

    #[test]
    fn minimal_header_parses() {
        let f = minimal();
        let h = CroHeader::parse(&f).unwrap();
        assert!(!h.fixed);
        assert_eq!(h.file_size, 0x200);
        assert_eq!(c_string(&f, h.name_offset).as_deref(), Some("Test"));
        assert!(segments(&f, &h).is_empty());
    }

    #[test]
    fn bad_magic_and_out_of_bounds_tables_are_rejected() {
        let mut f = minimal();
        f[0x80] = b'X';
        assert!(CroHeader::parse(&f).is_err());
        let mut f = minimal();
        f[0xC8..0xCC].copy_from_slice(&0x1F0u32.to_le_bytes());
        f[0xCC..0xD0].copy_from_slice(&2u32.to_le_bytes());
        assert!(
            CroHeader::parse(&f).is_err(),
            "segment table crosses the end"
        );
        assert!(CroHeader::parse(&f[..0x100]).is_err(), "truncated file");
    }

    #[test]
    fn tags_split_into_segment_and_offset() {
        assert_eq!(split_tag(0x0000_1232), (2, 0x123));
    }
}
