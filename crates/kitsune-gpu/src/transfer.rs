//! Memory-side GPU operations: memory fill, DMA, texture copy and display transfer.
//!
//! Register meanings are from 3dbrew's "GPU/External Registers" page ("Memory Fill" and
//! "Transfer Engine"). Addresses are guest virtual addresses (linear heap or VRAM).

use crate::format::{PixelFormat, tiled_offset};
use kitsune_errors::{ErrorKind, KitsuneError, Result};
use kitsune_memory::AddressSpace;

fn unsupported(msg: &str) -> KitsuneError {
    KitsuneError::new(ErrorKind::UnsupportedFormat, msg.to_string())
}

/// Reports a write that lands in the intro's forest VRAM region (debugging aid).
fn forest_write(kind: &str, dst: u32, detail: &str) {
    if crate::debug_env!("KITSUNE_FOREST_WRITE").is_some()
        && (0x1F07_0000..=0x1F27_FFFF).contains(&dst)
    {
        eprintln!("forest write {kind} dst {dst:#010x} {detail}");
    }
}

/// Fills `[start, end)` with a repeating pattern. `control` is the fill unit's control register:
/// bits 8..=9 select the width of the value (0 = 16 bits, 1 = 24 bits, 2 = 32 bits).
pub fn memory_fill(
    mem: &mut AddressSpace,
    start: u32,
    end: u32,
    value: u32,
    control: u32,
) -> Result<()> {
    let width = match (control >> 8) & 3 {
        0 => 2,
        1 | 3 => 3,
        _ => 4,
    };
    if end <= start {
        return Ok(());
    }
    if crate::debug_env!("KITSUNE_FOREST_WRITE").is_some() {
        forest_write("fill", start, &format!("end {end:#010x} value {value:#x}"));
    }
    let bytes = value.to_le_bytes();
    let len = (end - start) as usize;
    let mut data = vec![0u8; len];
    // Whole units are stored as fixed-size arrays (a plain store each, not a call to copy two
    // to four bytes); a trailing partial unit gets the first bytes of the value.
    fn fill<const N: usize>(data: &mut [u8], bytes: [u8; 4]) {
        let mut unit = [0u8; N];
        unit.copy_from_slice(&bytes[..N]);
        let (whole, rest) = data.as_chunks_mut::<N>();
        whole.fill(unit);
        let n = rest.len();
        rest.copy_from_slice(&bytes[..n]);
    }
    match width {
        2 => fill::<2>(&mut data, bytes),
        3 => fill::<3>(&mut data, bytes),
        _ => fill::<4>(&mut data, bytes),
    }
    mem.kernel_write(start, &data)
}

/// Copies `size` bytes (a DMA request).
pub fn dma(mem: &mut AddressSpace, src: u32, dst: u32, size: u32) -> Result<()> {
    forest_write("dma", dst, &format!("src {src:#010x} size {size:#x}"));
    let data = mem.read_bytes(src, size as usize)?;
    mem.kernel_write(dst, &data)
}

/// Raw copy with gaps between lines. `in_line` and `out_line` are the registers' values: line
/// width in bits 0..=15 and gap in bits 16..=31, both counted in 16-byte units (3dbrew, "GPU/
/// External Registers", transfer engine). A line width of 0 means one contiguous run. The two
/// sides are each one stream of bytes broken at its own width: a source of many short lines
/// may fill one long line of the destination.
pub fn texture_copy(
    mem: &mut AddressSpace,
    src: u32,
    dst: u32,
    size: u32,
    in_line: u32,
    out_line: u32,
) -> Result<()> {
    forest_write(
        "texture_copy",
        dst,
        &format!("src {src:#010x} size {size:#x}"),
    );
    let (in_w, in_gap) = (
        ((in_line & 0xFFFF) * 16) as usize,
        ((in_line >> 16) * 16) as usize,
    );
    let (out_w, out_gap) = (
        ((out_line & 0xFFFF) * 16) as usize,
        ((out_line >> 16) * 16) as usize,
    );
    let size = size as usize;
    if in_w == 0 || out_w == 0 {
        let data = mem.read_bytes(src, size)?;
        return mem.kernel_write(dst, &data);
    }
    let (mut done, mut s, mut d) = (0usize, src as usize, dst as usize);
    // Read and write lines independently: line widths may differ between source and destination.
    let mut pending: Vec<u8> = Vec::new();
    let mut read = 0usize;
    while done < size {
        while pending.len() < out_w && read < size {
            let n = in_w.min(size - read);
            pending.extend(mem.read_bytes(s as u32, n)?);
            read += n;
            s += in_w + in_gap;
        }
        let n = out_w.min(pending.len()).min(size - done);
        if n == 0 {
            break;
        }
        let chunk: Vec<u8> = pending.drain(..n).collect();
        mem.kernel_write(d as u32, &chunk)?;
        done += n;
        d += out_w + out_gap;
    }
    Ok(())
}

/// Parameters of a display transfer (GX command 3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DisplayTransfer {
    /// Source address.
    pub src: u32,
    /// Destination address.
    pub dst: u32,
    /// Source dimensions: width in bits 0..=15, height in bits 16..=31.
    pub in_dim: u32,
    /// Output dimensions, same layout.
    pub out_dim: u32,
    /// Transfer flags.
    pub flags: u32,
}

/// Runs a display transfer: reads the source (tiled by default), optionally downscales and
/// flips it, converts the pixel format and writes the destination (linear by default).
///
/// Flags (3dbrew): bit 0 vertical flip, bit 1 linear to tiled, bit 2 crop, bit 5 tiled to tiled,
/// bits 8..=10 input format, bits 12..=14 output format, bit 16 a source drawn in 32x32 blocks (read as any other; see below),
/// bits 24..=25 downscale (1 = 2x1, 2 = 2x2), applied to the output size given.
pub fn display_transfer(mem: &mut AddressSpace, t: DisplayTransfer) -> Result<()> {
    forest_write(
        "display_transfer",
        t.dst,
        &format!(
            "src {:#010x} in {:#x} out {:#x} flags {:#x}",
            t.src, t.in_dim, t.out_dim, t.flags
        ),
    );
    let f = t.flags;
    let (in_w, in_h) = ((t.in_dim & 0xFFFF) as usize, (t.in_dim >> 16) as usize);
    let (out_w, out_h) = ((t.out_dim & 0xFFFF) as usize, (t.out_dim >> 16) as usize);
    let in_fmt = PixelFormat::from_id((f >> 8) & 7).ok_or_else(|| unsupported("input format"))?;
    let out_fmt =
        PixelFormat::from_id((f >> 12) & 7).ok_or_else(|| unsupported("output format"))?;
    // Bit 16: the source is a render buffer drawn in 32x32 blocks (what the render buffer
    // block size register, 0x11B, chooses). Drawing here ignores that register and lays every
    // render buffer out in 8x8 blocks, so reading it the same way gives the picture drawn.
    // What cannot be done is to write a destination in 32x32 blocks: nothing draws that way.
    if f & (1 << 16) != 0 && f & ((1 << 1) | (1 << 5)) != 0 {
        return Err(unsupported("32x32 block tiling of the destination"));
    }
    let tiled_in = f & (1 << 1) == 0;
    let tiled_out = f & ((1 << 1) | (1 << 5)) != 0;
    let (sx, sy) = match (f >> 24) & 3 {
        0 => (1, 1),
        1 => (2, 1),
        2 => (2, 2),
        _ => return Err(unsupported("downscale mode 3")),
    };
    // The output size is given before the downscale: what gets written is that divided by the
    // scale (software passes the same size for both sides and lets the flag halve it).
    let (out_w, out_h) = (out_w / sx, out_h / sy);
    if in_w == 0 || in_h == 0 || out_w == 0 || out_h == 0 {
        return Ok(());
    }
    if (tiled_in && (in_w % 8 != 0 || in_h % 8 != 0))
        || (tiled_out && (out_w % 8 != 0 || out_h % 8 != 0))
    {
        return Err(unsupported(
            "tiled transfers need dimensions that are multiples of 8",
        ));
    }
    let (ibpp, obpp) = (in_fmt.bytes(), out_fmt.bytes());
    let src_addr = match crate::debug_env!("KITSUNE_FORCE_TRANSFER_SRC") {
        Some(spec) => {
            let mut parts = spec.split(':');
            let from = parts
                .next()
                .and_then(|v| u32::from_str_radix(v.trim_start_matches("0x"), 16).ok());
            let to = parts
                .next()
                .and_then(|v| u32::from_str_radix(v.trim_start_matches("0x"), 16).ok());
            match (from, to) {
                (Some(f), Some(t2)) if f == t.src => {
                    eprintln!("forced transfer src {:#x} -> {t2:#x}", t.src);
                    t2
                }
                _ => t.src,
            }
        }
        None => t.src,
    };
    let src = mem.read_bytes(src_addr, in_w * in_h * ibpp)?;
    let mut dst = vec![0u8; out_w * out_h * obpp];
    let fetch = |x: usize, y: usize| -> [u8; 4] {
        let at = if tiled_in {
            tiled_offset(x, y, in_w, ibpp)
        } else {
            (y * in_w + x) * ibpp
        };
        in_fmt.read(&src[at..at + ibpp])
    };
    for y in 0..out_h {
        for x in 0..out_w {
            let (bx, by) = (x * sx, y * sy);
            if bx + sx > in_w || by + sy > in_h {
                continue;
            }
            let mut acc = [0u32; 4];
            for dy in 0..sy {
                for dx in 0..sx {
                    let p = fetch(bx + dx, by + dy);
                    for (a, c) in acc.iter_mut().zip(p) {
                        *a += u32::from(c);
                    }
                }
            }
            let n = (sx * sy) as u32;
            let px = acc.map(|a| (a / n) as u8);
            let oy = if f & 1 != 0 { out_h - 1 - y } else { y };
            let at = if tiled_out {
                tiled_offset(x, oy, out_w, obpp)
            } else {
                (oy * out_w + x) * obpp
            };
            out_fmt.write(px, &mut dst[at..at + obpp]);
        }
    }
    mem.kernel_write(t.dst, &dst)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kitsune_memory::{Memory, Perm};

    const A: u32 = 0x1F00_0000;
    const B: u32 = 0x1F10_0000;

    fn mem() -> AddressSpace {
        let mut m = AddressSpace::new();
        m.map_zeroed(A, 0x20_0000, Perm::RW).unwrap();
        m
    }

    #[test]
    fn fill_repeats_the_value_with_the_selected_width() {
        let mut m = mem();
        memory_fill(&mut m, A, A + 8, 0x1122_3344, 2 << 8).unwrap();
        assert_eq!(
            m.read_bytes(A, 8).unwrap(),
            [0x44, 0x33, 0x22, 0x11, 0x44, 0x33, 0x22, 0x11]
        );
        memory_fill(&mut m, A, A + 6, 0x00AB_CDEF, 1 << 8).unwrap();
        assert_eq!(
            m.read_bytes(A, 6).unwrap(),
            [0xEF, 0xCD, 0xAB, 0xEF, 0xCD, 0xAB]
        );
        memory_fill(&mut m, A, A + 4, 0xBEEF, 0).unwrap();
        assert_eq!(m.read_bytes(A, 4).unwrap(), [0xEF, 0xBE, 0xEF, 0xBE]);
    }

    #[test]
    fn dma_copies_bytes() {
        let mut m = mem();
        m.write_bytes(A, &[1, 2, 3, 4]).unwrap();
        dma(&mut m, A, B, 4).unwrap();
        assert_eq!(m.read_bytes(B, 4).unwrap(), [1, 2, 3, 4]);
    }

    #[test]
    fn texture_copy_contiguous_and_with_gaps() {
        let mut m = mem();
        let data: Vec<u8> = (0..128).collect();
        m.write_bytes(A, &data).unwrap();
        texture_copy(&mut m, A, B, 32, 0, 0).unwrap();
        assert_eq!(m.read_bytes(B, 32).unwrap(), &data[..32]);
        // 16-byte lines (1 unit) from the source, written with a 16-byte gap after each line.
        texture_copy(&mut m, A, B + 0x100, 32, 1, 1 | (1 << 16)).unwrap();
        assert_eq!(m.read_bytes(B + 0x100, 16).unwrap(), &data[0..16]);
        assert_eq!(m.read_bytes(B + 0x110, 16).unwrap(), [0; 16]);
        assert_eq!(m.read_bytes(B + 0x120, 16).unwrap(), &data[16..32]);
        // Lines of different widths: 16-byte lines with a gap in, one 32-byte line out.
        texture_copy(&mut m, A, B + 0x200, 32, 1 | (1 << 16), 2).unwrap();
        assert_eq!(m.read_bytes(B + 0x200, 16).unwrap(), &data[0..16]);
        assert_eq!(m.read_bytes(B + 0x210, 16).unwrap(), &data[32..48]);
    }

    /// Writes a 16x16 RGBA8 image whose red channel is the pixel index into `A`, tiled.
    fn tiled_source(m: &mut AddressSpace) {
        for y in 0..16 {
            for x in 0..16 {
                let at = A + tiled_offset(x, y, 16, 4) as u32;
                m.write_bytes(at, &[255, 0, 0, (y * 16 + x) as u8]).unwrap();
            }
        }
    }

    #[test]
    fn tiled_to_linear_untiles_and_converts_rgba8_to_rgb8() {
        let mut m = mem();
        tiled_source(&mut m);
        display_transfer(
            &mut m,
            DisplayTransfer {
                src: A,
                dst: B,
                in_dim: 16 | (16 << 16),
                out_dim: 16 | (16 << 16),
                flags: 1 << 12, // RGBA8 -> RGB8, tiled -> linear
            },
        )
        .unwrap();
        // Pixel (x, y) of the output is the red channel (the stored byte 3) = y*16+x.
        for (x, y) in [(0usize, 0usize), (5, 3), (15, 15), (8, 9)] {
            let at = B + ((y * 16 + x) * 3) as u32;
            assert_eq!(m.read_u8(at + 2).unwrap(), (y * 16 + x) as u8, "({x},{y})");
        }
    }

    #[test]
    fn flip_and_linear_to_tiled() {
        let mut m = mem();
        // 8x8 RGB8 linear source, pixel (x,y) red = y*8+x.
        for y in 0..8 {
            for x in 0..8 {
                m.write_bytes(A + ((y * 8 + x) * 3) as u32, &[0, 0, (y * 8 + x) as u8])
                    .unwrap();
            }
        }
        display_transfer(
            &mut m,
            DisplayTransfer {
                src: A,
                dst: B,
                in_dim: 8 | (8 << 16),
                out_dim: 8 | (8 << 16),
                flags: 1 | (1 << 1) | (1 << 8) | (1 << 12), // flip, linear->tiled, RGB8 both
            },
        )
        .unwrap();
        // Output (x, y) comes from input (x, 7 - y), stored tiled.
        let at = B + tiled_offset(3, 1, 8, 3) as u32;
        assert_eq!(m.read_u8(at + 2).unwrap(), (6 * 8 + 3) as u8);
    }

    #[test]
    fn two_by_two_downscale_averages() {
        let mut m = mem();
        // 16x16 linear RGBA8: left half 0, right half 200 in the red channel, with a column of
        // 100 at x = 8 to check that averaging happens across the 2x2 block.
        for y in 0..16 {
            for x in 0..16 {
                let v = if x < 8 {
                    0
                } else if x == 8 {
                    100
                } else {
                    200
                };
                m.write_bytes(A + ((y * 16 + x) * 4) as u32, &[255, 0, 0, v])
                    .unwrap();
            }
        }
        display_transfer(
            &mut m,
            DisplayTransfer {
                src: A,
                dst: B,
                in_dim: 16 | (16 << 16),
                out_dim: 16 | (16 << 16), // before the downscale: 8x8 is written
                flags: (1 << 1) | (2 << 24), // linear -> tiled, 2x2 box downscale
            },
        )
        .unwrap();
        let red = |x: usize, y: usize| m.read_u8(B + tiled_offset(x, y, 8, 4) as u32 + 3).unwrap();
        assert_eq!(red(0, 0), 0);
        assert_eq!(red(3, 5), 0);
        assert_eq!(red(4, 0), 150, "(100 + 200) / 2");
        assert_eq!(red(7, 7), 200);
    }

    #[test]
    fn unsupported_and_misaligned_requests_are_refused() {
        let mut m = mem();
        let base = DisplayTransfer {
            src: A,
            dst: B,
            in_dim: 16 | (16 << 16),
            out_dim: 16 | (16 << 16),
            flags: 0,
        };
        // A source drawn in 32x32 blocks is read; a destination in them is not written.
        assert!(
            display_transfer(
                &mut m,
                DisplayTransfer {
                    flags: 1 << 16,
                    ..base
                }
            )
            .is_ok()
        );
        assert!(
            display_transfer(
                &mut m,
                DisplayTransfer {
                    flags: (1 << 16) | (1 << 1),
                    ..base
                }
            )
            .is_err()
        );
        assert!(
            display_transfer(
                &mut m,
                DisplayTransfer {
                    flags: 5 << 8,
                    ..base
                }
            )
            .is_err()
        );
        assert!(
            display_transfer(
                &mut m,
                DisplayTransfer {
                    in_dim: 12 | (16 << 16),
                    ..base
                }
            )
            .is_err()
        );
    }
}
