//! Backwards LZ77 decompression used for ExeFS `.code`.
//!
//! The stream is read from its end towards its start. The last 8 bytes are a footer: a `u32`
//! whose low 24 bits are the compressed length and whose top byte is the footer length, then a
//! `u32` giving how many bytes the data grows when decompressed.

use crate::{invalid, le_u32};
use kitsune_errors::Result;

/// Largest decompressed size accepted (guards against hostile footers).
pub const MAX_DECOMPRESSED: usize = 128 << 20;

/// Decompresses `data`, returning it unchanged when the footer says it is not compressed.
pub fn decompress(data: &[u8]) -> Result<Vec<u8>> {
    let len = data.len();
    if len < 8 {
        return Err(invalid("compressed code too small for a footer"));
    }
    let growth = le_u32(data, len - 4) as usize;
    if growth == 0 {
        return Ok(data.to_vec());
    }
    let word = le_u32(data, len - 8);
    let footer_len = (word >> 24) as usize;
    let comp_len = (word & 0x00FF_FFFF) as usize;
    if footer_len < 8 || footer_len > comp_len || comp_len > len {
        return Err(invalid("inconsistent compression footer"));
    }
    let out_len = len
        .checked_add(growth)
        .filter(|&n| n <= MAX_DECOMPRESSED)
        .ok_or_else(|| invalid("decompressed code size is unreasonable"))?;

    // The uncompressed prefix is copied as is; the rest is rebuilt back to front.
    let stop_src = len - comp_len;
    let stop_dst = stop_src;
    let mut out = vec![0u8; out_len];
    out[..stop_src].copy_from_slice(&data[..stop_src]);

    let mut src = len - footer_len;
    let mut dst = out_len;
    let mut flags = 0u8;
    let mut mask = 0u8;

    let next = |src: &mut usize| -> Result<u8> {
        if *src <= stop_src {
            return Err(invalid("compressed code ended early"));
        }
        *src -= 1;
        Ok(data[*src])
    };

    while dst > stop_dst {
        mask >>= 1;
        if mask == 0 {
            flags = next(&mut src)?;
            mask = 0x80;
        }
        if flags & mask == 0 {
            dst -= 1;
            out[dst] = next(&mut src)?;
        } else {
            let hi = u16::from(next(&mut src)?);
            let lo = u16::from(next(&mut src)?);
            let v = (hi << 8) | lo;
            let count = usize::from(v >> 12) + 3;
            let distance = usize::from(v & 0x0FFF) + 3;
            for _ in 0..count.min(dst - stop_dst) {
                dst -= 1;
                let from = dst + distance;
                if from >= out_len {
                    return Err(invalid("compressed code references data past its end"));
                }
                out[dst] = out[from];
            }
        }
    }
    Ok(out)
}
