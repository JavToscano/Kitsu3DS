//! Draws through the renderer, checked by reading the surfaces back.
#![cfg(any(target_os = "macos", target_os = "android"))]
// Both desktop profiles: the pipeline's own depth clamp, and only what OpenGL ES 3.0 has.

use kitsune_gl::Renderer;
use kitsune_gpu::pica::hw::{Backend, Draw, Program, StencilState, TextureSource, VERTEX_FLOATS};
use kitsune_gpu::texture::{Sampler, Wrap};
use std::sync::Arc;

const W: usize = 16;
const H: usize = 8;
const COLOR: u32 = 0x1800_0000;
const DEPTH: u32 = 0x1810_0000;

/// What a fragment program does about depth where the pipeline does not clamp it, as the
/// generated programs do.
const DEPTH_IN: &str = "#ifdef KITSUNE_FRAGMENT_DEPTH\nin float v_depth;\n#endif\n";
const DEPTH_OUT: &str = "\n#ifdef KITSUNE_FRAGMENT_DEPTH\n\
                         gl_FragDepth = clamp(v_depth * gl_FragCoord.w, 0.0, 1.0);\n#endif\n";

/// A fragment program that writes the first uniform.
fn flat(id: u64) -> Arc<Program> {
    Arc::new(Program {
        id,
        fragment: format!(
            "uniform vec4 u[1];\n{DEPTH_IN}out vec4 frag;\nvoid main() {{ {DEPTH_OUT}frag = u[0]; }}\n"
        ),
    })
}

/// A fragment program that writes texture unit 0 as the generated programs sample it.
fn textured(id: u64) -> Arc<Program> {
    Arc::new(Program {
        id,
        fragment: format!(
            "uniform sampler2D tex0;\nin vec3 v_tc0;\n{DEPTH_IN}out vec4 frag;\n\
                   void main() {{ {DEPTH_OUT}frag = texture(tex0, vec2(v_tc0.x, 1.0 - v_tc0.y)); }}\n"
        ),
    })
}

/// Two triangles covering `x0..x1` of the target (in -1..=1) at depth `depth` (0..=1), with
/// texture coordinates that map the target onto a texture of the same layout.
fn quad(x0: f32, x1: f32, depth: f32) -> Vec<f32> {
    let vertex = |x: f32, y: f32| {
        let mut v = [0.0f32; VERTEX_FLOATS];
        v[..4].copy_from_slice(&[x, y, 2.0 * depth - 1.0, 1.0]);
        // Texture coordinate 0: u follows x, and v = 1 at window row 0.
        v[8] = (x + 1.0) / 2.0;
        v[9] = 1.0 - (y + 1.0) / 2.0;
        v
    };
    [
        vertex(x0, -1.0),
        vertex(x1, -1.0),
        vertex(x1, 1.0),
        vertex(x0, -1.0),
        vertex(x1, 1.0),
        vertex(x0, 1.0),
    ]
    .concat()
}

fn draw<'a>(program: &'a Arc<Program>, uniforms: &'a [[f32; 4]], vertices: &'a [f32]) -> Draw<'a> {
    Draw {
        program,
        uniforms,
        fog_table: None,
        lighting_tables: None,
        vertices,
        textures: [None; 3],
        scissor: [0, 0, W as i32, H as i32],
        depth_test: None,
        depth_write: false,
        stencil: None,
        color_mask: [true; 4],
        blend: None,
    }
}

fn nearest() -> Sampler {
    Sampler {
        wrap_s: Wrap::ClampToEdge,
        wrap_t: Wrap::ClampToEdge,
        linear: false,
        border: [0; 4],
    }
}

#[test]
fn a_flat_quad_covers_its_half_at_every_scale() {
    for portable in [false, true] {
        for scale in 1..=3 {
            let mut r = Renderer::headless_with(scale, portable).expect("an OpenGL context");
            r.bind_color(COLOR, W, H, Some(&vec![[0; 4]; W * H]));
            r.bind_depth(None, None);
            let (program, vertices) = (flat(0), quad(-1.0, 0.0, 0.5));
            r.draw(&draw(&program, &[[1.0, 0.5, 0.0, 1.0]], &vertices));
            let pixels = r.read_color();
            for (i, px) in pixels.iter().enumerate() {
                let expected = if i % W < W / 2 {
                    [255, 128, 0, 255]
                } else {
                    [0; 4]
                };
                assert_eq!(*px, expected, "pixel {i} at scale {scale}");
            }
        }
    }
}

#[test]
fn the_depth_test_and_the_scissor_reject_fragments() {
    for portable in [false, true] {
        let mut r = Renderer::headless_with(2, portable).expect("an OpenGL context");
        r.bind_color(COLOR, W, H, Some(&vec![[0; 4]; W * H]));
        r.bind_depth(Some((DEPTH, W, H)), Some(&vec![0x00FF_FFFF; W * H]));
        let program = flat(0);
        // Near, in red, writing depth; then farther, in green, which the "less" test rejects.
        let near = quad(-1.0, 1.0, 0.25);
        let mut d = draw(&program, &[[1.0, 0.0, 0.0, 1.0]], &near);
        (d.depth_test, d.depth_write) = (Some(4), true);
        r.draw(&d);
        let far = quad(-1.0, 1.0, 0.75);
        let mut d = draw(&program, &[[0.0, 1.0, 0.0, 1.0]], &far);
        (d.depth_test, d.depth_write) = (Some(4), true);
        r.draw(&d);
        // Nearer still, in blue, but scissored to the first two memory rows.
        let nearer = quad(-1.0, 1.0, 0.125);
        let mut d = draw(&program, &[[0.0, 0.0, 1.0, 1.0]], &nearer);
        (d.depth_test, d.depth_write) = (Some(4), true);
        d.scissor = [0, 0, W as i32, 2];
        r.draw(&d);
        let pixels = r.read_color();
        assert_eq!(pixels[0], [0, 0, 255, 255]);
        assert_eq!(pixels[2 * W - 1], [0, 0, 255, 255]);
        assert_eq!(pixels[2 * W], [255, 0, 0, 255]);
        assert_eq!(pixels[W * H - 1], [255, 0, 0, 255]);
        let depth = r.read_depth();
        let (blue, red) = (depth[0] & 0xFF_FFFF, depth[W * H - 1] & 0xFF_FFFF);
        assert!(blue.abs_diff(0x1F_FFFF) <= 1, "{blue:#x}");
        assert!(red.abs_diff(0x3F_FFFF) <= 1, "{red:#x}");
    }
}

#[test]
fn depth_outside_the_range_is_clamped_and_the_triangle_is_still_drawn() {
    for portable in [false, true] {
        let mut r = Renderer::headless_with(2, portable).expect("an OpenGL context");
        r.bind_color(COLOR, W, H, Some(&vec![[0; 4]; W * H]));
        r.bind_depth(Some((DEPTH, W, H)), Some(&vec![0x0080_0000; W * H]));
        let program = flat(0);
        // Beyond the far end on the left half, before the near end on the right half.
        let beyond = quad(-1.0, 0.0, 1.5);
        let mut d = draw(&program, &[[1.0, 0.0, 0.0, 1.0]], &beyond);
        (d.depth_test, d.depth_write) = (Some(1), true);
        r.draw(&d);
        let before = quad(0.0, 1.0, -0.5);
        let mut d = draw(&program, &[[0.0, 1.0, 0.0, 1.0]], &before);
        (d.depth_test, d.depth_write) = (Some(1), true);
        r.draw(&d);
        let (pixels, depth) = (r.read_color(), r.read_depth());
        assert_eq!(pixels[0], [255, 0, 0, 255], "portable {portable}");
        assert_eq!(pixels[W - 1], [0, 255, 0, 255], "portable {portable}");
        assert_eq!(depth[0] & 0xFF_FFFF, 0xFF_FFFF, "portable {portable}");
        assert_eq!(depth[W - 1] & 0xFF_FFFF, 0, "portable {portable}");
    }
}

#[test]
fn stencil_writes_are_read_back_and_seen_as_a_texture() {
    for portable in [false, true] {
        for scale in [1, 3] {
            let mut r = Renderer::headless_with(scale, portable).expect("an OpenGL context");
            r.bind_color(COLOR, W, H, Some(&vec![[0; 4]; W * H]));
            r.bind_depth(Some((DEPTH, W, H)), Some(&vec![0x0012_3456; W * H]));
            // Replace the stencil with 0xB4 on the left half, without touching colour or depth.
            let (program, left) = (flat(0), quad(-1.0, 0.0, 0.5));
            let mut d = draw(&program, &[[1.0; 4]], &left);
            d.color_mask = [false; 4];
            d.stencil = Some(StencilState {
                func: 1,
                reference: 0xB4,
                mask: 0xFF,
                write_mask: 0xFF,
                ops: [0, 0, 2],
            });
            r.draw(&d);
            let depth = r.read_depth();
            assert_eq!(depth[0], 0xB412_3456, "scale {scale}");
            assert_eq!(depth[W - 1], 0x0012_3456, "scale {scale}");
            // The same surface as the console sees that memory through an RGBA texture: stencil
            // in red, then the depth bytes.
            let (program, all) = (textured(1), quad(-1.0, 1.0, 0.5));
            let mut d = draw(&program, &[], &all);
            d.textures[0] = Some((TextureSource::Depth(DEPTH), nearest()));
            r.draw(&d);
            let pixels = r.read_color();
            assert_eq!(pixels[0], [0xB4, 0x12, 0x34, 0x56], "scale {scale}");
            assert_eq!(pixels[W * H - 1], [0, 0x12, 0x34, 0x56], "scale {scale}");
        }
    }
}

#[test]
fn a_colour_surface_is_sampled_in_place_with_its_rows_in_memory_order() {
    for portable in [false, true] {
        let mut r = Renderer::headless_with(2, portable).expect("an OpenGL context");
        let source: Vec<[u8; 4]> = (0..W * H)
            .map(|i| [(i % W) as u8 * 16, (i / W) as u8 * 32, 7, 255])
            .collect();
        r.bind_color(0x1820_0000, W, H, Some(&source));
        r.bind_color(COLOR, W, H, Some(&vec![[0; 4]; W * H]));
        r.bind_depth(None, None);
        let (program, all) = (textured(0), quad(-1.0, 1.0, 0.5));
        let mut d = draw(&program, &[], &all);
        d.textures[0] = Some((TextureSource::Color(0x1820_0000), nearest()));
        r.draw(&d);
        assert_eq!(r.read_color(), source);
    }
}
