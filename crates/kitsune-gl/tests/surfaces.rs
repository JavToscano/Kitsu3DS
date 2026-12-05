//! Surfaces keep what is uploaded to them, at every scale, when read back at the console's size.
#![cfg(any(target_os = "macos", target_os = "android"))]
// Both desktop profiles: the pipeline's own depth clamp, and only what OpenGL ES 3.0 has.

use kitsune_gl::Renderer;
use kitsune_gpu::pica::hw::Backend;

const W: usize = 16;
const H: usize = 8;

#[test]
fn colour_survives_the_round_trip_at_every_scale() {
    for portable in [false, true] {
        for scale in 1..=4 {
            let mut r = Renderer::headless_with(scale, portable).expect("an OpenGL context");
            let pixels: Vec<[u8; 4]> = (0..W * H)
                .map(|i| [i as u8, (i * 3) as u8, 255 - i as u8, (i * 7) as u8])
                .collect();
            r.bind_color(0x1800_0000, W, H, Some(&pixels));
            assert_eq!(r.read_color(), pixels, "scale {scale}");
            let big = r
                .read_color_scaled(0x1800_0000, W, H, 0, H)
                .expect("a surface");
            assert_eq!(big.len(), W * H * scale * scale * 4);
            // Each console pixel is a block of the surface; rows keep their order.
            let at = ((H - 1) * scale * W * scale + (W - 1) * scale) * 4;
            assert_eq!(big[at..at + 4], pixels[W * H - 1], "scale {scale}");
            // Part of the surface: its last two rows.
            let part = r
                .read_color_scaled(0x1800_0000, W, H, H - 2, 2)
                .expect("a surface");
            assert_eq!(part.len(), W * 2 * scale * scale * 4);
            assert_eq!(part[..4], pixels[(H - 2) * W], "scale {scale}");
            assert!(r.read_color_scaled(0x1800_0000, W, H, H - 1, 2).is_none());
        }
    }
}

#[test]
fn depth_and_stencil_survive_the_round_trip_at_every_scale() {
    for portable in [false, true] {
        for scale in 1..=4 {
            let mut r = Renderer::headless_with(scale, portable).expect("an OpenGL context");
            r.bind_color(0x1800_0000, W, H, Some(&vec![[0; 4]; W * H]));
            let values: Vec<u32> = (0..W * H)
                .map(|i| ((i as u32 * 37) << 24) | ((i as u32 * 0x1_0203) & 0xFF_FFFF))
                .collect();
            r.bind_depth(Some((0x1810_0000, W, H)), Some(&values));
            assert_eq!(r.read_depth(), values, "scale {scale}");
        }
    }
}

#[test]
fn a_filled_surface_reads_back_as_the_same_uploaded_would() {
    for portable in [false, true] {
        for scale in 1..=4 {
            let mut r = Renderer::headless_with(scale, portable).expect("an OpenGL context");
            for pixel in [[0, 0, 0, 0], [255, 255, 255, 255], [1, 127, 128, 254]] {
                // Over something else, so that the fill is what is read.
                r.bind_color(0x1800_0000, W, H, Some(&vec![[9, 8, 7, 6]; W * H]));
                r.bind_color_filled(0x1800_0000, W, H, pixel);
                assert_eq!(r.read_color(), vec![pixel; W * H], "scale {scale}");
            }
            // Depth at either end of its range with any stencil is set directly; anything
            // else goes the long way and must come back the same too.
            for value in [0, 0x00FF_FFFF, 0xA5FF_FFFF, 0x3C00_0000, 0x1234_5678] {
                r.bind_depth(Some((0x1810_0000, W, H)), Some(&vec![0x0180_0000; W * H]));
                r.bind_depth_filled(0x1810_0000, W, H, value);
                assert_eq!(r.read_depth(), vec![value; W * H], "scale {scale}");
            }
        }
    }
}
