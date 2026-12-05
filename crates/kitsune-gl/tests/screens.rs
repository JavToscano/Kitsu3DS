//! A screen kept upright by the graphics card is the image the display transfer's own arithmetic
//! makes of the surface: turned a quarter, flipped on request, blocks averaged rounding down.
#![cfg(any(target_os = "macos", target_os = "android"))]

use kitsune_gl::Renderer;
use kitsune_gpu::pica::hw::{Backend, ScreenSource};

const W: usize = 16;
const H: usize = 12;

/// The upright image worked out from the surface's pixels, as RGBA bytes.
fn expected(surface: &[u8], scale: usize, s: &ScreenSource) -> (usize, usize, Vec<u8>) {
    let (sx, sy) = s.shrink;
    let (w, h) = (s.rows * scale, s.width * scale);
    let stride = s.target_width * scale;
    let mut out = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let across = h - 1 - y;
            let along = if s.flip { w - 1 - x } else { x };
            let mut sum = [0u32; 3];
            for dy in 0..sy {
                for dx in 0..sx {
                    let at = ((along * sy + dy) * stride + across * sx + dx) * 4;
                    for (total, value) in sum.iter_mut().zip(&surface[at..at + 3]) {
                        *total += u32::from(*value);
                    }
                }
            }
            let px = &mut out[(y * w + x) * 4..][..4];
            for (byte, total) in px.iter_mut().zip(sum) {
                *byte = (total / (sx * sy) as u32) as u8;
            }
            px[3] = 255;
        }
    }
    (w, h, out)
}

#[test]
fn a_kept_screen_is_the_transfer_of_the_surface() {
    for portable in [false, true] {
        for scale in 1..=3 {
            let mut r = Renderer::headless_with(scale, portable).expect("an OpenGL context");
            let pixels: Vec<[u8; 4]> = (0..W * H)
                .map(|i| [(i * 5) as u8, (i * 3 + 1) as u8, 255 - i as u8, 9])
                .collect();
            r.bind_color(0x1800_0000, W, H, Some(&pixels));
            for (first_row, shrink, flip) in [
                (0, (1, 1), false),
                (0, (1, 1), true),
                (4, (1, 1), true),
                (0, (2, 1), false),
                (2, (2, 2), true),
            ] {
                let source = ScreenSource {
                    addr: 0x1800_0000,
                    target_width: W,
                    target_height: H,
                    first_row,
                    width: W / shrink.0,
                    rows: (H - first_row) / shrink.1,
                    shrink,
                    flip,
                };
                assert!(r.keep_screen(7, &source), "kept");
                let image = r.read_screen(7).expect("a kept screen");
                let rows = source.rows * shrink.1;
                let surface = r
                    .read_color_scaled(0x1800_0000, W, H, first_row, rows)
                    .expect("a surface");
                let (w, h, rgba) = expected(&surface, scale, &source);
                assert_eq!((image.width, image.height), (w, h));
                assert_eq!(
                    image.rgba, rgba,
                    "scale {scale}, from row {first_row}, shrink {shrink:?}, flip {flip}"
                );
            }
            // More rows than the surface has, or a surface that is not there.
            let beyond = ScreenSource {
                addr: 0x1800_0000,
                target_width: W,
                target_height: H,
                first_row: 4,
                width: W,
                rows: H,
                shrink: (1, 1),
                flip: false,
            };
            assert!(!r.keep_screen(8, &beyond));
            assert!(!r.keep_screen(8, &ScreenSource { addr: 1, ..beyond }));
            assert!(r.read_screen(8).is_none());
            // No window to show it on here.
            assert!(!r.show_screen(false, 7));
        }
    }
}
