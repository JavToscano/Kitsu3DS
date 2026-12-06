//! Parsers for Nintendo 3DS containers, written from public format documentation.
//!
//! All parsers read through [`ReadAt`] so large files are never loaded whole, treat every
//! field as untrusted, use checked arithmetic, and return structured [`KitsuneError`]s.
//! Encrypted content is rejected with `UnsupportedEncryption`; no keys are handled here.
//!
//! Also here: the GARC archives and the LZ11 compression some games use for their own files.
//!
//! Not implemented yet: hash-tree verification, CIA, 3DSX, ELF.

pub mod blz;
pub mod cro;
pub mod exefs;
pub mod exheader;
pub mod garc;
pub mod inspect;
pub mod lz11;
pub mod ncch;
pub mod ncsd;
pub mod png;
pub mod reader;
pub mod romfs;
pub mod smdh;
pub mod unpack;

#[cfg(any(test, feature = "fixtures"))]
pub mod testutil;

#[cfg(test)]
mod tests;

pub use inspect::{Inspection, detect_format, inspect};
pub use kitsune_errors::{ErrorKind, KitsuneError, Result};
pub use reader::{ReadAt, SeekSource};

pub(crate) fn invalid(msg: impl Into<String>) -> KitsuneError {
    KitsuneError::new(ErrorKind::InvalidContainer, msg)
}

pub(crate) fn le_u16(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}

pub(crate) fn le_u32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

pub(crate) fn le_u64(b: &[u8], o: usize) -> u64 {
    let mut a = [0u8; 8];
    a.copy_from_slice(&b[o..o + 8]);
    u64::from_le_bytes(a)
}
