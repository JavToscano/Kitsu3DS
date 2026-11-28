//! Guest memory interface (to move into its own crate when `kitsune-memory` is created).

use kitsune_errors::{ErrorKind, KitsuneError, Result};

/// Guest memory as seen by the CPU. Accesses may be unaligned; the implementation decides what
/// that means (the 3DS enables unaligned access, so plain little-endian composition is correct).
pub trait Memory {
    /// Reads a byte.
    fn read_u8(&self, address: u32) -> Result<u8>;
    /// Reads a little-endian halfword.
    fn read_u16(&self, address: u32) -> Result<u16>;
    /// Reads a little-endian word.
    fn read_u32(&self, address: u32) -> Result<u32>;
    /// Writes a byte.
    fn write_u8(&mut self, address: u32, value: u8) -> Result<()>;
    /// Writes a little-endian halfword.
    fn write_u16(&mut self, address: u32, value: u16) -> Result<()>;
    /// Writes a little-endian word.
    fn write_u32(&mut self, address: u32, value: u32) -> Result<()>;
}

/// A flat RAM region starting at address 0, for tests and tools.
#[derive(Debug, Clone)]
pub struct FlatMemory {
    bytes: Vec<u8>,
}

impl FlatMemory {
    /// Creates `size` zeroed bytes.
    pub fn new(size: usize) -> Self {
        Self {
            bytes: vec![0; size],
        }
    }

    /// Copies `words` (little-endian) to `address`.
    pub fn load_words(&mut self, address: u32, words: &[u32]) -> Result<()> {
        for (i, w) in words.iter().enumerate() {
            self.write_u32(address + 4 * i as u32, *w)?;
        }
        Ok(())
    }

    fn range(&self, address: u32, len: usize) -> Result<std::ops::Range<usize>> {
        let start = address as usize;
        let end = start + len;
        if end > self.bytes.len() {
            return Err(KitsuneError::new(
                ErrorKind::InvalidMemoryAccess,
                "access outside guest memory",
            )
            .with_context("address", format!("{address:#010x}")));
        }
        Ok(start..end)
    }
}

impl Memory for FlatMemory {
    fn read_u8(&self, a: u32) -> Result<u8> {
        Ok(self.bytes[self.range(a, 1)?][0])
    }
    fn read_u16(&self, a: u32) -> Result<u16> {
        let r = self.range(a, 2)?;
        Ok(u16::from_le_bytes([
            self.bytes[r.start],
            self.bytes[r.start + 1],
        ]))
    }
    fn read_u32(&self, a: u32) -> Result<u32> {
        let r = self.range(a, 4)?;
        let b = &self.bytes[r];
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn write_u8(&mut self, a: u32, v: u8) -> Result<()> {
        let r = self.range(a, 1)?;
        self.bytes[r.start] = v;
        Ok(())
    }
    fn write_u16(&mut self, a: u32, v: u16) -> Result<()> {
        let r = self.range(a, 2)?;
        self.bytes[r].copy_from_slice(&v.to_le_bytes());
        Ok(())
    }
    fn write_u32(&mut self, a: u32, v: u32) -> Result<()> {
        let r = self.range(a, 4)?;
        self.bytes[r].copy_from_slice(&v.to_le_bytes());
        Ok(())
    }
}
