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
}
