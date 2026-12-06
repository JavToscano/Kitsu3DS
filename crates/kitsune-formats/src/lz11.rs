//! LZ11 decompression: the forward LZ77 variant games use for files inside their archives.
//!
//! A stream is the byte `0x11`, the decompressed size in three bytes (little-endian; zero
//! means the size is in the next four), then groups of a flag byte and eight items, most
//! significant flag first. A clear flag is one literal byte; a set flag is a copy from what
//! was already written, in one of three encodings told apart by the first nibble.

use crate::invalid;
use kitsune_errors::Result;

/// Largest decompressed size accepted (guards against hostile headers).
pub const MAX_DECOMPRESSED: usize = 256 << 20;

/// The decompressed size `data` announces, if it starts like an LZ11 stream.
pub fn announced_size(data: &[u8]) -> Option<usize> {
    if data.len() < 5 || data[0] != 0x11 {
        return None;
    }
    let size = usize::from(data[1]) | usize::from(data[2]) << 8 | usize::from(data[3]) << 16;
    match size {
        0 if data.len() >= 8 => {
            Some(u32::from_le_bytes([data[4], data[5], data[6], data[7]]) as usize)
        }
        0 => None,
        size => Some(size),
    }
}

/// Decompresses the LZ11 stream `data`.
pub fn decompress(data: &[u8]) -> Result<Vec<u8>> {
    let size = announced_size(data)
        .filter(|&n| n <= MAX_DECOMPRESSED)
        .ok_or_else(|| invalid("not an LZ11 stream"))?;
    let mut src = if data[1..4] == [0; 3] { 8 } else { 4 };
    let mut out = Vec::with_capacity(size);
    let early = || invalid("LZ11 stream ended early");
    while out.len() < size {
        let flags = *data.get(src).ok_or_else(early)?;
        src += 1;
        for bit in (0..8).rev() {
            if out.len() >= size {
                break;
            }
            if flags >> bit & 1 == 0 {
                out.push(*data.get(src).ok_or_else(early)?);
                src += 1;
                continue;
            }
            let b = data.get(src..src + 2).ok_or_else(early)?;
            let (len, back, used) = match b[0] >> 4 {
                0 => {
                    let b = data.get(src..src + 3).ok_or_else(early)?;
                    let len = (usize::from(b[0] & 0xF) << 4 | usize::from(b[1] >> 4)) + 0x11;
                    (len, usize::from(b[1] & 0xF) << 8 | usize::from(b[2]), 3)
                }
                1 => {
                    let b = data.get(src..src + 4).ok_or_else(early)?;
                    let len = (usize::from(b[0] & 0xF) << 12
                        | usize::from(b[1]) << 4
                        | usize::from(b[2] >> 4))
                        + 0x111;
                    (len, usize::from(b[2] & 0xF) << 8 | usize::from(b[3]), 4)
                }
                n => (
                    usize::from(n) + 1,
                    usize::from(b[0] & 0xF) << 8 | usize::from(b[1]),
                    2,
                ),
            };
            src += used;
            let from = out
                .len()
                .checked_sub(back + 1)
                .ok_or_else(|| invalid("LZ11 copy from before the start"))?;
            for i in 0..len.min(size - out.len()) {
                out.push(out[from + i]);
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literals_and_the_three_copies() {
        // "abc", then a short copy of 3 from 3 back, then a medium copy of 0x11 from 1 back.
        let stream = [
            0x11,
            23,
            0,
            0,
            0b0001_1000,
            b'a',
            b'b',
            b'c',
            0x20,
            0x02,
            0x00,
            0x00,
            0x00,
        ];
        let out = decompress(&stream).unwrap();
        assert_eq!(&out[..6], b"abcabc");
        assert_eq!(out.len(), 23);
        assert!(out[6..].iter().all(|&b| b == b'c'));
    }

    #[test]
    fn refuses_what_is_cut_or_points_before_the_start() {
        assert!(decompress(&[0x11, 9, 0, 0, 0x00, b'a']).is_err());
        assert!(decompress(&[0x11, 9, 0, 0, 0x80, 0x20, 0x05]).is_err());
        assert!(decompress(&[0x10, 9, 0, 0, 0x00]).is_err());
    }
}
