//! LCD framebuffers: decoding the rotated, column-major framebuffer memory into RGBA images.

use crate::format::PixelFormat;
use kitsune_errors::Result;
use kitsune_memory::AddressSpace;

/// Height of both screens in pixels (their short side).
pub const SCREEN_HEIGHT: usize = 240;
/// Width of the top screen.
pub const TOP_WIDTH: usize = 400;
/// Width of the bottom screen.
pub const BOTTOM_WIDTH: usize = 320;

/// An RGBA8 image, row-major, top row first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    /// Width in pixels.
    pub width: usize,
    /// Height in pixels.
    pub height: usize,
    /// `width * height * 4` bytes, `[r, g, b, a]` per pixel.
    pub rgba: Vec<u8>,
}

/// Decodes a screen of `width` x 240 pixels from framebuffer memory at `address`.
///
/// The LCD scans its framebuffer from left to right, so memory is column-major: each stored
/// "line" is one screen column of 240 pixels with the screen's bottom pixel first. `stride` is
/// the distance in bytes between two stored lines.
pub fn decode_framebuffer(
    mem: &AddressSpace,
    address: u32,
    width: usize,
    stride: u32,
    format: PixelFormat,
) -> Result<Image> {
    let bpp = format.bytes();
    let stride = (stride as usize).max(SCREEN_HEIGHT * bpp);
    let mut rgba = vec![0u8; width * SCREEN_HEIGHT * 4];
    for x in 0..width {
        let column = mem.read_bytes(
            address.wrapping_add((x * stride) as u32),
            SCREEN_HEIGHT * bpp,
        )?;
        for y in 0..SCREEN_HEIGHT {
            // Within a stored column the screen's bottom pixel comes first (also how homebrew
            // writes framebuffers: offset = (x * 240 + 239 - y) * bytes per pixel).
            let src = (SCREEN_HEIGHT - 1 - y) * bpp;
            let px = format.read(&column[src..src + bpp]);
            let dst = (y * width + x) * 4;
            rgba[dst..dst + 4].copy_from_slice(&px);
        }
    }
    Ok(Image {
        width,
        height: SCREEN_HEIGHT,
        rgba,
    })
}

/// Doubles a `width`x`height` block of 0x00RRGGBB pixels with bilinear filtering, for a frontend
/// that shows the screens enlarged without the blocky look of repeated pixels. Each output pixel
/// is three quarters its own source pixel and one quarter the nearest neighbour on each axis;
/// the edges repeat, so nothing from outside the block bleeds in.
pub fn upscale_2x_smooth(src: &[u32], width: usize, height: usize) -> Vec<u32> {
    let mut out = vec![0u32; width * height * 4];
    if width == 0 || height == 0 || src.len() < width * height {
        return out;
    }
    // Two channels at a time (red and blue in one word, green in the other) keep the weights
    // exact: 9/16, 3/16, 3/16 and 1/16 of the four source pixels.
    let split = |p: u32| (p & 0x00FF_00FF, p & 0x0000_FF00);
    for oy in 0..height * 2 {
        let y = oy / 2;
        let ny = if oy % 2 == 0 {
            y.saturating_sub(1)
        } else {
            (y + 1).min(height - 1)
        };
        for ox in 0..width * 2 {
            let x = ox / 2;
            let nx = if ox % 2 == 0 {
                x.saturating_sub(1)
            } else {
                (x + 1).min(width - 1)
            };
            let (a_rb, a_g) = split(src[y * width + x]);
            let (b_rb, b_g) = split(src[y * width + nx]);
            let (c_rb, c_g) = split(src[ny * width + x]);
            let (d_rb, d_g) = split(src[ny * width + nx]);
            let rb = (9 * a_rb + 3 * b_rb + 3 * c_rb + d_rb + 0x0008_0008) >> 4;
            let g = (9 * a_g + 3 * b_g + 3 * c_g + d_g + 0x0000_0800) >> 4;
            out[oy * width * 2 + ox] = (rb & 0x00FF_00FF) | (g & 0x0000_FF00);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use kitsune_memory::Perm;

    #[test]
    fn framebuffer_memory_is_column_major_bottom_first() {
        let mut m = AddressSpace::new();
        m.map_zeroed(0x1F00_0000, 0x10_0000, Perm::RW).unwrap();
        // RGB8 (stored B, G, R): the first stored pixel of column 0 is the screen's bottom-left.
        m.kernel_write(0x1F00_0000, &[0, 0, 255]).unwrap();
        // First stored pixel of column 1 is the bottom of the second column.
        m.kernel_write(0x1F00_0000 + 240 * 3, &[0, 255, 0]).unwrap();
        let img = decode_framebuffer(&m, 0x1F00_0000, 400, 240 * 3, PixelFormat::Rgb8).unwrap();
        let px = |x: usize, y: usize| {
            let o = (y * img.width + x) * 4;
            [img.rgba[o], img.rgba[o + 1], img.rgba[o + 2]]
        };
        assert_eq!(px(0, 239), [255, 0, 0]);
        assert_eq!(px(1, 239), [0, 255, 0]);
        assert_eq!(px(0, 0), [0, 0, 0]);
        assert_eq!((img.width, img.height), (400, 240));
    }

    #[test]
    fn smooth_upscaling_blends_neighbours_and_keeps_flat_areas() {
        // A flat block stays exactly the same colour.
        let flat = upscale_2x_smooth(&[0x0012_3456; 4], 2, 2);
        assert_eq!(flat, vec![0x0012_3456; 16]);
        // Black next to white: the two pixels at the border become a quarter and three quarters.
        let row = upscale_2x_smooth(&[0x0000_0000, 0x00FF_FFFF], 2, 1);
        assert_eq!(
            &row[..4],
            &[0x0000_0000, 0x0040_4040, 0x00BF_BFBF, 0x00FF_FFFF]
        );
    }
}
