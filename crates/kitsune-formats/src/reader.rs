//! Bounds-checked random-access reading.

use crate::invalid;
use kitsune_errors::{ErrorKind, KitsuneError, Result};
use std::io::{Read, Seek, SeekFrom};
use std::sync::Mutex;

/// Random-access byte source. Implementations must fail, never panic, when out of bounds.
pub trait ReadAt {
    /// Total length in bytes.
    fn len(&self) -> u64;

    /// Whether the source is empty.
    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Fills `buf` from `offset`, or fails if the range is not fully inside the source.
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<()>;
}

fn out_of_bounds(offset: u64, len: usize) -> KitsuneError {
    invalid("read outside file bounds")
        .with_context("offset", format!("{offset:#x}"))
        .with_context("length", format!("{len:#x}"))
}

impl ReadAt for [u8] {
    fn len(&self) -> u64 {
        <[u8]>::len(self) as u64
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<()> {
        let end = offset
            .checked_add(buf.len() as u64)
            .ok_or_else(|| out_of_bounds(offset, buf.len()))?;
        if end > ReadAt::len(self) {
            return Err(out_of_bounds(offset, buf.len()));
        }
        // `end <= len` fits in usize, so `offset` does too.
        let start = offset as usize;
        buf.copy_from_slice(&self[start..start + buf.len()]);
        Ok(())
    }
}

impl ReadAt for Vec<u8> {
    fn len(&self) -> u64 {
        self.as_slice().len() as u64
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<()> {
        self.as_slice().read_at(offset, buf)
    }
}

/// Adapts any `Read + Seek` (for example a file) into a [`ReadAt`].
pub struct SeekSource<R: Read + Seek> {
    inner: Mutex<R>,
    len: u64,
}

impl<R: Read + Seek> SeekSource<R> {
    /// Wraps `reader`, measuring its length.
    pub fn new(mut reader: R) -> Result<Self> {
        let len = reader.seek(SeekFrom::End(0)).map_err(io_error)?;
        Ok(Self {
            inner: Mutex::new(reader),
            len,
        })
    }
}

fn io_error(e: std::io::Error) -> KitsuneError {
    KitsuneError::new(ErrorKind::InternalError, format!("I/O error: {e}"))
}

impl<R: Read + Seek> ReadAt for SeekSource<R> {
    fn len(&self) -> u64 {
        self.len
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<()> {
        let end = offset
            .checked_add(buf.len() as u64)
            .ok_or_else(|| out_of_bounds(offset, buf.len()))?;
        if end > self.len {
            return Err(out_of_bounds(offset, buf.len()));
        }
        let mut r = self
            .inner
            .lock()
            .map_err(|_| KitsuneError::new(ErrorKind::InternalError, "reader lock poisoned"))?;
        r.seek(SeekFrom::Start(offset)).map_err(io_error)?;
        r.read_exact(buf).map_err(io_error)
    }
}

/// Reads exactly `N` bytes at `offset`.
pub(crate) fn read_array<const N: usize>(src: &dyn ReadAt, offset: u64) -> Result<[u8; N]> {
    let mut a = [0u8; N];
    src.read_at(offset, &mut a)?;
    Ok(a)
}

/// Reads `len` bytes at `offset`. `len` is validated against the source length *before*
/// allocating, so a hostile size field cannot cause a huge allocation.
pub(crate) fn read_vec(src: &dyn ReadAt, offset: u64, len: u64) -> Result<Vec<u8>> {
    if len > src.len() {
        return Err(out_of_bounds(
            offset,
            usize::try_from(len).unwrap_or(usize::MAX),
        ));
    }
    let mut v = vec![0u8; len as usize];
    src.read_at(offset, &mut v)?;
    Ok(v)
}
