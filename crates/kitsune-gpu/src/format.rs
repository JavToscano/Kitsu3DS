//! Pixel formats of framebuffers and render targets, and the 8x8 block (Morton) tiling.

/// Colour formats used by framebuffers and display transfers (ids 0..=4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixelFormat {
    /// 32-bit: stored as bytes A, B, G, R.
    Rgba8,
    /// 24-bit: stored as bytes B, G, R.
    Rgb8,
    /// 16-bit little-endian: R5 G6 B5.
    Rgb565,
    /// 16-bit little-endian: R5 G5 B5 A1.
    Rgb5a1,
    /// 16-bit little-endian: R4 G4 B4 A4.
    Rgba4,
}

impl kitsune_memory::state::State for PixelFormat {
    fn save(&self, w: &mut kitsune_memory::state::Writer) {
        w.put(&match self {
            Self::Rgba8 => 0u8,
            Self::Rgb8 => 1,
            Self::Rgb565 => 2,
            Self::Rgb5a1 => 3,
            Self::Rgba4 => 4,
        });
    }
    fn load(r: &mut kitsune_memory::state::Reader<'_>) -> kitsune_errors::Result<Self> {
        Self::from_id(u32::from(r.get::<u8>()?))
            .ok_or_else(|| kitsune_memory::state::invalid("pixel format"))
    }
}

impl PixelFormat {
    /// Decodes a format id (0..=4).
    pub fn from_id(id: u32) -> Option<Self> {
        Some(match id {
            0 => Self::Rgba8,
            1 => Self::Rgb8,
            2 => Self::Rgb565,
            3 => Self::Rgb5a1,
            4 => Self::Rgba4,
            _ => return None,
        })
    }

    /// Bytes per pixel.
    pub fn bytes(self) -> usize {
        match self {
            Self::Rgba8 => 4,
            Self::Rgb8 => 3,
            _ => 2,
        }
    }

    /// Reads one pixel as `[r, g, b, a]`, each expanded to 8 bits.
    pub fn read(self, p: &[u8]) -> [u8; 4] {
        let expand = |v: u16, bits: u32| -> u8 {
            let max = (1u32 << bits) - 1;
            ((u32::from(v) * 255 + max / 2) / max) as u8
        };
        match self {
            Self::Rgba8 => [p[3], p[2], p[1], p[0]],
            Self::Rgb8 => [p[2], p[1], p[0], 255],
            Self::Rgb565 => {
                let v = u16::from_le_bytes([p[0], p[1]]);
                [
                    expand(v >> 11, 5),
                    expand((v >> 5) & 0x3F, 6),
                    expand(v & 0x1F, 5),
                    255,
                ]
            }
            Self::Rgb5a1 => {
                let v = u16::from_le_bytes([p[0], p[1]]);
                [
                    expand(v >> 11, 5),
                    expand((v >> 6) & 0x1F, 5),
                    expand((v >> 1) & 0x1F, 5),
                    if v & 1 != 0 { 255 } else { 0 },
                ]
            }
            Self::Rgba4 => {
                let v = u16::from_le_bytes([p[0], p[1]]);
                [
                    expand(v >> 12, 4),
                    expand((v >> 8) & 0xF, 4),
                    expand((v >> 4) & 0xF, 4),
                    expand(v & 0xF, 4),
                ]
            }
        }
    }

    /// Writes one `[r, g, b, a]` pixel (8 bits per channel, truncated to the format).
    pub fn write(self, c: [u8; 4], p: &mut [u8]) {
        let [r, g, b, a] = c.map(u16::from);
        match self {
            Self::Rgba8 => p[..4].copy_from_slice(&[c[3], c[2], c[1], c[0]]),
            Self::Rgb8 => p[..3].copy_from_slice(&[c[2], c[1], c[0]]),
            Self::Rgb565 => {
                let v = ((r >> 3) << 11) | ((g >> 2) << 5) | (b >> 3);
                p[..2].copy_from_slice(&v.to_le_bytes());
            }
            Self::Rgb5a1 => {
                let v = ((r >> 3) << 11) | ((g >> 3) << 6) | ((b >> 3) << 1) | u16::from(a >= 128);
                p[..2].copy_from_slice(&v.to_le_bytes());
            }
            Self::Rgba4 => {
                let v = ((r >> 4) << 12) | ((g >> 4) << 8) | ((b >> 4) << 4) | (a >> 4);
                p[..2].copy_from_slice(&v.to_le_bytes());
            }
        }
    }
}

/// Index of pixel `(x, y)` (each 0..8) inside an 8x8 tile: the bits of x and y interleaved, x in
/// the even positions.
pub fn morton8(x: usize, y: usize) -> usize {
    (x & 1) | ((y & 1) << 1) | ((x & 2) << 1) | ((y & 2) << 2) | ((x & 4) << 2) | ((y & 4) << 3)
}

/// Byte offset of pixel `(x, y)` in a tiled image `width` pixels wide (a multiple of 8) with
/// `bpp` bytes per pixel: 8x8 tiles in row-major order, pixels inside a tile in Morton order.
pub fn tiled_offset(x: usize, y: usize, width: usize, bpp: usize) -> usize {
    let tile = (y / 8) * (width / 8) + x / 8;
    (tile * 64 + morton8(x % 8, y % 8)) * bpp
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn morton_order_of_the_first_pixels() {
        let order: Vec<usize> = [(0, 0), (1, 0), (0, 1), (1, 1), (2, 0), (0, 2), (7, 7)]
            .iter()
            .map(|&(x, y)| morton8(x, y))
            .collect();
        assert_eq!(order, [0, 1, 2, 3, 4, 8, 63]);
    }

    #[test]
    fn morton_is_a_permutation_of_a_tile() {
        let mut seen = [false; 64];
        for y in 0..8 {
            for x in 0..8 {
                seen[morton8(x, y)] = true;
            }
        }
        assert!(seen.iter().all(|&s| s));
    }

    #[test]
    fn tiled_offsets_walk_tiles_row_major() {
        assert_eq!(tiled_offset(0, 0, 16, 4), 0);
        assert_eq!(tiled_offset(8, 0, 16, 4), 64 * 4);
        assert_eq!(tiled_offset(0, 8, 16, 4), 2 * 64 * 4);
        assert_eq!(tiled_offset(1, 0, 16, 4), 4);
    }

    #[test]
    fn rgba8_is_stored_as_abgr_bytes() {
        let mut p = [0u8; 4];
        PixelFormat::Rgba8.write([1, 2, 3, 4], &mut p);
        assert_eq!(p, [4, 3, 2, 1]);
        assert_eq!(PixelFormat::Rgba8.read(&p), [1, 2, 3, 4]);
    }

    #[test]
    fn sixteen_bit_formats_round_trip_their_precision() {
        for fmt in [PixelFormat::Rgb565, PixelFormat::Rgb5a1, PixelFormat::Rgba4] {
            let mut p = [0u8; 2];
            fmt.write([255, 0, 255, 255], &mut p);
            assert_eq!(fmt.read(&p), [255, 0, 255, 255], "{fmt:?}");
            fmt.write([0, 0, 0, 0], &mut p);
            let [r, g, b, _] = fmt.read(&p);
            assert_eq!((r, g, b), (0, 0, 0));
        }
    }

    #[test]
    fn rgb565_known_value() {
        // Pure red is 0xF800, stored little-endian as 00 F8.
        let mut p = [0u8; 2];
        PixelFormat::Rgb565.write([255, 0, 0, 255], &mut p);
        assert_eq!(p, [0x00, 0xF8]);
    }
}
