//! Draws through the renderer, checked by reading the surfaces back.
#![cfg(any(target_os = "macos", target_os = "android"))]
// Both desktop profiles: the pipeline's own depth clamp, and only what OpenGL ES 3.0 has.

use kitsune_gl::Renderer;
use kitsune_gpu::pica::hw::{
    Backend, Draw, HostInput, HostInputs, HostNumber, HostVertices, Program, StencilState,
    TextureSource, VERTEX_FLOATS, VertexProgram,
};
use kitsune_gpu::shader::Shader;
use kitsune_gpu::texture::{Sampler, Wrap};
use std::sync::Arc;

const W: usize = 16;
const H: usize = 8;
const COLOR: u32 = 0x1800_0000;
const DEPTH: u32 = 0x1810_0000;

/// What a fragment program reads, all of it and in these words whether it uses it or not, as
/// the generated programs do: linked apart from the vertex program, that is how the two fit.
/// Depth is there where the pipeline does not clamp it.
const INPUTS: &str = "in vec4 v_color;\nin vec3 v_tc0;\nin vec4 v_tc12;\nin vec4 v_quat;\n\
                      in vec3 v_view;\n#ifdef KITSUNE_FRAGMENT_DEPTH\nin float v_depth;\n#endif\n";
const DEPTH_OUT: &str = "\n#ifdef KITSUNE_FRAGMENT_DEPTH\n\
                         gl_FragDepth = clamp(v_depth * gl_FragCoord.w, 0.0, 1.0);\n#endif\n";

/// A fragment program that writes the first uniform.
fn flat(id: u64) -> Arc<Program> {
    Arc::new(Program {
        id,
        fragment: format!(
            "uniform vec4 u[1];\n{INPUTS}out vec4 frag;\nvoid main() {{ {DEPTH_OUT}frag = u[0]; }}\n"
        ),
    })
}

/// A fragment program that writes texture unit 0 as the generated programs sample it.
fn textured(id: u64) -> Arc<Program> {
    Arc::new(Program {
        id,
        fragment: format!(
            "uniform sampler2D tex0;\n{INPUTS}out vec4 frag;\n\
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
        host: None,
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

/// A fragment program that writes the colour the vertices carry.
fn coloured(id: u64) -> Arc<Program> {
    Arc::new(Program {
        id,
        fragment: format!("{INPUTS}out vec4 frag;\nvoid main() {{ {DEPTH_OUT}frag = v_color; }}\n"),
    })
}

/// The vertex program "position from the first input register, colour from the second".
fn passing(id: u64) -> Arc<VertexProgram> {
    let mut shader = Shader::default();
    // mov o0, v0; mov o1, v1; end. Descriptor 0: every component, as they are.
    shader.code[..3].copy_from_slice(&[
        0x13 << 26,
        (0x13 << 26) | (1 << 21) | (1 << 12),
        0x22 << 26,
    ]);
    shader.desc[0] = 0xF | (0x1B << 5);
    let map = [
        0x0302_0100,
        0x0B0A_0908,
        0x1F1F_1F1F,
        0x1F1F_1F1F,
        0x1F1F_1F1F,
        0x1F1F_1F1F,
        0x1F1F_1F1F,
    ];
    Arc::new(VertexProgram::new(&shader, &map, id).expect("a program that is translated"))
}

/// The corners of a rectangle over `x0..x1` of the target as the console's clip coordinates
/// (depth from `z = 0`, nearest, to `z = -w`), each followed by a colour; `z` is given for the
/// left and the right edge.
fn corners(x0: f32, x1: f32, z: [f32; 2], color: [f32; 4]) -> Vec<f32> {
    [
        (x0, -1.0, z[0]),
        (x1, -1.0, z[1]),
        (x1, 1.0, z[1]),
        (x0, 1.0, z[0]),
    ]
    .iter()
    .flat_map(|&(x, y, z)| [x, y, z, 1.0, color[0], color[1], color[2], color[3]])
    .collect()
}

const CONSTANTS: [[f32; 4]; 96] = [[0.0; 4]; 96];
const CORNERS: [u32; 6] = [0, 1, 2, 0, 2, 3];

fn host<'a>(program: &'a Arc<VertexProgram>, inputs: &'a [f32]) -> HostVertices<'a> {
    HostVertices {
        program,
        constants: &CONSTANTS,
        bools: 0,
        // The target as it is; depth 0 at z = 0 and 1 at z = -w.
        place: [1.0, 0.0, 1.0, 0.0],
        depth: [-1.0, 0.0, 0.0],
        inputs: HostInputs::Floats(inputs),
        indices: &CORNERS,
        cull_clockwise: None,
        same_side: false,
    }
}

/// The files under `dir`, in its folders too, whose names end in `ending`.
fn kept_files(dir: &std::path::Path, ending: &str) -> Vec<std::path::PathBuf> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            found.extend(kept_files(&path, ending));
        } else if path.to_string_lossy().ends_with(ending) {
            found.push(path);
        }
    }
    found
}

#[test]
fn programs_are_joined_in_every_pairing_and_whole_programs_draw_the_same() {
    let draw_all = |r: &mut Renderer| {
        r.bind_color(COLOR, W, H, Some(&vec![[0; 4]; W * H]));
        r.bind_depth(None, None);
        let (flat, coloured, vertex) = (flat(41), coloured(42), passing(43));
        // The fixed vertex shader with one fragment program; a translated vertex program
        // with that one and with another, where the renderer shades vertices.
        let first = quad(-1.0, -0.5, 0.5);
        r.draw(&draw(&flat, &[[1.0, 0.0, 0.0, 1.0]], &first));
        if r.shades_vertices() {
            let second = corners(-0.5, 0.0, [0.0; 2], [0.0, 0.0, 1.0, 1.0]);
            let mut d = draw(&flat, &[[0.0, 1.0, 0.0, 1.0]], &[]);
            d.host = Some(host(&vertex, &second));
            r.draw(&d);
            let third = corners(0.0, 0.5, [0.0; 2], [0.0, 0.0, 1.0, 1.0]);
            let mut d = draw(&coloured, &[], &[]);
            d.host = Some(host(&vertex, &third));
            r.draw(&d);
        }
        // The first pair again, with another colour: its uniforms are its own.
        let fourth = quad(0.5, 1.0, 0.5);
        r.draw(&draw(&flat, &[[1.0, 1.0, 0.0, 1.0]], &fourth));
        r.read_color()
    };
    for portable in [false, true] {
        let mut r = Renderer::headless_with(1, portable).expect("an OpenGL context");
        assert!(r.shades_vertices());
        let apart = draw_all(&mut r);
        let quarter = W * H / 4;
        for colour in [
            [255, 0, 0, 255],
            [0, 255, 0, 255],
            [0, 0, 255, 255],
            [255, 255, 0, 255],
        ] {
            let count = apart.iter().filter(|px| **px == colour).count();
            assert_eq!(count, quarter, "{colour:?}, portable {portable}");
        }
        // As where there are no pipelines: one program of all the stages, and the vertices
        // shaded by the processor.
        let mut r = Renderer::headless_with(1, portable).expect("an OpenGL context");
        r.link_whole();
        assert!(!r.shades_vertices());
        let whole = draw_all(&mut r);
        for colour in [[255, 0, 0, 255], [255, 255, 0, 255]] {
            let count = whole.iter().filter(|px| **px == colour).count();
            assert_eq!(count, quarter, "{colour:?}, portable {portable}");
        }
        let same = |px: &&[u8; 4]| **px == [255, 0, 0, 255] || **px == [255, 255, 0, 255];
        assert_eq!(
            apart.iter().filter(same).collect::<Vec<_>>(),
            whole.iter().filter(same).collect::<Vec<_>>()
        );
    }
}

#[test]
fn kept_sources_are_linked_again_for_a_driver_that_has_not_linked_them() {
    let dir = std::env::temp_dir().join(format!("kitsune-gl-sources-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let draw_both = |r: &mut Renderer| {
        r.bind_color(COLOR, W, H, Some(&vec![[0; 4]; W * H]));
        r.bind_depth(None, None);
        let fragment = flat(31);
        let left = quad(-1.0, 0.0, 0.5);
        r.draw(&draw(&fragment, &[[1.0, 0.0, 0.0, 1.0]], &left));
        let (coloured, vertex) = (coloured(32), passing(32));
        let right = corners(0.0, 1.0, [0.0; 2], [0.0, 0.0, 1.0, 1.0]);
        let mut d = draw(&coloured, &[], &[]);
        d.host = Some(host(&vertex, &right));
        r.draw(&d);
        r.read_color()
    };
    let mut r = Renderer::headless_with(1, false).expect("an OpenGL context");
    if !r.keep_programs(&dir) {
        return;
    }
    let first = draw_both(&mut r);
    drop(r);
    assert_eq!(kept_files(&dir, ".bin").len(), 4);
    assert_eq!(kept_files(&dir, ".src").len(), 4);
    // As after a new driver: the sources are there, what it linked is not. A file that is
    // not a source goes.
    for file in kept_files(&dir, ".bin") {
        std::fs::remove_file(file).expect("removing");
    }
    std::fs::write(dir.join("src").join("nonsense.src"), b"KITSUSH2??").expect("writing");
    let mut r = Renderer::headless_with(1, false).expect("an OpenGL context");
    assert!(r.keep_programs(&dir));
    // Nothing is linked without the other threads.
    assert_eq!(r.link_kept_sources(&mut |_, _| panic!("no progress")), 0);
    assert!(r.link_in_background());
    let mut steps = Vec::new();
    assert_eq!(
        r.link_kept_sources(&mut |done, total| {
            steps.push((done, total));
            true
        }),
        4
    );
    assert_eq!(steps, [(0, 4), (1, 4), (2, 4), (3, 4), (4, 4)]);
    assert_eq!(kept_files(&dir, ".bin").len(), 4);
    assert_eq!(kept_files(&dir, ".src").len(), 4);
    // The programs are there for the first draw that needs them, and nothing is left to do.
    assert_eq!(draw_both(&mut r), first);
    assert_eq!(r.link_kept_sources(&mut |_, _| panic!("no progress")), 0);
    drop(r);
    // Programs foretold from a game's files are linked the same way, before any draw: the
    // vertex program with and without the shader after it, and the fragment program. Their
    // sources are not kept: whoever foretold them has them.
    let foretold = dir.join("foretold");
    let mut r = Renderer::headless_with(1, false).expect("an OpenGL context");
    assert!(r.keep_programs(&foretold) && r.link_in_background());
    r.foretell(
        vec![passing(32).source.clone()],
        vec![coloured(32).fragment.clone()],
    );
    assert_eq!(r.link_kept_sources(&mut |_, _| true), 3);
    drop(r);
    assert_eq!(kept_files(&foretold, ".bin").len(), 3);
    assert_eq!(kept_files(&foretold, ".src").len(), 0);
    // They are the programs the draws then ask for: only the other two are new.
    let mut r = Renderer::headless_with(1, false).expect("an OpenGL context");
    assert!(r.keep_programs(&foretold));
    assert_eq!(draw_both(&mut r), first);
    drop(r);
    assert_eq!(kept_files(&foretold, ".bin").len(), 5);
    // Told to stop, it asks for no more than it already had.
    let mut r = Renderer::headless_with(1, false).expect("an OpenGL context");
    assert!(r.keep_programs(&dir.join("stopped")) && r.link_in_background());
    r.foretell(
        Vec::new(),
        (40..60).map(|id| flat(id).fragment.clone()).collect(),
    );
    assert!(r.link_kept_sources(&mut |_, _| false) == 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn programs_linked_in_the_background_arrive_and_draw() {
    let dir = std::env::temp_dir().join(format!("kitsune-gl-late-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut r = Renderer::headless_with(1, false).expect("an OpenGL context");
    let kept = r.keep_programs(&dir);
    assert!(r.link_in_background());
    r.bind_color(COLOR, W, H, Some(&vec![[0; 4]; W * H]));
    r.bind_depth(None, None);
    let fragment = flat(21);
    let left = quad(-1.0, 0.0, 0.5);
    let (coloured, vertex) = (coloured(22), passing(22));
    let right = corners(0.0, 1.0, [0.0; 2], [0.0, 0.0, 1.0, 1.0]);
    // The draws are left out until their programs are there; then both halves are drawn.
    let started = std::time::Instant::now();
    loop {
        r.draw(&draw(&fragment, &[[1.0, 0.0, 0.0, 1.0]], &left));
        let mut d = draw(&coloured, &[], &[]);
        d.host = Some(host(&vertex, &right));
        r.draw(&d);
        let pixels = r.read_color();
        let count = |colour: [u8; 4]| pixels.iter().filter(|px| **px == colour).count();
        if count([255, 0, 0, 255]) == W * H / 2 && count([0, 0, 255, 255]) == W * H / 2 {
            break;
        }
        assert!(
            started.elapsed() < std::time::Duration::from_secs(20),
            "the programs never arrived"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    // What the other threads linked is kept like the rest.
    if kept {
        assert_eq!(kept_files(&dir, ".bin").len(), 4);
        assert_eq!(kept_files(&dir, ".src").len(), 4);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn linked_programs_are_kept_and_taken_back() {
    let dir = std::env::temp_dir().join(format!("kitsune-gl-kept-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let run = |expect_files: Option<usize>| {
        let mut r = Renderer::headless_with(1, false).expect("an OpenGL context");
        if !r.keep_programs(&dir) {
            // This driver gives no programs back: nothing to keep.
            return None;
        }
        let files = || kept_files(&dir, ".bin").len();
        if let Some(expected) = expect_files {
            assert_eq!(files(), expected);
        }
        r.bind_color(COLOR, W, H, Some(&vec![[0; 4]; W * H]));
        r.bind_depth(None, None);
        // Four programs: the fixed vertex shader's and a translated one's, and the fragment
        // program each is joined with.
        let fragment = flat(7);
        let quad = quad(-1.0, 0.0, 0.5);
        r.draw(&draw(&fragment, &[[1.0, 0.0, 0.0, 1.0]], &quad));
        let (coloured, vertex) = (coloured(8), passing(8));
        let right = corners(0.0, 1.0, [0.0; 2], [0.0, 0.0, 1.0, 1.0]);
        let mut d = draw(&coloured, &[], &[]);
        d.host = Some(host(&vertex, &right));
        r.draw(&d);
        Some((r.read_color(), files()))
    };
    let Some((first, kept)) = run(Some(0)) else {
        return;
    };
    assert_eq!(kept, 4);
    // A file the driver cannot take is made again.
    let broken = kept_files(&dir, ".bin").remove(0);
    std::fs::write(&broken, b"KITSUPB1\x01\x00\x00\x00nonsense").expect("writing");
    let (second, kept) = run(Some(4)).expect("the same driver");
    assert_eq!(kept, 4);
    assert_eq!(first, second);
    assert!(std::fs::read(&broken).expect("reading").len() > 20);
    let (third, _) = run(Some(4)).expect("the same driver");
    assert_eq!(first, third);
    assert!(first.contains(&[255, 0, 0, 255]) && first.contains(&[0, 0, 255, 255]));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_renderer_reads_vertices_as_the_game_stored_them() {
    for portable in [false, true] {
        let mut r = Renderer::headless_with(2, portable).expect("an OpenGL context");
        r.bind_color(COLOR, W, H, Some(&vec![[0; 4]; W * H]));
        r.bind_depth(None, None);
        let (fragment, vertex) = (coloured(0), passing(0));
        // Four bytes that are not vertices, then per corner: x and y as 16-bit integers (z
        // and w are left to be 0 and 1), red, green and blue as unsigned bytes (alpha left
        // to be 1), and a signed byte nobody reads. The left half of the target, in red.
        let mut bytes = vec![0xEEu8; 4];
        for (x, y) in [(-1i16, -1i16), (0, -1), (0, 1), (-1, 1)] {
            bytes.extend(x.to_le_bytes());
            bytes.extend(y.to_le_bytes());
            bytes.extend([1, 0, 0, 0x80]);
        }
        let position = HostInput::Stored {
            offset: 4,
            stride: 8,
            kind: HostNumber::I16,
            count: 2,
        };
        let stored = [
            position,
            HostInput::Stored {
                offset: 8,
                stride: 8,
                kind: HostNumber::U8,
                count: 3,
            },
        ];
        let mut d = draw(&fragment, &[], &[]);
        d.host = Some(HostVertices {
            inputs: HostInputs::Bytes(&bytes, &stored),
            ..host(&vertex, &[])
        });
        r.draw(&d);
        // The right half from signed bytes, with one colour for every corner.
        let bytes: Vec<u8> = [(0i8, -1i8), (1, -1), (1, 1), (0, 1)]
            .iter()
            .flat_map(|&(x, y)| [x as u8, y as u8])
            .collect();
        let fixed = [
            HostInput::Stored {
                offset: 0,
                stride: 2,
                kind: HostNumber::I8,
                count: 2,
            },
            HostInput::Fixed([0.0, 0.0, 1.0, 1.0]),
        ];
        let mut d = draw(&fragment, &[], &[]);
        d.host = Some(HostVertices {
            inputs: HostInputs::Bytes(&bytes, &fixed),
            ..host(&vertex, &[])
        });
        r.draw(&d);
        // And floats afterwards are read as floats again: the lower half in green.
        let lower: Vec<f32> = [(-1.0, -1.0), (1.0, -1.0), (1.0, 0.0), (-1.0, 0.0)]
            .iter()
            .flat_map(|&(x, y)| [x, y, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0])
            .collect();
        let mut d = draw(&fragment, &[], &[]);
        d.host = Some(host(&vertex, &lower));
        r.draw(&d);
        let pixels = r.read_color();
        let (mut red, mut blue, mut green) = (0, 0, 0);
        for px in &pixels {
            match px {
                [255, 0, 0, 255] => red += 1,
                [0, 0, 255, 255] => blue += 1,
                [0, 255, 0, 255] => green += 1,
                other => panic!("a pixel is {other:?}, portable {portable}"),
            }
        }
        assert_eq!((red, blue, green), (W * H / 4, W * H / 4, W * H / 2));
        // Red is on the left and blue on the right, whichever way up the rows come.
        for (i, px) in pixels.iter().enumerate() {
            if *px != [0, 255, 0, 255] {
                assert_eq!(px[0] == 255, i % W < W / 2, "pixel {i}");
            }
        }
    }
}

#[test]
fn vertices_shaded_by_the_renderer_land_where_they_should() {
    for portable in [false, true] {
        for same_side in [false, true] {
            let mut r = Renderer::headless_with(2, portable).expect("an OpenGL context");
            assert!(r.shades_vertices());
            r.bind_color(COLOR, W, H, Some(&vec![[0; 4]; W * H]));
            r.bind_depth(Some((DEPTH, W, H)), Some(&vec![0x00FF_FFFF; W * H]));
            let (fragment, vertex) = (coloured(0), passing(0));
            // The left half, near, in orange; then all of it, farther, in green.
            let near = corners(-1.0, 0.0, [-0.25; 2], [1.0, 0.5, 0.0, 1.0]);
            let mut d = draw(&fragment, &[], &[]);
            (d.depth_test, d.depth_write) = (Some(4), true);
            d.host = Some(HostVertices {
                same_side,
                ..host(&vertex, &near)
            });
            r.draw(&d);
            let far = corners(-1.0, 1.0, [-0.75; 2], [0.0, 1.0, 0.0, 1.0]);
            let mut d = draw(&fragment, &[], &[]);
            (d.depth_test, d.depth_write) = (Some(4), true);
            d.host = Some(HostVertices {
                same_side,
                ..host(&vertex, &far)
            });
            r.draw(&d);
            for (i, px) in r.read_color().iter().enumerate() {
                let expected = if i % W < W / 2 {
                    [255, 128, 0, 255]
                } else {
                    [0, 255, 0, 255]
                };
                assert_eq!(
                    *px, expected,
                    "pixel {i}, portable {portable}, same side {same_side}"
                );
            }
            // A quarter and three quarters of the way through 24 bits of depth.
            let depth = r.read_depth();
            for (at, expected) in [(0, 0x40_0000i64), (W - 1, 0xC0_0000)] {
                let found = i64::from(depth[at] & 0xFF_FFFF);
                assert!(
                    (found - expected).abs() <= 1,
                    "{found:#x} for {expected:#x}"
                );
            }
        }
    }
}

#[test]
fn the_renderer_clips_and_culls_the_vertices_it_shades_as_the_console_does() {
    for portable in [false, true] {
        let mut r = Renderer::headless_with(2, portable).expect("an OpenGL context");
        r.bind_color(COLOR, W, H, Some(&vec![[0; 4]; W * H]));
        r.bind_depth(None, None);
        let (fragment, vertex) = (coloured(0), passing(0));
        // From inside the depth range at the left edge to as far in front of it at the right:
        // the half in front of `z = 0` is cut away.
        let through = corners(-1.0, 1.0, [-0.5, 0.5], [1.0, 0.0, 0.0, 1.0]);
        let mut d = draw(&fragment, &[], &[]);
        d.host = Some(host(&vertex, &through));
        r.draw(&d);
        // The corners go round counter-clockwise on the window: dropped when those are, kept
        // when the clockwise ones are.
        let right = corners(0.5, 1.0, [-0.5; 2], [0.0, 0.0, 1.0, 1.0]);
        let mut d = draw(&fragment, &[], &[]);
        d.host = Some(HostVertices {
            cull_clockwise: Some(false),
            ..host(&vertex, &right)
        });
        r.draw(&d);
        let left = corners(-1.0, -0.5, [-0.5; 2], [0.0, 0.0, 1.0, 1.0]);
        let mut d = draw(&fragment, &[], &[]);
        d.host = Some(HostVertices {
            cull_clockwise: Some(true),
            ..host(&vertex, &left)
        });
        r.draw(&d);
        let pixels = r.read_color();
        assert_eq!(pixels[0], [0, 0, 255, 255], "portable {portable}");
        assert_eq!(pixels[W / 2 - 1], [255, 0, 0, 255], "portable {portable}");
        assert_eq!(pixels[W / 2], [0; 4], "portable {portable}");
        assert_eq!(pixels[W - 1], [0; 4], "portable {portable}");
    }
}
