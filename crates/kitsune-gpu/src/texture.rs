//! Texture formats and sampling.
//!
//! Format ids, parameter bits and the Morton-order storage follow 3dbrew's "GPU/Internal
//! Registers" page ("Texturing registers"); the ETC1 block layout is the one defined by the
//! public ETC1 specification.

use crate::format::tiled_offset;

/// Texture data formats (`GPUREG_TEXUNITi_TYPE`, bits 0..=3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextureFormat {
    /// 32-bit, bytes A, B, G, R.
    Rgba8,
    /// 24-bit, bytes B, G, R.
    Rgb8,
    /// 16-bit R5 G5 B5 A1.
    Rgba5551,
    /// 16-bit R5 G6 B5.
    Rgb565,
    /// 16-bit R4 G4 B4 A4.
    Rgba4,
    /// 16-bit: alpha byte then intensity byte.
    Ia8,
    /// 16-bit: two 8-bit channels (R and G of a normal map).
    Hilo8,
    /// 8-bit intensity.
    I8,
    /// 8-bit alpha.
    A8,
    /// 8-bit: 4-bit alpha (high) and 4-bit intensity (low).
    Ia44,
    /// 4-bit intensity.
    I4,
    /// 4-bit alpha.
    A4,
    /// ETC1 RGB, 4 bits per pixel.
    Etc1,
    /// ETC1 with a 4-bit alpha plane, 8 bits per pixel.
    Etc1A4,
}

impl TextureFormat {
    /// Decodes a format id.
    pub fn from_id(id: u32) -> Option<Self> {
        use TextureFormat::*;
        Some(match id {
            0 => Rgba8,
            1 => Rgb8,
            2 => Rgba5551,
            3 => Rgb565,
            4 => Rgba4,
            5 => Ia8,
            6 => Hilo8,
            7 => I8,
            8 => A8,
            9 => Ia44,
            10 => I4,
            11 => A4,
            12 => Etc1,
            13 => Etc1A4,
            _ => return None,
        })
    }

    /// Bits per texel.
    pub fn bits(self) -> usize {
        use TextureFormat::*;
        match self {
            Rgba8 => 32,
            Rgb8 => 24,
            Rgba5551 | Rgb565 | Rgba4 | Ia8 | Hilo8 => 16,
            I8 | A8 | Ia44 | Etc1A4 => 8,
            I4 | A4 | Etc1 => 4,
        }
    }

    /// Bytes occupied by a `width` x `height` image (dimensions rounded up to the 8x8 tile).
    pub fn byte_size(self, width: usize, height: usize) -> usize {
        let (w, h) = (width.div_ceil(8) * 8, height.div_ceil(8) * 8);
        w * h * self.bits() / 8
    }
}

/// A texture's pixels, held in memory order, ready for sampling.
#[derive(Debug, Clone)]
pub struct Texture {
    /// Format.
    pub format: TextureFormat,
    /// Width in texels.
    pub width: usize,
    /// Height in texels.
    pub height: usize,
    /// Raw bytes, `format.byte_size(width, height)` long.
    pub data: Vec<u8>,
    /// Every texel decoded to RGBA in 0.0..=1.0, row-major (filled by [`Texture::new`]): what
    /// sampling works with, converted once instead of on every sample.
    decoded: Vec<[f32; 4]>,
    /// [`Texture::data_hash`], once asked for.
    hash: std::sync::OnceLock<u64>,
}

/// ETC1 intensity modifier tables.
const ETC_MODIFIERS: [[i32; 2]; 8] = [
    [2, 8],
    [5, 17],
    [9, 29],
    [13, 42],
    [18, 60],
    [24, 80],
    [33, 106],
    [47, 183],
];

fn clamp8(v: i32) -> u8 {
    v.clamp(0, 255) as u8
}

/// Decodes one ETC1 block (the 8-byte color block stored as a little-endian u64 whose bytes are
/// in the usual big-endian-first order after reversal) into 16 RGB texels, row-major.
fn etc1_block(bytes: &[u8]) -> [[u8; 3]; 16] {
    // The GPU stores each 64-bit block as a little-endian value; the ETC1 bit layout is defined
    // on the big-endian reading of the same eight bytes.
    let v = u64::from_le_bytes(bytes[..8].try_into().unwrap_or([0; 8]));
    let hi = (v >> 32) as u32;
    let lo = v as u32;
    let diff = (hi >> 1) & 1 != 0;
    let flip = hi & 1 != 0;
    let (r1, g1, b1, r2, g2, b2);
    if diff {
        let ext = |x: u32| ((x << 3) | (x >> 2)) as i32;
        let sx = |x: u32| ((x as i32) << 27) >> 27; // 3-bit signed
        let (br, bg, bb) = ((hi >> 27) & 0x1F, (hi >> 19) & 0x1F, (hi >> 11) & 0x1F);
        let (dr, dg, db) = (
            ((hi >> 24) & 7) as i32,
            ((hi >> 16) & 7) as i32,
            ((hi >> 8) & 7) as i32,
        );
        let dsx = |d: i32| (d << 29) >> 29;
        let _ = sx;
        r1 = ext(br);
        g1 = ext(bg);
        b1 = ext(bb);
        r2 = ext((br as i32 + dsx(dr)).clamp(0, 31) as u32);
        g2 = ext((bg as i32 + dsx(dg)).clamp(0, 31) as u32);
        b2 = ext((bb as i32 + dsx(db)).clamp(0, 31) as u32);
    } else {
        let ext = |x: u32| ((x << 4) | x) as i32;
        r1 = ext((hi >> 28) & 0xF);
        r2 = ext((hi >> 24) & 0xF);
        g1 = ext((hi >> 20) & 0xF);
        g2 = ext((hi >> 16) & 0xF);
        b1 = ext((hi >> 12) & 0xF);
        b2 = ext((hi >> 8) & 0xF);
    }
    let t1 = ((hi >> 5) & 7) as usize;
    let t2 = ((hi >> 2) & 7) as usize;
    let mut out = [[0u8; 3]; 16];
    for y in 0..4usize {
        for x in 0..4usize {
            let i = x * 4 + y; // pixel index: column-major in the bit planes
            let second = if flip { y >= 2 } else { x >= 2 };
            let (r, g, b, table) = if second {
                (r2, g2, b2, t2)
            } else {
                (r1, g1, b1, t1)
            };
            let msb = (lo >> (i + 16)) & 1;
            let lsb = (lo >> i) & 1;
            let m = ETC_MODIFIERS[table][lsb as usize];
            let delta = if msb == 1 { -m } else { m };
            out[y * 4 + x] = [clamp8(r + delta), clamp8(g + delta), clamp8(b + delta)];
        }
    }
    out
}

impl Texture {
    /// Builds a texture and decodes all of its texels once.
    pub fn new(format: TextureFormat, width: usize, height: usize, data: Vec<u8>) -> Self {
        let mut t = Self {
            format,
            width,
            height,
            data,
            decoded: Vec::new(),
            hash: std::sync::OnceLock::new(),
        };
        let mut decoded = Vec::with_capacity(width * height);
        for y in 0..height {
            for x in 0..width {
                decoded.push(t.texel(x, y).map(|c| f32::from(c) * (1.0 / 255.0)));
            }
        }
        t.decoded = decoded;
        t
    }

    /// The hash of the raw bytes as the texture was made with them
    /// ([`crate::pica::hw::hash_bytes`]), worked out the first time it is asked for.
    pub fn data_hash(&self) -> u64 {
        *self
            .hash
            .get_or_init(|| crate::pica::hw::hash_bytes(&self.data))
    }

    /// Every texel as RGBA bytes, row-major with the top row first (for uploading the texture
    /// to a hardware backend).
    pub fn rgba8(&self) -> Vec<u8> {
        self.decoded
            .iter()
            .flat_map(|px| px.map(|c| (c * 255.0 + 0.5) as u8))
            .collect()
    }

    /// Decodes texel `(x, y)` (both inside the image) to `[r, g, b, a]`, 0..=255.
    pub fn texel(&self, x: usize, y: usize) -> [u8; 4] {
        use TextureFormat::*;
        let w = self.width.div_ceil(8) * 8;
        let d = &self.data;
        let at = |bpp_bits: usize| -> usize { tiled_offset(x, y, w, 1) * bpp_bits / 8 };
        let get = |o: usize| d.get(o).copied().unwrap_or(0);
        let expand = |v: u32, bits: u32| -> u8 {
            let max = (1u32 << bits) - 1;
            ((v * 255 + max / 2) / max) as u8
        };
        match self.format {
            Rgba8 => {
                let o = at(32);
                [get(o + 3), get(o + 2), get(o + 1), get(o)]
            }
            Rgb8 => {
                let o = at(24);
                [get(o + 2), get(o + 1), get(o), 255]
            }
            Rgba5551 | Rgb565 | Rgba4 => {
                let o = at(16);
                let v = u32::from(get(o)) | (u32::from(get(o + 1)) << 8);
                match self.format {
                    Rgba5551 => [
                        expand(v >> 11, 5),
                        expand((v >> 6) & 31, 5),
                        expand((v >> 1) & 31, 5),
                        if v & 1 != 0 { 255 } else { 0 },
                    ],
                    Rgb565 => [
                        expand(v >> 11, 5),
                        expand((v >> 5) & 63, 6),
                        expand(v & 31, 5),
                        255,
                    ],
                    _ => [
                        expand(v >> 12, 4),
                        expand((v >> 8) & 15, 4),
                        expand((v >> 4) & 15, 4),
                        expand(v & 15, 4),
                    ],
                }
            }
            Ia8 => {
                let o = at(16);
                let (a, i) = (get(o), get(o + 1));
                [i, i, i, a]
            }
            Hilo8 => {
                let o = at(16);
                [get(o + 1), get(o), 0, 255]
            }
            I8 => {
                let i = get(at(8));
                [i, i, i, 255]
            }
            A8 => [0, 0, 0, get(at(8))],
            Ia44 => {
                let v = u32::from(get(at(8)));
                let (a, i) = (expand(v >> 4, 4), expand(v & 15, 4));
                [i, i, i, a]
            }
            I4 | A4 => {
                let n = tiled_offset(x, y, w, 1);
                let byte = get(n / 2);
                let nib = if n.is_multiple_of(2) {
                    byte & 15
                } else {
                    byte >> 4
                };
                let v = expand(u32::from(nib), 4);
                if self.format == I4 {
                    [v, v, v, 255]
                } else {
                    [0, 0, 0, v]
                }
            }
            Etc1 | Etc1A4 => {
                // Blocks of 4x4 texels, themselves arranged in 8x8 tiles of 2x2 blocks.
                let (bx, by) = (x / 4, y / 4);
                let blocks_per_row = w / 4;
                let tile = (by / 2) * (blocks_per_row / 2) + bx / 2;
                let in_tile = (bx % 2) + (by % 2) * 2;
                let block = tile * 4 + in_tile;
                let size = if self.format == Etc1 { 8 } else { 16 };
                let o = block * size;
                let rgb = {
                    let c = o + size - 8;
                    let mut bytes = [0u8; 8];
                    for (i, b) in bytes.iter_mut().enumerate() {
                        *b = get(c + i);
                    }
                    etc1_block(&bytes)[(y % 4) * 4 + x % 4]
                };
                let alpha = if self.format == Etc1A4 {
                    let n = (x % 4) * 4 + (y % 4);
                    let byte = get(o + n / 2);
                    let nib = if n.is_multiple_of(2) {
                        byte & 15
                    } else {
                        byte >> 4
                    };
                    expand(u32::from(nib), 4)
                } else {
                    255
                };
                [rgb[0], rgb[1], rgb[2], alpha]
            }
        }
    }
}

/// Texture coordinate wrap modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wrap {
    /// Clamp to the edge texel.
    ClampToEdge,
    /// Use the border colour outside the texture.
    ClampToBorder,
    /// Repeat.
    Repeat,
    /// Mirrored repeat.
    MirroredRepeat,
}

impl Wrap {
    /// Decodes the register value (values above 3 behave as clamp to edge).
    pub fn from_id(id: u32) -> Self {
        match id {
            1 => Self::ClampToBorder,
            2 => Self::Repeat,
            3 => Self::MirroredRepeat,
            _ => Self::ClampToEdge,
        }
    }

    /// Maps integer texel coordinate `i` onto `0..n`, or `None` for the border.
    #[inline(always)]
    fn apply(self, i: i64, n: i64) -> Option<usize> {
        if (0..n).contains(&i) {
            return Some(i as usize);
        }
        Some(match self {
            Self::ClampToEdge => i.clamp(0, n - 1) as usize,
            Self::ClampToBorder => {
                if (0..n).contains(&i) {
                    i as usize
                } else {
                    return None;
                }
            }
            Self::Repeat if n & (n - 1) == 0 => (i & (n - 1)) as usize,
            Self::Repeat => i.rem_euclid(n) as usize,
            Self::MirroredRepeat => {
                let m = i.rem_euclid(2 * n);
                (if m < n { m } else { 2 * n - 1 - m }) as usize
            }
        })
    }
}

/// Sampling state of one texture unit.
#[derive(Debug, Clone, Copy)]
pub struct Sampler {
    /// Wrap mode along S.
    pub wrap_s: Wrap,
    /// Wrap mode along T.
    pub wrap_t: Wrap,
    /// Bilinear filtering.
    pub linear: bool,
    /// Border colour `[r, g, b, a]`.
    pub border: [u8; 4],
}

impl Texture {
    /// Samples at normalised coordinates `(u, v)`, returning `[r, g, b, a]` in 0.0..=1.0.
    pub fn sample(&self, s: &Sampler, u: f32, v: f32) -> [f32; 4] {
        let (w, h) = (self.width as i64, self.height as i64);
        if w == 0 || h == 0 {
            return [0.0; 4];
        }
        let fetch = |xi: i64, yi: i64| -> [f32; 4] {
            let (x, y) = (s.wrap_s.apply(xi, w), s.wrap_t.apply(yi, h));
            match (x, y) {
                (Some(x), Some(y)) => self.decoded[y * self.width + x],
                _ => s.border.map(|c| f32::from(c) * (1.0 / 255.0)),
            }
        };
        // Texture memory starts at the bottom row (t = 0), while rows are stored top-first.
        let (fx, fy) = (u * w as f32, (1.0 - v) * h as f32);
        if !s.linear {
            let (xi, yi) = (fx.floor() as i64, fy.floor() as i64);
            if (0..w).contains(&xi) && (0..h).contains(&yi) {
                return self.decoded[yi as usize * self.width + xi as usize];
            }
            return fetch(xi, yi);
        }
        let (fx, fy) = (fx - 0.5, fy - 0.5);
        let (x0, y0) = (fx.floor(), fy.floor());
        // The filter weights have 8 fractional bits.
        let (tx, ty) = (
            ((fx - x0) * 256.0).round() / 256.0,
            ((fy - y0) * 256.0).round() / 256.0,
        );
        let (x0, y0) = (x0 as i64, y0 as i64);
        if x0 >= 0 && y0 >= 0 && x0 + 1 < w && y0 + 1 < h {
            // Fully inside the texture: no wrapping needed.
            let (w, x0, y0) = (self.width, x0 as usize, y0 as usize);
            let px = |x: usize, y: usize| self.decoded[y * w + x];
            if tx == 0.0 && ty == 0.0 {
                return px(x0, y0);
            }
            let (a, b, c, d) = (
                px(x0, y0),
                px(x0 + 1, y0),
                px(x0, y0 + 1),
                px(x0 + 1, y0 + 1),
            );
            let mut out = [0.0; 4];
            for i in 0..4 {
                let top = a[i] + (b[i] - a[i]) * tx;
                let bottom = c[i] + (d[i] - c[i]) * tx;
                out[i] = top + (bottom - top) * ty;
            }
            return out;
        }
        let (a, b, c, d) = (
            fetch(x0, y0),
            fetch(x0 + 1, y0),
            fetch(x0, y0 + 1),
            fetch(x0 + 1, y0 + 1),
        );
        let mut out = [0.0; 4];
        for i in 0..4 {
            let top = a[i] + (b[i] - a[i]) * tx;
            let bottom = c[i] + (d[i] - c[i]) * tx;
            out[i] = top + (bottom - top) * ty;
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tex(format: TextureFormat, w: usize, h: usize, data: Vec<u8>) -> Texture {
        Texture::new(format, w, h, data)
    }

    #[test]
    fn rgba8_texels_are_tiled_and_stored_abgr() {
        let mut data = vec![0u8; 8 * 8 * 4];
        // Texel (1, 0) is the second in Morton order.
        data[4..8].copy_from_slice(&[0x80, 0x30, 0x20, 0x10]); // A, B, G, R
        let t = tex(TextureFormat::Rgba8, 8, 8, data);
        assert_eq!(t.texel(1, 0), [0x10, 0x20, 0x30, 0x80]);
        assert_eq!(t.texel(0, 0), [0, 0, 0, 0]);
    }

    #[test]
    fn narrow_formats_decode() {
        let mut d = vec![0u8; 8 * 8 * 2];
        d[0..2].copy_from_slice(&0xF800u16.to_le_bytes());
        assert_eq!(
            tex(TextureFormat::Rgb565, 8, 8, d.clone()).texel(0, 0),
            [255, 0, 0, 255]
        );
        d[0..2].copy_from_slice(&[0x40, 0xC0]); // IA8: alpha 0x40, intensity 0xC0
        assert_eq!(
            tex(TextureFormat::Ia8, 8, 8, d).texel(0, 0),
            [0xC0, 0xC0, 0xC0, 0x40]
        );
        let mut d = vec![0u8; 32];
        d[0] = 0xF1; // texels 0 and 1: nibbles 1 and 15
        let t = tex(TextureFormat::A4, 8, 8, d);
        assert_eq!(t.texel(0, 0)[3], 17);
        assert_eq!(t.texel(1, 0)[3], 255);
    }

    #[test]
    fn wrap_modes() {
        assert_eq!(Wrap::Repeat.apply(-1, 4), Some(3));
        assert_eq!(Wrap::Repeat.apply(5, 4), Some(1));
        assert_eq!(Wrap::MirroredRepeat.apply(4, 4), Some(3));
        assert_eq!(Wrap::MirroredRepeat.apply(-1, 4), Some(0));
        assert_eq!(Wrap::ClampToEdge.apply(9, 4), Some(3));
        assert_eq!(Wrap::ClampToBorder.apply(9, 4), None);
    }

    #[test]
    fn nearest_and_bilinear_sampling() {
        let mut d = vec![0u8; 8 * 8];
        d[tiled_offset(0, 0, 8, 1)] = 0;
        d[tiled_offset(1, 0, 8, 1)] = 200;
        let t = tex(TextureFormat::I8, 8, 8, d);
        let mut s = Sampler {
            wrap_s: Wrap::ClampToEdge,
            wrap_t: Wrap::ClampToEdge,
            linear: false,
            border: [0; 4],
        };
        // v near 1.0 addresses memory row 0 (t = 0 is the bottom row, stored last... see sample()).
        let px = |t: &Texture, s: &Sampler, u: f32| t.sample(s, u, 1.0 - 0.5 / 8.0)[0];
        assert!((px(&t, &s, 1.5 / 8.0) - 200.0 / 255.0).abs() < 1e-5);
        s.linear = true;
        let mid = px(&t, &s, 1.0 / 8.0); // halfway between texel 0 and 1 centres
        assert!((mid - 100.0 / 255.0).abs() < 1e-3, "{mid}");
    }

    #[test]
    fn etc1_flat_block_decodes_to_its_base_colour() {
        // Differential mode, base colour 5-bit (16, 16, 16), all deltas 0, modifier index 0, and
        // all selector bits 0 -> every pixel = base + 2.
        let hi: u32 = (16 << 27) | (16 << 19) | (16 << 11) | (1 << 1);
        let v = u64::from(hi) << 32;
        let t = tex(
            TextureFormat::Etc1,
            8,
            8,
            v.to_le_bytes()
                .to_vec()
                .into_iter()
                .chain([0u8; 504])
                .collect(),
        );
        let [r, g, b, a] = t.texel(2, 1);
        let base: i32 = ((16 << 3) | (16 >> 2)) + 2;
        assert_eq!((r, g, b, a), (base as u8, base as u8, base as u8, 255));
    }
}
