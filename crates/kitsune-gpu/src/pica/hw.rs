//! Rendering on the host's graphics hardware instead of the software rasteriser.
//!
//! [`Pica`] keeps doing everything that is about the console: registers, vertex and geometry
//! shaders, clipping, culling, texture decoding, and reading and writing the render targets in
//! guest memory. What it hands to a [`Backend`] is plain data: triangles already in target
//! coordinates, a fragment program written in GLSL (generated here from the combiner stages, the
//! lighting environment, fog and the alpha test of the draw), and the per-fragment tests.
//!
//! Guest memory stays the source of truth. After a batch of draws the backend's surfaces are read
//! back at the console's resolution and written to memory, exactly like the software path. What a
//! backend adds is surfaces larger than the console's: as long as the bytes in memory are the
//! ones written at the last read-back (compared by hash), the next draws go on in the large
//! surface, and a display transfer from it takes the large image to the screen.

pub use super::vertex_glsl::VertexProgram;
use super::{
    DepthTarget, DrawState, GeometryJob, NATTR, Pica, SUBPIXEL, Target, Vertex, clip, phys_to_virt,
};
use crate::lighting::{Glsl, Luts};
use crate::screen::{Image, SCREEN_HEIGHT};
use crate::texture::{Sampler, Texture};
use crate::transfer::DisplayTransfer;
use crate::{PixelFormat, format};
use kitsune_memory::AddressSpace;
use std::collections::{HashMap, VecDeque};
use std::fmt::Write as _;
use std::sync::{Arc, Condvar, Mutex, mpsc};

/// Floats per vertex handed to a backend: clip-space position (4), colour (4), texture
/// coordinate 0 with its `w` (3), texture coordinates 1 and 2 (4), normal quaternion (4) and view
/// vector (3).
pub const VERTEX_FLOATS: usize = 4 + NATTR;

/// The preprocessor symbol a backend defines (after the `#version` line of both shaders) when
/// its context cannot clamp depth instead of clipping it (OpenGL ES has no `GL_DEPTH_CLAMP`).
/// The shaders then carry the depth in a varying and write it per fragment, clamped, and the
/// position's own `z` is zero so nothing is clipped by depth.
pub const FRAGMENT_DEPTH_DEFINE: &str = "KITSUNE_FRAGMENT_DEPTH";

/// The vertex shader every draw uses, without its `#version` line (the backend adds the one its
/// context needs). Attribute locations 0..=5 follow the layout of [`VERTEX_FLOATS`].
pub const VERTEX_SHADER: &str = "\
layout(location = 0) in vec4 a_pos;
layout(location = 1) in vec4 a_color;
layout(location = 2) in vec3 a_tc0;
layout(location = 3) in vec4 a_tc12;
layout(location = 4) in vec4 a_quat;
layout(location = 5) in vec3 a_view;
out vec4 v_color;
out vec3 v_tc0;
out vec4 v_tc12;
out vec4 v_quat;
out vec3 v_view;
#ifdef KITSUNE_FRAGMENT_DEPTH
out float v_depth;
#endif
void main() {
    v_color = a_color;
    v_tc0 = a_tc0;
    v_tc12 = a_tc12;
    v_quat = a_quat;
    v_view = a_view;
    gl_Position = a_pos;
#ifdef KITSUNE_FRAGMENT_DEPTH
    // Depth (0..1) times w: interpolated with perspective and multiplied by the fragment's
    // 1/w, that is the depth interpolated in a straight line across the screen, which is how
    // the console (and a depth buffer) interpolates it.
    v_depth = (a_pos.z + a_pos.w) * 0.5;
    gl_Position.z = 0.0;
#endif
}
";

/// The preprocessor symbol a backend defines in a [`VertexProgram`] it links with
/// [`SAME_SIDE_SHADER`] ([`HostVertices::same_side`]).
pub const SAME_SIDE_DEFINE: &str = "KITSUNE_SAME_SIDE";

/// The geometry shader between a [`VertexProgram`] and the fragment program of a draw with
/// [`HostVertices::same_side`], without its `#version` line: it hands every triangle on as it
/// is but for the normal quaternions, which it brings to the first corner's side.
pub const SAME_SIDE_SHADER: &str = "\
layout(triangles) in;
layout(triangle_strip, max_vertices = 3) out;
in vec4 g_color[];
in vec3 g_tc0[];
in vec4 g_tc12[];
in vec4 g_quat[];
in vec3 g_view[];
out vec4 v_color;
out vec3 v_tc0;
out vec4 v_tc12;
out vec4 v_quat;
out vec3 v_view;
#ifdef KITSUNE_FRAGMENT_DEPTH
in float g_depth[];
out float v_depth;
#endif
void main() {
    for (int i = 0; i < 3; i++) {
        v_color = g_color[i];
        v_tc0 = g_tc0[i];
        v_tc12 = g_tc12[i];
        v_quat = dot(g_quat[0], g_quat[i]) < 0.0 ? -g_quat[i] : g_quat[i];
        v_view = g_view[i];
        gl_Position = gl_in[i].gl_Position;
#ifdef KITSUNE_FRAGMENT_DEPTH
        v_depth = g_depth[i];
#else
        gl_ClipDistance[0] = gl_in[i].gl_ClipDistance[0];
        gl_ClipDistance[1] = gl_in[i].gl_ClipDistance[1];
#endif
        EmitVertex();
    }
    EndPrimitive();
}
";

/// A fragment program: GLSL without its `#version` line. Programs are shared between draws with
/// the same structure (numbers that vary travel as uniforms), so `id` can key a backend's cache
/// of compiled programs.
#[derive(Debug)]
pub struct Program {
    /// Unique among the programs of one [`Pica`].
    pub id: u64,
    /// The fragment shader. Uniforms: `u[N]` (vec4 values of [`Draw::uniforms`]), `tex0`,
    /// `tex1`, `tex2` (the texture units), `lut` (the lighting tables, when used) and
    /// `fog_lut[128]` (when used). Output: `frag`. With [`FRAGMENT_DEPTH_DEFINE`] defined it
    /// also writes the fragment's depth. It declares every output of [`VERTEX_SHADER`] as an
    /// input, in the same words, whether it reads it or not: a backend may link it apart
    /// from the vertex shader, and then the two fit only if they name the same things.
    pub fragment: String,
}

/// The stencil test of a draw, in the console's encodings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StencilState {
    /// Comparison (0 never, 1 always, 2 equal, 3 not equal, 4 less, 5 less or equal, 6 greater,
    /// 7 greater or equal) of `reference & mask` with `stored & mask`.
    pub func: u32,
    /// Reference value.
    pub reference: u32,
    /// Mask applied to both sides of the comparison.
    pub mask: u32,
    /// Bits of the stored value that may change.
    pub write_mask: u32,
    /// Operation when the stencil test fails, when it passes and the depth test fails, and when
    /// both pass: 0 keep, 1 zero, 2 replace, 3 increment, 4 decrement, 5 invert, 6 increment
    /// wrapping, 7 decrement wrapping.
    pub ops: [u32; 3],
}

/// Blending of a draw, in the console's encodings.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BlendState {
    /// Equations for colour and alpha: 0 add, 1 subtract, 2 reverse subtract, 3 min, 4 max.
    pub equations: [u32; 2],
    /// Factors: source colour, destination colour, source alpha, destination alpha. 0 zero,
    /// 1 one, 2 source colour, 3 one minus it, 4 destination colour, 5 one minus it, 6 source
    /// alpha, 7 one minus it, 8 destination alpha, 9 one minus it, 10 constant colour, 11 one
    /// minus it, 12 constant alpha, 13 one minus it, 14 source alpha saturated.
    pub factors: [u32; 4],
    /// The constant colour.
    pub color: [f32; 4],
}

/// Where a texture unit's texels come from.
#[derive(Debug, Clone, Copy)]
pub enum TextureSource<'a> {
    /// A texture decoded from memory. Rows are stored top first. The `Arc` identifies it: a new
    /// one means new contents.
    Decoded(&'a Arc<Texture>),
    /// The colour surface of the render target at this address, at its full size: the game
    /// drew the texture, and memory still holds what was read back from the surface.
    Color(u32),
    /// The depth and stencil surface at this address read as colours, the way the console sees
    /// that memory as an RGBA texture: stencil in red, then the depth bytes from the most
    /// significant in green to the least in alpha.
    Depth(u32),
}

/// One draw call, ready for the host's graphics API.
#[derive(Debug)]
pub struct Draw<'a> {
    /// The fragment program.
    pub program: &'a Arc<Program>,
    /// Values of the program's `u` array.
    pub uniforms: &'a [[f32; 4]],
    /// The fog table (`[value, difference]` per entry), when the program reads `fog_lut`.
    pub fog_table: Option<&'a [[f32; 2]; 128]>,
    /// The lighting tables (`[value, difference]`, 256 entries for each of the 24 tables), when
    /// the program reads `lut`. The `Arc` identifies them: a new one means new contents.
    pub lighting_tables: Option<&'a Arc<Luts>>,
    /// The draw's vertices for the backend to shade ([`Backend::shades_vertices`]); `vertices`
    /// is then empty.
    pub host: Option<HostVertices<'a>>,
    /// A triangle list, [`VERTEX_FLOATS`] floats per vertex. Positions are clip coordinates for
    /// a viewport covering the whole target with memory row 0 at window row 0, and depth in
    /// `z / w` over -1..=1 (to be clamped, not clipped). Already clipped against the near and
    /// far planes and culled.
    pub vertices: &'a [f32],
    /// The texture units the program samples, at `t = 1 - v` with the first row at `t = 0`.
    /// The program itself replaces what lies outside a unit clamped to its border colour, so a
    /// backend treats [`crate::texture::Wrap::ClampToBorder`] as clamping to the edge.
    pub textures: [Option<(TextureSource<'a>, Sampler)>; 3],
    /// Scissor rectangle in target pixels: x, y (from window row 0), width, height.
    pub scissor: [i32; 4],
    /// The depth comparison (same encoding as [`StencilState::func`], new against stored), or
    /// `None` when depth is neither tested nor written.
    pub depth_test: Option<u32>,
    /// Whether fragments that pass write their depth.
    pub depth_write: bool,
    /// The stencil test, when enabled.
    pub stencil: Option<StencilState>,
    /// Which of red, green, blue and alpha are written.
    pub color_mask: [bool; 4],
    /// Blending, when enabled.
    pub blend: Option<BlendState>,
}

/// The vertices of a draw as the game gave them, with the program that shades them: what the
/// backend's own vertex stage needs to do what is otherwise done before a draw reaches it.
#[derive(Debug)]
pub struct HostVertices<'a> {
    /// The vertex program.
    pub program: &'a Arc<VertexProgram>,
    /// Values of the program's `c` array.
    pub constants: &'a [[f32; 4]; 96],
    /// Value of the program's `bools`.
    pub bools: u16,
    /// Value of the program's `place`.
    pub place: [f32; 4],
    /// Value of the program's `depth`.
    pub depth: [f32; 3],
    /// The registers of the program's `inputs` for each distinct vertex.
    pub inputs: HostInputs<'a>,
    /// A triangle list: which vertices of `inputs`.
    pub indices: &'a [u32],
    /// Triangles to drop by the way their corners go round on the window: clockwise
    /// (`Some(true)`), counter-clockwise (`Some(false)`) or none.
    pub cull_clockwise: Option<bool>,
    /// Whether the normal quaternions of each triangle's second and third corners are to be
    /// negated where they are on the other side from the first's (the same rotation, but
    /// interpolating towards it would pass through zero).
    pub same_side: bool,
}

/// Where the vertices of a [`HostVertices`] are.
#[derive(Debug, Clone, Copy)]
pub enum HostInputs<'a> {
    /// Four floats for each register of the program's `inputs`, vertex after vertex.
    Floats(&'a [f32]),
    /// The game's own vertex buffers: the bytes, and for each register of the program's
    /// `inputs` where its value is.
    Bytes(&'a [u8], &'a [HostInput]),
}

/// Where one register of a vertex program gets its value from the game's vertex buffers.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum HostInput {
    /// `count` numbers (1 to 4) stored as `kind`, little-endian, `offset` bytes into the
    /// buffer for the first vertex and `stride` bytes further for each one after. Each
    /// becomes the float of the same value; the components not stored are 0, 0 and 1.
    /// `offset` and `stride` are multiples of the size of a number.
    Stored {
        /// Where the first vertex's numbers start.
        offset: usize,
        /// From one vertex's numbers to the next's.
        stride: usize,
        /// How each number is stored.
        kind: HostNumber,
        /// How many numbers.
        count: u8,
    },
    /// The same value for every vertex.
    Fixed([f32; 4]),
}

/// How a number is stored in a vertex buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostNumber {
    /// A signed byte.
    I8,
    /// An unsigned byte.
    U8,
    /// A signed 16-bit integer.
    I16,
    /// A 32-bit float.
    F32,
}

/// A renderer on the host's graphics hardware. Surfaces are identified by the physical address
/// of the render target they stand for; the one bound last receives the draws.
pub trait Backend: Send {
    /// How many surface pixels one console pixel takes along each axis (1 or more).
    fn scale(&self) -> usize;

    /// Makes the colour surface of the target at `addr` current. With `upload`, its contents are
    /// replaced first (`width * height` pixels, row-major from memory row 0); without, the
    /// surface is the one bound before under this address and size, and keeps its contents.
    fn bind_color(&mut self, addr: u32, width: usize, height: usize, upload: Option<&[[u8; 4]]>);

    /// Makes the depth and stencil surface at `addr` current (same rules as
    /// [`Backend::bind_color`]; values are 24 bits of depth with the stencil byte above), or
    /// none at all when `target` is `None`.
    fn bind_depth(&mut self, target: Option<(u32, usize, usize)>, upload: Option<&[u32]>);

    /// Like [`Backend::bind_color`], with every pixel of the surface set to `pixel` first. A
    /// backend can do that without being sent the pixels.
    fn bind_color_filled(&mut self, addr: u32, width: usize, height: usize, pixel: [u8; 4]) {
        self.bind_color(addr, width, height, Some(&vec![pixel; width * height]));
    }

    /// Like [`Backend::bind_depth`], with every value of the surface set to `value` first.
    fn bind_depth_filled(&mut self, addr: u32, width: usize, height: usize, value: u32) {
        self.bind_depth(
            Some((addr, width, height)),
            Some(&vec![value; width * height]),
        );
    }

    /// Draws into the current surfaces.
    fn draw(&mut self, draw: &Draw<'_>);

    /// The current colour surface at the console's resolution, row-major from memory row 0.
    fn read_color(&mut self) -> Vec<[u8; 4]>;

    /// The current depth and stencil surface at the console's resolution.
    fn read_depth(&mut self) -> Vec<u32>;

    /// `rows` target rows starting at `first_row` of the colour surface of the target at `addr`,
    /// at the surface's full size (`width * scale` by `rows * scale` RGBA pixels, row-major from
    /// the lowest memory row), if there is such a surface.
    fn read_color_scaled(
        &mut self,
        addr: u32,
        width: usize,
        height: usize,
        first_row: usize,
        rows: usize,
    ) -> Option<Vec<u8>>;

    /// Keeps, under `key`, the upright screen a display transfer makes of a colour surface (see
    /// [`ScreenSource`]), without bringing it to memory. Returns whether it did; a backend that
    /// cannot leaves the work to [`Backend::read_color_scaled`].
    fn keep_screen(&mut self, key: u32, source: &ScreenSource) -> bool {
        let _ = (key, source);
        false
    }

    /// The screen kept under `key`, read back.
    fn read_screen(&mut self, key: u32) -> Option<Image> {
        let _ = key;
        None
    }

    /// Shows the screen kept under `key` on the display of the upper or the `bottom` screen,
    /// if the backend has one to show it on. Returns whether it is on display.
    fn show_screen(&mut self, bottom: bool, key: u32) -> bool {
        let _ = (bottom, key);
        false
    }

    /// Shows an image that comes from memory, as [`Backend::show_screen`] does a kept one.
    fn show_image(&mut self, bottom: bool, image: &Image) -> bool {
        let _ = (bottom, image);
        false
    }

    /// Whether the upper or the `bottom` screen has a display for [`Backend::show_screen`].
    fn has_display(&mut self, bottom: bool) -> bool {
        let _ = bottom;
        false
    }

    /// Keeps, under `key`, what [`Backend::read_color`] would return now for the colour surface
    /// at `addr` (`width` by `height` pixels at the console's size), for
    /// [`Backend::read_snapshot`] to return later whatever is drawn in between. Returns
    /// whether it did.
    fn snapshot_color(&mut self, key: u32, addr: u32, width: usize, height: usize) -> bool {
        let _ = (key, addr, width, height);
        false
    }

    /// The pixels kept under `key` by [`Backend::snapshot_color`], or none.
    fn read_snapshot(&mut self, key: u32) -> Vec<[u8; 4]> {
        let _ = key;
        Vec::new()
    }

    /// Whether the backend takes draws with [`Draw::host`] set: vertices it shades itself with
    /// the game's vertex program, which it must do within what ADR-019 allows to differ.
    fn shades_vertices(&self) -> bool {
        false
    }

    /// Whether [`Backend::keep_screen`] and [`Backend::snapshot_color`] work, so that a display
    /// transfer can be left for later.
    fn defers_transfers(&self) -> bool {
        false
    }
}

/// The part of a colour surface a display transfer shows, and how it becomes an upright screen.
///
/// Framebuffer memory is column-major with the bottom pixel of each column first, so each row
/// the transfer writes is one screen column. The upright image is `rows * scale` pixels wide
/// and `width * scale` high; its pixel (x, y) is the average of a block of `shrink` surface
/// pixels: the block `width * scale - 1 - y` along the surface's rows, and along its columns
/// the block `x`, counted from the end when `flip` is set, starting at target row `first_row`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenSource {
    /// Address and size of the target the surface stands for.
    pub addr: u32,
    /// The target's width in pixels.
    pub target_width: usize,
    /// The target's height in pixels.
    pub target_height: usize,
    /// First target row the transfer reads.
    pub first_row: usize,
    /// Pixels per row the transfer writes, at the console's size.
    pub width: usize,
    /// Rows the transfer writes, at the console's size.
    pub rows: usize,
    /// Surface pixels averaged into one along a row and along a column (1 or 2 each).
    pub shrink: (usize, usize),
    /// Whether the transfer takes its rows from the last to the first.
    pub flip: bool,
}

/// What is known about a surface the backend holds: its size, how many bytes a pixel takes in
/// memory, and the hash of the bytes memory held when the surface was last in step with it.
pub(super) type Known = (usize, usize, usize, u64);

/// A screen image larger than the console's, taken from a backend surface by a display transfer.
struct ScaledScreen {
    /// Hash of the framebuffer bytes the display transfer wrote (`len` of them).
    hash: u64,
    len: usize,
    /// The screen, upright; `None` when the backend keeps it under the framebuffer's address.
    image: Option<Image>,
    /// The image's size.
    size: (usize, usize),
}

/// Where a queued draw takes each texture unit from, decided when the draw was issued.
#[derive(Clone, Copy)]
enum Source {
    Decoded,
    Color(u32),
    Depth(u32),
}

/// What a worker thread makes of a draw: its triangles as backend vertices and its fragment
/// program.
struct Shaded {
    state: DrawState,
    /// The vertices as the game gave them, when the backend is to shade them.
    host: Option<HostShaded>,
    vertices: Vec<f32>,
    triangles: u64,
    program: Arc<Program>,
    uniforms: Vec<[f32; 4]>,
    /// The texture units drawn texel for pixel (see [`texel_for_pixel`]).
    exact: [bool; 3],
}

/// A draw's vertices for a backend that shades them itself (see [`HostVertices`]).
struct HostShaded {
    program: Arc<VertexProgram>,
    constants: Box<[[f32; 4]; 96]>,
    bools: u16,
    /// The registers as floats, or (with `stored`) the game's vertex buffers.
    inputs: Vec<f32>,
    stored: Option<(Vec<u8>, Vec<HostInput>)>,
    indices: Vec<u32>,
}

/// Draws of fewer vertices than this are shaded here even when the backend could: a quad or
/// two cost nothing here. It was 192 while draws the backend shaded lost the texel-for-pixel
/// rule (text and panels came out blurred at their edges); they now keep it (see where
/// `first_triangles` is used). At 8, on 2026-12-06, Mario Kart 7's frame on the Thor went from
/// 7.75 ms to 7.47 ms, and of 53 saved places of Omega Ruby one shows a difference one can
/// see: a row of pixels at the edge of a moving cursor, which lies on pixel centres and
/// falls to one side or the other with the last bit of the arithmetic.
const HOST_LEAST: usize = 8;

/// Fragment programs by the key of their source ([`fragment_code`]).
type Programs = Arc<Mutex<HashMap<(u64, u64), Arc<Program>>>>;

/// The fragment program of a draw and the values of its `u` array; the program is written
/// only if `programs` does not have it yet.
fn fragment(programs: &Programs, st: &DrawState) -> Option<(Arc<Program>, Vec<[f32; 4]>)> {
    let (key, uniforms, _) = fragment_code(st, false);
    let known = programs.lock().ok()?.get(&key).cloned();
    if let Some(program) = known {
        if crate::debug_env!("KITSUNE_CHECK_FRAGMENTS").is_some()
            && fragment_code(st, true).2.as_ref() != Some(&program.fragment)
        {
            eprintln!("kitsune-gpu: two fragment programs under one key");
        }
        return Some((program, uniforms));
    }
    // Written outside the lock; if another thread got there first, its copy is the one kept.
    let fragment = fragment_code(st, true).2?;
    let mut programs = programs.lock().ok()?;
    let id = programs.len() as u64;
    if crate::debug_env!("KITSUNE_PROGRAMS").is_some() {
        eprintln!("kitsune-gpu: fragment program {id}");
    }
    let program = programs
        .entry(key)
        .or_insert_with(|| Arc::new(Program { id, fragment }));
    Some((program.clone(), uniforms))
}

/// What waits its turn to reach the backend, in the order it was issued.
enum Pending {
    /// A draw whose vertices are being shaded on a worker thread.
    Draw {
        result: mpsc::Receiver<Shaded>,
        sources: [Source; 3],
    },
    /// Draws go to this colour surface from now on, set first to `upload` or, every pixel of
    /// it, to `fill`, if either is given.
    Color {
        addr: u32,
        width: usize,
        height: usize,
        upload: Option<Vec<[u8; 4]>>,
        fill: Option<[u8; 4]>,
    },
    /// The same for the depth surface, or none.
    Depth {
        target: Option<(u32, usize, usize)>,
        upload: Option<Vec<u32>>,
        fill: Option<u32>,
    },
    /// A display transfer left for later: the backend keeps the screen it makes under `key`
    /// and, as a snapshot, the source surface (address, width, height) as it is now.
    Keep {
        key: u32,
        source: ScreenSource,
        surface: (u32, usize, usize),
    },
    /// The screen kept under `key` goes on the display of the upper or the `bottom` screen.
    Show { bottom: bool, key: u32 },
}

/// A display transfer whose output memory has not received yet: the backend holds a snapshot
/// of its source under the destination's address.
struct LateScreen {
    transfer: DisplayTransfer,
    /// Bytes the transfer writes.
    len: usize,
    /// The source surface as it was.
    source: Target,
}

/// What a display transfer of the usual shape does, in the backend's terms.
struct Shape {
    source: ScreenSource,
    /// The colour target the transfer reads.
    target: Target,
    /// Bytes the transfer writes.
    len: usize,
    /// Output size after the downscale, at the console's size.
    out: (usize, usize),
}

type Task = Box<dyn FnOnce() + Send>;

/// How many vertices of a large draw are shaded as one task.
const SHADE_PART: usize = 64;

/// The tasks waiting for a thread: parts of draws to shade, which never wait for anything, and
/// whole draws to assemble, which may wait for their parts.
#[derive(Default)]
struct Tasks {
    parts: VecDeque<Task>,
    draws: VecDeque<Task>,
}

impl Tasks {
    /// The next task to run: shading first, so that no thread sits waiting for a part while
    /// there are parts nobody has taken.
    fn next(&mut self) -> Option<Task> {
        self.parts.pop_front().or_else(|| self.draws.pop_front())
    }
}

/// The waiting tasks and what wakes the workers when one arrives. `None` once the owner is gone
/// and the workers should end.
type TaskQueue = (Mutex<Option<Tasks>>, Condvar);

/// The most vertices of a draw prepared on the thread that issues it and not on a worker
/// (`KITSUNE_HERE_VERTICES` sets it).
fn here_most() -> usize {
    static MOST: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *MOST.get_or_init(|| {
        crate::debug_env!("KITSUNE_HERE_VERTICES")
            .and_then(|v| v.parse().ok())
            .unwrap_or(HERE_MOST)
    })
}

/// See [`here_most`].
const HERE_MOST: usize = 64;

/// Runs a waiting task of the queue on the calling thread: the oldest part to shade, or with
/// `any` the oldest draw to assemble when there is no part. Returns whether there was one.
fn run_one(queue: &TaskQueue, any: bool) -> bool {
    let task = {
        let mut tasks = queue.0.lock().unwrap_or_else(|e| e.into_inner());
        tasks
            .as_mut()
            .and_then(|t| if any { t.next() } else { t.parts.pop_front() })
    };
    match task {
        Some(task) => {
            task();
            true
        }
        None => false,
    }
}

/// Threads that shade vertices and assemble triangles while the command list goes on. The
/// backend still receives the draws in order, from the thread that owns [`Pica`]; when that
/// thread has to wait for a draw it takes tasks itself (see [`Workers::help`]).
struct Workers {
    queue: Arc<TaskQueue>,
}

impl Workers {
    fn spawn() -> Self {
        let queue: Arc<TaskQueue> = Arc::new((Mutex::new(Some(Tasks::default())), Condvar::new()));
        let count = std::thread::available_parallelism()
            .map_or(2, |n| n.get().saturating_sub(1))
            .clamp(1, 6);
        for i in 0..count {
            let queue = queue.clone();
            let _ = std::thread::Builder::new()
                .name(format!("hw-geometry-{i}"))
                .spawn(move || {
                    let (tasks, arrived) = &*queue;
                    loop {
                        // The lock is held only to take a task, not while running it.
                        let task = {
                            let mut tasks = tasks.lock().unwrap_or_else(|e| e.into_inner());
                            loop {
                                match tasks.as_mut() {
                                    None => return,
                                    Some(list) => {
                                        if let Some(task) = list.next() {
                                            break task;
                                        }
                                    }
                                }
                                tasks = arrived.wait(tasks).unwrap_or_else(|e| e.into_inner());
                            }
                        };
                        task();
                    }
                });
        }
        Self { queue }
    }

    /// Queues a task for whichever thread is free first: a `part` of a draw to shade, or a
    /// draw to assemble.
    fn send(&self, part: bool, task: Task) {
        let (tasks, arrived) = &*self.queue;
        if let Some(list) = tasks.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            if part {
                list.parts.push_back(task);
            } else {
                list.draws.push_back(task);
            }
        }
        arrived.notify_one();
    }

    /// Runs a waiting task on the calling thread. Returns whether there was one.
    ///
    /// The thread that owns the pipeline calls this instead of sleeping until a worker is done:
    /// waking a sleeping thread is slow next to the work of a small draw, and on phones the
    /// workers are given the slow cores (seen on the Thor: six workers on its three small
    /// cores).
    fn help(&self) -> bool {
        run_one(&self.queue, true)
    }
}

impl Drop for Workers {
    fn drop(&mut self) {
        *self.queue.0.lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.queue.1.notify_all();
    }
}

/// What [`Pica`] remembers on behalf of its backend.
#[derive(Default)]
pub(super) struct Tracking {
    color: HashMap<u32, Known>,
    depth: HashMap<u32, Known>,
    /// Whether draws changed the current surfaces since they were bound.
    pub(super) color_dirty: bool,
    pub(super) depth_dirty: bool,
    /// Whether the backend has a depth surface bound.
    pub(super) depth_bound: bool,
    /// Surfaces drawn to whose contents memory has not received yet.
    pub(super) late_color: HashMap<u32, Target>,
    pub(super) late_depth: HashMap<u32, DepthTarget>,
    /// Display transfers memory has not received, by the physical address they write to.
    late_screens: HashMap<u32, LateScreen>,
    /// The fragment programs written so far, by the key of their source: shared with the
    /// threads that prepare draws.
    programs: Programs,
    screens: HashMap<u32, ScaledScreen>,
    workers: Option<Workers>,
    /// The fewest vertices of a draw the backend shades itself, once asked (never, if it
    /// shades none).
    host_least: Option<usize>,
    /// Draws issued and not yet handed to the backend, oldest first.
    pending: VecDeque<Pending>,
}

impl Tracking {
    /// Forgets every surface (their contents can no longer be trusted) and every queued draw.
    pub(super) fn reset(&mut self) {
        self.color.clear();
        self.depth.clear();
        self.screens.clear();
        self.pending.clear();
        self.late_color.clear();
        self.late_depth.clear();
        self.late_screens.clear();
        self.color_dirty = false;
        self.depth_dirty = false;
        self.depth_bound = false;
    }
}

/// A fast 64-bit hash of bytes given a piece at a time, to notice when memory no longer holds
/// what was written to it. However the bytes are cut into pieces, the hash is the same.
struct Hashing {
    /// Four sums side by side, each over every fourth word: one sum waits for its last
    /// multiplication before the next, and a surface is hundreds of kilobytes.
    lanes: [u64; 4],
    /// Bytes given that do not yet make four words.
    held: [u8; 32],
    holding: usize,
    len: usize,
}

impl Hashing {
    const K: u64 = 0x9E37_79B9_7F4A_7C15;

    fn new() -> Self {
        let k = Self::K;
        Self {
            lanes: [k, k.rotate_left(16), k.rotate_left(32), k.rotate_left(48)],
            held: [0; 32],
            holding: 0,
            len: 0,
        }
    }

    fn step(h: u64, w: u64) -> u64 {
        (h ^ w).wrapping_mul(Self::K).rotate_left(27)
    }

    fn blocks(&mut self, blocks: &[[u8; 32]]) {
        let mut lanes = self.lanes;
        for block in blocks {
            let (four, _) = block.as_chunks::<8>();
            for (lane, w) in lanes.iter_mut().zip(four) {
                *lane = Self::step(*lane, u64::from_le_bytes(*w));
            }
        }
        self.lanes = lanes;
    }

    fn update(&mut self, mut bytes: &[u8]) {
        self.len += bytes.len();
        if self.holding > 0 {
            let take = (32 - self.holding).min(bytes.len());
            self.held[self.holding..self.holding + take].copy_from_slice(&bytes[..take]);
            self.holding += take;
            bytes = &bytes[take..];
            if self.holding < 32 {
                return;
            }
            let block = self.held;
            self.blocks(&[block]);
            self.holding = 0;
        }
        let (blocks, rest) = bytes.as_chunks::<32>();
        self.blocks(blocks);
        self.held[..rest.len()].copy_from_slice(rest);
        self.holding = rest.len();
    }

    fn finish(self) -> u64 {
        let mut h = Self::K ^ self.len as u64;
        for lane in self.lanes {
            h = Self::step(h, lane);
        }
        let (words, rest) = self.held[..self.holding].as_chunks::<8>();
        for w in words {
            h = Self::step(h, u64::from_le_bytes(*w));
        }
        for &b in rest {
            h = Self::step(h, u64::from(b));
        }
        h ^ (h >> 31)
    }
}

/// A fast 64-bit hash of `bytes`, to notice when memory no longer holds what was written to it.
pub fn hash_bytes(bytes: &[u8]) -> u64 {
    let mut hashing = Hashing::new();
    hashing.update(bytes);
    hashing.finish()
}

/// [`hash_bytes`] of the `len` bytes of memory at `address`, if they can be read. The bytes
/// are hashed where they are, not copied.
pub(super) fn hash_memory(mem: &AddressSpace, address: u32, len: usize) -> Option<u64> {
    let mut hashing = Hashing::new();
    mem.read_with(address, len, |bytes| hashing.update(bytes))
        .ok()?;
    Some(hashing.finish())
}

/// The first `unit` bytes of `bytes`, if all of it is those bytes over and over.
fn uniform(bytes: &[u8], unit: usize) -> Option<&[u8]> {
    (unit > 0 && bytes.len() >= unit && bytes[unit..] == bytes[..bytes.len() - unit])
        .then(|| &bytes[..unit])
}

/// Whether two ranges of memory (address and length) share a byte.
fn overlap(a: (u32, usize), b: (u32, usize)) -> bool {
    let end = |(start, len): (u32, usize)| u64::from(start) + len as u64;
    u64::from(a.0) < end(b) && u64::from(b.0) < end(a)
}

/// The physical address of a virtual one inside VRAM or the linear heap (the inverse of
/// [`super::phys_to_virt`]).
pub(super) fn virt_to_phys(virt: u32) -> Option<u32> {
    match virt {
        0x1F00_0000..=0x1F5F_FFFF => Some(virt - 0x1F00_0000 + 0x1800_0000),
        0x1400_0000..=0x1BFF_FFFF => Some(virt - 0x1400_0000 + 0x2000_0000),
        _ => None,
    }
}

impl Pica {
    /// Renders with `backend` from now on instead of the software rasteriser.
    pub fn set_backend(&mut self, backend: Box<dyn Backend>) {
        self.target = None;
        self.depth = None;
        self.hw.reset();
        self.backend = Some(backend);
    }

    /// Whether a hardware backend is in use.
    pub fn has_backend(&self) -> bool {
        self.backend.is_some()
    }

    /// Whether the backend's colour surface for the target at `addr` holds what memory does,
    /// going by the surface's shape and the `hash` of the bytes in memory.
    pub(super) fn hw_color_current(&self, addr: u32, known: Known) -> bool {
        self.hw.color.get(&addr) == Some(&known)
    }

    /// The same for the depth and stencil surface.
    pub(super) fn hw_depth_current(&self, addr: u32, known: Known) -> bool {
        self.hw.depth.get(&addr) == Some(&known)
    }

    /// Binds the backend's colour surface for the target at `addr`, of which `known` gives
    /// the shape and the hash of its bytes in memory. `raw` is those bytes when the surface does not hold them already
    /// ([`Pica::hw_color_current`]); `decode` turns them into pixels when the surface has to
    /// be filled from them.
    pub(super) fn hw_bind_color(
        &mut self,
        addr: u32,
        known: Known,
        format: PixelFormat,
        raw: Option<&[u8]>,
        decode: impl FnOnce(&[u8]) -> Vec<[u8; 4]>,
    ) {
        if self.backend.is_none() {
            return;
        }
        let (width, height, ..) = known;
        // Memory that holds one pixel all over (a buffer just cleared) needs no upload.
        let fill = raw
            .and_then(|raw| uniform(raw, format.bytes()))
            .map(|pixel| format.read(pixel));
        let upload = raw.filter(|_| fill.is_none()).map(decode);
        self.hw.color.insert(addr, known);
        // After the draws already queued, which go to the surfaces bound before.
        self.hw.pending.push_back(Pending::Color {
            addr,
            width,
            height,
            upload,
            fill,
        });
        self.hw.color_dirty = false;
        self.hw_drain(false);
    }

    /// The same for the depth and stencil surface.
    pub(super) fn hw_bind_depth(
        &mut self,
        addr: u32,
        known: Known,
        raw: Option<&[u8]>,
        decode: impl FnOnce(&[u8]) -> Vec<u32>,
    ) {
        if self.backend.is_none() {
            return;
        }
        self.hw.depth_bound = true;
        let (width, height, bytes, _) = known;
        // One value all over, when it is one the backend can set exactly (nearest or
        // farthest depth, any stencil), needs no upload.
        let fill = raw
            .and_then(|raw| uniform(raw, bytes))
            .and_then(|v| match *v {
                [a, b, c] => Some(u32::from_le_bytes([a, b, c, 0])),
                [a, b, c, d] => Some(u32::from_le_bytes([a, b, c, d])),
                _ => None,
            })
            .filter(|v| matches!(v & 0xFF_FFFF, 0 | 0xFF_FFFF));
        let upload = raw.filter(|_| fill.is_none()).map(decode);
        self.hw.depth.insert(addr, known);
        self.hw.pending.push_back(Pending::Depth {
            target: Some((addr, width, height)),
            upload,
            fill,
        });
        self.hw.depth_dirty = false;
    }

    /// Records that memory at the colour target `addr` now holds `bytes`, read back from the
    /// backend's surface.
    pub(super) fn hw_wrote_color(&mut self, addr: u32, width: usize, height: usize, bytes: &[u8]) {
        let bpp = bytes.len() / (width * height).max(1);
        self.hw
            .color
            .insert(addr, (width, height, bpp, hash_bytes(bytes)));
    }

    /// The same for the depth target.
    pub(super) fn hw_wrote_depth(&mut self, addr: u32, width: usize, height: usize, bytes: &[u8]) {
        let bpp = bytes.len() / (width * height).max(1);
        self.hw
            .depth
            .insert(addr, (width, height, bpp, hash_bytes(bytes)));
    }

    /// Leaves what the draws changed on the backend's surfaces and notes that memory is behind.
    /// Memory keeps what it held when the surface was bound, so the surface still counts as in
    /// step with it.
    pub(super) fn hw_defer(&mut self) {
        if std::mem::take(&mut self.hw.color_dirty)
            && let Some(t) = self.target.clone()
        {
            self.note_rendered_color(&t, 0, None);
            self.hw.late_color.insert(t.addr, t);
        }
        if std::mem::take(&mut self.hw.depth_dirty)
            && let Some(d) = self.depth.clone()
        {
            self.hw.late_depth.insert(d.addr, d);
        }
    }

    /// Whether memory is behind a surface that overlaps the `len` bytes at physical address
    /// `addr`, other than the colour surface `color` or the depth surface `depth` themselves.
    pub(super) fn hw_late_elsewhere(
        &self,
        addr: u32,
        len: usize,
        color: Option<&Target>,
        depth: Option<&DepthTarget>,
    ) -> bool {
        let over = |a: u32, l: usize| overlap((addr, len), (a, l));
        self.hw
            .late_color
            .values()
            .any(|t| over(t.addr, t.len()) && color != Some(t))
            || self
                .hw
                .late_depth
                .values()
                .any(|d| over(d.addr, d.len()) && depth != Some(d))
            || self
                .hw
                .late_screens
                .iter()
                .any(|(&addr, screen)| over(addr, screen.len))
    }

    /// Reads the surfaces memory is behind (those overlapping `range`, a physical address and
    /// a length, or all of them) and writes them to memory. The caller has flushed, and must
    /// treat the colour and depth buffers as no longer loaded: the backend's bindings change.
    pub(super) fn hw_settle(
        &mut self,
        mem: &mut AddressSpace,
        range: Option<(u32, usize)>,
    ) -> kitsune_errors::Result<()> {
        let hit = |a: u32, l: usize| range.is_none_or(|r| overlap(r, (a, l)));
        let colors: Vec<Target> = self
            .hw
            .late_color
            .values()
            .filter(|t| hit(t.addr, t.len()))
            .cloned()
            .collect();
        let depths: Vec<DepthTarget> = self
            .hw
            .late_depth
            .values()
            .filter(|d| hit(d.addr, d.len()))
            .cloned()
            .collect();
        let screens: Vec<u32> = self
            .hw
            .late_screens
            .iter()
            .filter(|&(&addr, screen)| hit(addr, screen.len))
            .map(|(&addr, _)| addr)
            .collect();
        if colors.is_empty() && depths.is_empty() && screens.is_empty() {
            return Ok(());
        }
        self.hw_drain(true);
        self.texture_epoch += 1;
        self.target = None;
        self.depth = None;
        for t in colors {
            self.hw.late_color.remove(&t.addr);
            let Some(backend) = self.backend.as_mut() else {
                continue;
            };
            backend.bind_color(t.addr, t.width, t.height, None);
            let pixels = super::timed(7, || backend.read_color());
            if pixels.len() != t.width * t.height {
                continue;
            }
            let out = super::tile_color(&t, &pixels);
            if let Some(base) = phys_to_virt(t.addr) {
                mem.kernel_write(base, &out)?;
                self.hw_wrote_color(t.addr, t.width, t.height, &out);
            }
        }
        for d in depths {
            self.hw.late_depth.remove(&d.addr);
            let Some(backend) = self.backend.as_mut() else {
                continue;
            };
            backend.bind_depth(Some((d.addr, d.width, d.height)), None);
            self.hw.depth_bound = true;
            let values = super::timed(7, || backend.read_depth());
            if values.len() != d.width * d.height {
                continue;
            }
            let out = super::tile_depth(&d, &values);
            if let Some(base) = phys_to_virt(d.addr) {
                mem.kernel_write(base, &out)?;
                self.hw_wrote_depth(d.addr, d.width, d.height, &out);
            }
        }
        for addr in screens {
            let Some(screen) = self.hw.late_screens.remove(&addr) else {
                continue;
            };
            let Some(backend) = self.backend.as_mut() else {
                continue;
            };
            let t = screen.transfer;
            let pixels = super::timed(7, || backend.read_snapshot(t.dst));
            let Some(base) = phys_to_virt(screen.source.addr) else {
                continue;
            };
            if pixels.len() != screen.source.width * screen.source.height {
                continue;
            }
            // The transfer runs as it would have then: from the bytes its source would have
            // had in memory, which go there for as long as it takes and no longer.
            let then = super::tile_color(&screen.source, &pixels);
            let now = mem.read_bytes(base, then.len())?;
            mem.kernel_write(base, &then)?;
            let done = crate::transfer::display_transfer(mem, t);
            mem.kernel_write(base, &now)?;
            done?;
            if let Some(kept) = self.hw.screens.get_mut(&t.dst)
                && let Ok(written) = mem.read_bytes(t.dst, screen.len)
            {
                kept.hash = hash_bytes(&written);
            }
        }
        Ok(())
    }

    /// Before memory fills of the virtual ranges `fills` (start and end): a surface memory is
    /// behind that a fill covers whole is forgotten (the next bind takes it from memory); one
    /// a fill covers in part is written to memory first.
    pub(super) fn hw_settle_fills(
        &mut self,
        mem: &mut AddressSpace,
        fills: &[(u32, u32)],
    ) -> kitsune_errors::Result<()> {
        let fills: Vec<(u32, usize)> = fills
            .iter()
            .filter(|&&(start, end)| end > start)
            .filter_map(|&(start, end)| Some((virt_to_phys(start)?, (end - start) as usize)))
            .collect();
        let covered = |a: u32, l: usize| {
            fills
                .iter()
                .any(|&(s, n)| s <= a && u64::from(a) + l as u64 <= u64::from(s) + n as u64)
        };
        let whole_color: Vec<u32> = self
            .hw
            .late_color
            .values()
            .filter(|t| covered(t.addr, t.len()))
            .map(|t| t.addr)
            .collect();
        for addr in whole_color {
            self.hw.late_color.remove(&addr);
            // Memory may get the very bytes it already holds; the surface is stale all the same.
            self.hw.color.remove(&addr);
        }
        let whole_depth: Vec<u32> = self
            .hw
            .late_depth
            .values()
            .filter(|d| covered(d.addr, d.len()))
            .map(|d| d.addr)
            .collect();
        for addr in whole_depth {
            self.hw.late_depth.remove(&addr);
            self.hw.depth.remove(&addr);
        }
        let whole_screens: Vec<u32> = self
            .hw
            .late_screens
            .iter()
            .filter(|&(&addr, screen)| covered(addr, screen.len))
            .map(|(&addr, _)| addr)
            .collect();
        for addr in whole_screens {
            if let Some(screen) = self.hw.late_screens.remove(&addr) {
                self.hw.screens.remove(&screen.transfer.dst);
            }
        }
        for range in fills {
            self.hw_settle(mem, Some(range))?;
        }
        Ok(())
    }

    /// Where the backend should take the texels of `texture` (decoded from the memory at
    /// physical address `addr`) from: one of its own surfaces when the texture is exactly a
    /// render target that is in step with memory and is not being drawn to, so that what the
    /// game rendered into a texture keeps the surface's resolution.
    fn texture_source(&self, texture: &Arc<Texture>, addr: u32) -> Source {
        let decoded = Source::Decoded;
        if texture.format != crate::texture::TextureFormat::Rgba8 {
            return decoded;
        }
        let matches = |known: Option<&Known>| {
            known.is_some_and(|&(w, h, bpp, hash)| {
                (w, h, bpp) == (texture.width, texture.height, 4) && hash == texture.data_hash()
            })
        };
        // A colour surface cannot be sampled while it is drawn to; the backend reads depth
        // through a copy, so that one can.
        let drawing_to = self.target.as_ref().is_some_and(|t| t.addr == addr);
        if !drawing_to && matches(self.hw.color.get(&addr)) {
            return Source::Color(addr);
        }
        if matches(self.hw.depth.get(&addr)) {
            return Source::Depth(addr);
        }
        decoded
    }

    /// Tells the backend that draws have no depth surface from now on.
    pub(super) fn hw_unbind_depth(&mut self) {
        if !self.hw.depth_bound {
            return;
        }
        self.hw.depth_bound = false;
        if self.backend.is_some() {
            self.hw.pending.push_back(Pending::Depth {
                target: None,
                upload: None,
                fill: None,
            });
        }
    }

    /// Queues one draw for the backend. Its vertices are shaded, clipped and culled (as the
    /// software rasteriser's setup does) and its fragment program is written on a worker
    /// thread; the backend gets the draws in the order they were issued.
    /// Whether a draw of this many vertices is for the backend to shade
    /// (`KITSUNE_HOST_VERTICES` sets the fewest; 0 for none).
    pub(super) fn hw_shades_vertices(&mut self, vertices: usize) -> bool {
        let backend = &self.backend;
        let least = *self.hw.host_least.get_or_insert_with(|| {
            if !backend.as_ref().is_some_and(|b| b.shades_vertices()) {
                return usize::MAX;
            }
            match crate::debug_env!("KITSUNE_HOST_VERTICES").map(str::parse) {
                Some(Ok(0)) => usize::MAX,
                Some(Ok(least)) => least,
                _ => HOST_LEAST,
            }
        });
        vertices >= least
    }

    pub(super) fn hw_draw(&mut self, job: GeometryJob, unit_addrs: [u32; 3]) {
        let st = &job.state;
        let sources = [0, 1, 2].map(|u| match &st.units[u] {
            Some((texture, _)) if st.uses_tex[u] => self.texture_source(texture, unit_addrs[u]),
            _ => Source::Decoded,
        });
        let dm = st.depth_ctl;
        if st.color_write && (dm >> 8) & 0xF != 0 {
            self.hw.color_dirty = true;
        }
        if (dm & 1 != 0 && dm & (1 << 12) != 0 && st.depth_write)
            || st.stencil.is_some_and(|s| s.write_mask != 0)
        {
            self.hw.depth_dirty = true;
        }
        let workers = self.hw.workers.get_or_insert_with(Workers::spawn);
        // A draw of many vertices (a character's model) is shaded in parts, so that every
        // thread can take one; the task that assembles the draw comes after them in the queue
        // and so only ever waits for parts that are already being worked on.
        let mut job = job;
        // A draw with little to do (one the backend shades, or a few vertices) is prepared
        // here: waking a thread for it costs more than the work, and the thread woken sits on
        // a slow core.
        let here = job.host.is_some() || job.inputs.len() <= here_most();
        if job.host.is_none() && job.inputs.len() >= 2 * SHADE_PART {
            for start in (0..job.inputs.len()).step_by(SHADE_PART) {
                let range = start..(start + SHADE_PART).min(job.inputs.len());
                let (shader, inputs) = (job.shader.clone(), job.inputs.clone());
                let native = job.native.clone();
                let (sender, part) = mpsc::channel();
                let vertices = range.clone();
                workers.send(
                    true,
                    Box::new(move || {
                        let shaded = super::timed(4, || {
                            super::shade_vertices(&shader, native.as_deref(), &inputs[vertices])
                        });
                        let _ = sender.send(shaded);
                    }),
                );
                job.shading.push((range, part));
            }
        }
        let (sender, result) = mpsc::channel();
        let queue = workers.queue.clone();
        let programs = self.hw.programs.clone();
        let task: Task = Box::new(move || {
            // Whoever assembles the draw shades parts (its own or another draw's) for as long
            // as there are any, and sleeps only for parts other threads are in the middle of.
            job.gather(|part| {
                loop {
                    match part.try_recv() {
                        Ok(shaded) => return Some(shaded),
                        Err(mpsc::TryRecvError::Disconnected) => return None,
                        Err(mpsc::TryRecvError::Empty) => {
                            if !run_one(&queue, false) {
                                return part.recv().ok();
                            }
                        }
                    }
                }
            });
            // (Without a program the draw is dropped: the receiver sees the sender gone.)
            let Some((program, uniforms)) = fragment(&programs, &job.state) else {
                return;
            };
            if let Some(vertex) = job.host.take() {
                // Whether the draw is texel for pixel is seen on its first triangles, shaded
                // here: a draw that is (text, a panel) is so in all its quads. Without this
                // such a draw comes out blurred at its edges once the backend shades it.
                let smooth = |u: usize| {
                    job.state.uses_tex[u] && job.state.units[u].as_ref().is_some_and(|t| t.1.linear)
                };
                let exact = if (0..3).any(smooth) {
                    let tris = job.first_triangles();
                    let (vertices, _) = backend_vertices(&job.state, &tris);
                    super::recycle_triangles(tris);
                    texel_for_pixel(&job.state, &vertices)
                } else {
                    [false; 3]
                };
                let host = host_vertices(&mut job, vertex);
                let _ = sender.send(Shaded {
                    exact,
                    state: job.state,
                    triangles: (host.indices.len() / 3) as u64,
                    host: Some(host),
                    vertices: Vec::new(),
                    program,
                    uniforms,
                });
                return;
            }
            let tris = job.triangles();
            let (vertices, triangles) = backend_vertices(&job.state, &tris);
            super::recycle_triangles(tris);
            let exact = texel_for_pixel(&job.state, &vertices);
            let _ = sender.send(Shaded {
                exact,
                host: None,
                state: job.state,
                vertices,
                triangles,
                program,
                uniforms,
            });
        });
        if here {
            task();
        } else {
            workers.send(false, task);
        }
        self.hw.pending.push_back(Pending::Draw { result, sources });
        // Hand over what is ready, and do not let the queue grow without bound.
        let wait = self.hw.pending.len() > 512;
        self.hw_drain(wait);
    }

    /// Hands queued draws to the backend, oldest first: all of them when `wait` is set,
    /// otherwise those whose vertices are ready.
    pub(super) fn hw_drain(&mut self, wait: bool) {
        while let Some(front) = self.hw.pending.front() {
            let shaded = match front {
                Pending::Draw { result, .. } => match result.try_recv() {
                    Ok(shaded) => Some(shaded),
                    Err(mpsc::TryRecvError::Disconnected) => None,
                    Err(mpsc::TryRecvError::Empty) if !wait => return,
                    Err(mpsc::TryRecvError::Empty) => {
                        // Not shaded yet. Shade whatever still waits for a thread (this draw
                        // or a later one) here; only when every task is taken, sleep until
                        // this draw's worker is done.
                        if self.hw.workers.as_ref().is_some_and(Workers::help) {
                            continue;
                        }
                        result.recv().ok()
                    }
                },
                _ => None,
            };
            match self.hw.pending.pop_front() {
                Some(Pending::Draw { sources, .. }) => {
                    if let Some(shaded) = shaded {
                        self.hw_submit(&shaded, sources);
                    }
                }
                Some(Pending::Color {
                    addr,
                    width,
                    height,
                    upload,
                    fill,
                }) => {
                    if let Some(backend) = self.backend.as_mut() {
                        match fill {
                            Some(pixel) => backend.bind_color_filled(addr, width, height, pixel),
                            None => backend.bind_color(addr, width, height, upload.as_deref()),
                        }
                    }
                }
                Some(Pending::Depth {
                    target,
                    upload,
                    fill,
                }) => {
                    if let Some(backend) = self.backend.as_mut() {
                        match (target, fill) {
                            (Some((addr, width, height)), Some(value)) => {
                                backend.bind_depth_filled(addr, width, height, value);
                            }
                            _ => backend.bind_depth(target, upload.as_deref()),
                        }
                    }
                }
                Some(Pending::Keep {
                    key,
                    source,
                    surface: (addr, width, height),
                }) => {
                    if let Some(backend) = self.backend.as_mut() {
                        backend.keep_screen(key, &source);
                        backend.snapshot_color(key, addr, width, height);
                    }
                }
                Some(Pending::Show { bottom, key }) => {
                    if let Some(backend) = self.backend.as_mut() {
                        backend.show_screen(bottom, key);
                    }
                }
                None => return,
            }
        }
    }

    /// Describes the fragment pipeline of a shaded draw and sends it to the backend.
    fn hw_submit(&mut self, shaded: &Shaded, sources: [Source; 3]) {
        let st = &shaded.state;
        self.stats.triangles += shaded.triangles;
        if shaded.vertices.is_empty() && shaded.host.is_none() {
            return;
        }
        let program = &shaded.program;
        let dm = st.depth_ctl;
        let mask = (dm >> 8) & 0xF;
        let color_mask = [0, 1, 2, 3].map(|c| st.color_write && mask & (1 << c) != 0);
        let depth_write = dm & 1 != 0 && dm & (1 << 12) != 0 && st.depth_write;
        let (sx0, sy0, sx1, sy1) = st.scissor;
        let (sx0, sy0) = (sx0.clamp(0, st.tw), sy0.clamp(0, st.th));
        let (sx1, sy1) = (sx1.clamp(sx0, st.tw), sy1.clamp(sy0, st.th));
        let func = st.blend_func;
        // At the console's own size the filter already returns each texel unchanged.
        let enlarged = self.backend.as_ref().is_some_and(|b| b.scale() > 1);
        // The viewport and the depth range as factors of the position (`push_triangle` has the
        // same sums, a vertex at a time).
        let (tw, th) = (st.tw as f32, st.th as f32);
        let place = [
            2.0 * st.half_w / tw,
            2.0 * (st.vp_x + st.half_w) / tw - 1.0,
            -2.0 * st.half_h / th,
            1.0 - 2.0 * (st.vp_y + st.half_h) / th,
        ];
        let depth = match (dm & 1 != 0, st.transform) {
            (false, _) => [0.0, 0.0],
            (true, true) => [st.scale, st.offset],
            (true, false) => [-1.0, 0.0],
        };
        // Which way a triangle goes round is asked on the window, where the viewport may have
        // turned it over.
        let turned = (st.half_w < 0.0) != (st.half_h < 0.0);
        let draw = Draw {
            host: shaded.host.as_ref().map(|h| HostVertices {
                program: &h.program,
                constants: &h.constants,
                bools: h.bools,
                place,
                depth: [depth[0], depth[1], f32::from(u8::from(st.w_buffer))],
                inputs: match &h.stored {
                    Some((bytes, inputs)) => HostInputs::Bytes(bytes, inputs),
                    None => HostInputs::Floats(&h.inputs),
                },
                indices: &h.indices,
                cull_clockwise: match st.cull {
                    1 => Some(!turned),
                    2 => Some(turned),
                    _ => None,
                },
                same_side: st.lighting.is_some(),
            }),
            program,
            uniforms: &shaded.uniforms,
            fog_table: st.fog_lut.as_deref(),
            lighting_tables: st
                .lighting
                .as_ref()
                .filter(|_| st.uses_light)
                .map(|l| l.tables()),
            vertices: &shaded.vertices,
            textures: [0, 1, 2].map(|u| {
                st.units[u]
                    .as_ref()
                    .filter(|_| st.uses_tex[u])
                    .map(|(t, s)| {
                        let source = match sources[u] {
                            Source::Decoded => TextureSource::Decoded(t),
                            Source::Color(addr) => TextureSource::Color(addr),
                            Source::Depth(addr) => TextureSource::Depth(addr),
                        };
                        // Drawn texel for pixel, the console's bilinear filter changes
                        // nothing; on a larger surface it would smear every texel over its
                        // neighbours (a one-pixel stroke of text turns grey). Without the
                        // filter each texel fills the fragments of its console pixel.
                        let mut sampler = *s;
                        if enlarged
                            && shaded.exact[u]
                            && matches!(source, TextureSource::Decoded(_))
                        {
                            sampler.linear = false;
                        }
                        (source, sampler)
                    })
            }),
            // Window y counts from the bottom of the target and memory row 0 is its top, the
            // row the backend puts first.
            scissor: [sx0, st.th - sy1, sx1 - sx0, sy1 - sy0],
            depth_test: (dm & 1 != 0).then_some((dm >> 4) & 7),
            depth_write,
            stencil: st.stencil.map(|s| StencilState {
                func: s.func,
                reference: s.reference,
                mask: s.mask,
                write_mask: s.write_mask,
                ops: s.ops,
            }),
            color_mask,
            blend: if st.blend {
                Some(BlendState {
                    equations: [func & 7, (func >> 8) & 7],
                    factors: [
                        (func >> 16) & 0xF,
                        (func >> 20) & 0xF,
                        (func >> 24) & 0xF,
                        (func >> 28) & 0xF,
                    ],
                    color: st.blend_color,
                })
            } else {
                logic_as_blend(st.logic)
                    .1
                    .map(|[source, there]| BlendState {
                        equations: [0, 0],
                        factors: [source, there, source, there],
                        color: [0.0; 4],
                    })
            },
        };
        if let Some(backend) = self.backend.as_mut() {
            let drawing = std::time::Instant::now();
            backend.draw(&draw);
            super::spent(super::BACKEND_DRAW, drawing);
        }
    }

    /// What the display transfer `t` does in the backend's terms, when it has the usual shape
    /// and its source is a backend surface that is in step with memory.
    fn transfer_shape(&self, mem: &AddressSpace, t: &DisplayTransfer) -> Option<Shape> {
        let f = t.flags;
        let (in_w, in_h) = ((t.in_dim & 0xFFFF) as usize, (t.in_dim >> 16) as usize);
        let (out_w, out_h) = ((t.out_dim & 0xFFFF) as usize, (t.out_dim >> 16) as usize);
        let (sx, sy) = match (f >> 24) & 3 {
            0 => (1, 1),
            1 => (2, 1),
            2 => (2, 2),
            _ => return None,
        };
        let (out_w, out_h) = (out_w / sx, out_h / sy);
        let in_fmt = format::PixelFormat::from_id((f >> 8) & 7)?;
        let out_fmt = format::PixelFormat::from_id((f >> 12) & 7)?;
        // Only the usual shape: a tiled source read from its first row into a linear screen.
        if f & ((1 << 1) | (1 << 5) | (1 << 16)) != 0 || out_w == 0 || out_h == 0 {
            return None;
        }
        let phys = virt_to_phys(t.src)?;
        // The source may start some rows into a target (a screen drawn at the end of a taller
        // buffer), whole tiles down.
        let (base, (width, height, bpp, hash)) = self
            .hw
            .color
            .iter()
            .map(|(&addr, &known)| (addr, known))
            .find(|&(addr, (w, h, bpp, _))| {
                phys >= addr && ((phys - addr) as usize) < w * h * bpp
            })?;
        let offset = (phys - base) as usize;
        let first_row = offset / (width * bpp);
        if !offset.is_multiple_of(width * bpp * 8) || width != in_w || bpp != in_fmt.bytes() {
            return None;
        }
        if out_w * sx > in_w || out_h * sy > in_h || first_row + out_h * sy > height {
            return None;
        }
        let virt = super::phys_to_virt(base)?;
        let in_step = hash_memory(mem, virt, width * height * bpp) == Some(hash);
        if !in_step {
            return None;
        }
        Some(Shape {
            source: ScreenSource {
                addr: base,
                target_width: width,
                target_height: height,
                first_row,
                width: out_w,
                rows: out_h,
                shrink: (sx, sy),
                flip: f & 1 != 0,
            },
            target: Target {
                addr: base,
                width,
                height,
                format: in_fmt,
            },
            len: out_w * out_h * out_fmt.bytes(),
            out: (out_w, out_h),
        })
    }

    /// Leaves the display transfer `t` for later, if it can be: the backend keeps the screen
    /// and a snapshot of the source, in the transfer's turn among the queued draws, and memory
    /// gets the output when something needs it. Returns whether it did; if not, nothing
    /// changed and the transfer has to run now.
    pub fn transfer_late(&mut self, mem: &mut AddressSpace, t: &DisplayTransfer) -> bool {
        if !self.backend.as_ref().is_some_and(|b| b.defers_transfers())
            || crate::debug_env!("KITSUNE_FORCE_TRANSFER_SRC").is_some()
            || self.flush(mem).is_err()
        {
            return false;
        }
        let Some(shape) = self.transfer_shape(mem, t) else {
            return false;
        };
        let Some(dst) = virt_to_phys(t.dst) else {
            return false;
        };
        let target = &shape.target;
        // The source as memory would have it is what was drawn, only if something was drawn;
        // and the software transfer must be able to run later on what the snapshot gives.
        if self.hw.late_color.get(&target.addr) != Some(target)
            || !target.width.is_multiple_of(8)
            || !target.height.is_multiple_of(8)
            || !(t.in_dim >> 16).is_multiple_of(8)
            || overlap((dst, shape.len), (target.addr, target.len()))
        {
            return false;
        }
        // An earlier transfer to the same place is written over whole: it need never run.
        let earlier = self
            .hw
            .late_screens
            .remove(&dst)
            .filter(|earlier| earlier.len > shape.len);
        if let Some(earlier) = earlier {
            self.hw.late_screens.insert(dst, earlier);
            return false;
        }
        if self.hw_late_elsewhere(dst, shape.len, None, None) {
            return false;
        }
        let Ok(held) = mem.read_bytes(t.dst, shape.len) else {
            return false;
        };
        let scale = self.backend.as_ref().map_or(1, |b| b.scale());
        self.hw.pending.push_back(Pending::Keep {
            key: t.dst,
            source: shape.source,
            surface: (target.addr, target.width, target.height),
        });
        self.hw.screens.insert(
            t.dst,
            ScaledScreen {
                // Memory keeps what it holds until the transfer runs.
                hash: hash_bytes(&held),
                len: shape.len,
                image: None,
                size: (shape.out.1 * scale, shape.out.0 * scale),
            },
        );
        self.hw.late_screens.insert(
            dst,
            LateScreen {
                transfer: *t,
                len: shape.len,
                source: shape.target,
            },
        );
        self.hw_drain(false);
        true
    }

    /// Hands the backend whatever queued work is ready, without waiting.
    pub fn pump(&mut self) {
        self.hw_drain(false);
    }

    /// Hands the backend all queued work, waiting for it. For when there is time to spare.
    pub fn finish(&mut self) {
        self.hw_drain(true);
    }

    /// After a display transfer has run in memory: if its source is a backend surface that is in
    /// step with memory, keeps the surface's full-size image for the screen the transfer wrote.
    pub fn transfer_scaled(&mut self, mem: &AddressSpace, t: &DisplayTransfer) {
        self.hw_drain(true);
        self.hw.screens.remove(&t.dst);
        let Some(shape) = self.transfer_shape(mem, t) else {
            return;
        };
        let Some(backend) = self.backend.as_mut() else {
            return;
        };
        let scale = backend.scale();
        let f = t.flags;
        let (out_w, out_h) = shape.out;
        let (sx, sy) = shape.source.shrink;
        let (base, width, height) = (shape.target.addr, shape.target.width, shape.target.height);
        let first_row = shape.source.first_row;
        let source = shape.source;
        let len = shape.len;
        let Ok(written) = mem.read_bytes(t.dst, len) else {
            return;
        };
        let (big_w, big_h) = (out_w * scale, out_h * scale);
        if backend.keep_screen(t.dst, &source) {
            self.hw.screens.insert(
                t.dst,
                ScaledScreen {
                    hash: hash_bytes(&written),
                    len,
                    image: None,
                    size: (big_h, big_w),
                },
            );
            return;
        }
        let Some(src) = backend.read_color_scaled(base, width, height, first_row, out_h * sy)
        else {
            return;
        };
        let src_w = width * scale;
        let image = if sx == 1 && sy == 1 {
            upright(&src, src_w, big_w, big_h, f & 1 != 0)
        } else {
            // A transfer that shrinks averages blocks of the surface first.
            let mut rgba = vec![0u8; big_w * big_h * 4];
            for (y, row) in rgba.chunks_exact_mut(big_w * 4).enumerate() {
                for (x, px) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                    let mut acc = [0u32; 4];
                    for dy in 0..sy {
                        for dx in 0..sx {
                            let at = ((y * sy + dy) * src_w + x * sx + dx) * 4;
                            for (a, c) in acc.iter_mut().zip(&src[at..at + 4]) {
                                *a += u32::from(*c);
                            }
                        }
                    }
                    *px = acc.map(|a| (a / (sx * sy) as u32) as u8);
                }
            }
            upright(&rgba, big_w, big_w, big_h, f & 1 != 0)
        };
        self.hw.screens.insert(
            t.dst,
            ScaledScreen {
                hash: hash_bytes(&written),
                len,
                size: (image.width, image.height),
                image: Some(image),
            },
        );
    }

    /// Whether the screen whose framebuffer is at `address` is held larger than the console
    /// shows it and the framebuffer still holds what the transfer that made it wrote.
    fn holds_screen(
        &self,
        mem: &AddressSpace,
        address: u32,
        width: usize,
        stride: u32,
        format: PixelFormat,
    ) -> bool {
        let (Some(backend), Some(screen)) = (self.backend.as_ref(), self.hw.screens.get(&address))
        else {
            return false;
        };
        let scale = backend.scale();
        let bpp = format.bytes();
        stride as usize == SCREEN_HEIGHT * bpp
            && screen.len == width * SCREEN_HEIGHT * bpp
            && screen.size == (width * scale, SCREEN_HEIGHT * scale)
            && hash_memory(mem, address, screen.len) == Some(screen.hash)
    }

    /// The screen whose framebuffer is at `address` (`width` by 240 pixels at the console's
    /// size), larger than the console shows it, when a display transfer took it from a backend
    /// surface and the framebuffer still holds what that transfer wrote.
    pub fn scaled_screen(
        &mut self,
        mem: &AddressSpace,
        address: u32,
        width: usize,
        stride: u32,
        format: PixelFormat,
    ) -> Option<Image> {
        if !self.holds_screen(mem, address, width, stride, format) {
            return None;
        }
        if let Some(image) = &self.hw.screens.get(&address)?.image {
            return Some(image.clone());
        }
        self.hw_drain(true);
        self.backend.as_mut()?.read_screen(address)
    }

    /// Puts that same screen (see [`Pica::scaled_screen`]) on the backend's display of the
    /// upper or the `bottom` screen, without bringing it to memory. Returns whether it is on
    /// display.
    pub fn show_scaled_screen(
        &mut self,
        mem: &AddressSpace,
        address: u32,
        width: usize,
        stride: u32,
        format: PixelFormat,
        bottom: bool,
    ) -> bool {
        if !self.holds_screen(mem, address, width, stride, format) {
            return false;
        }
        let (Some(backend), Some(screen)) = (self.backend.as_mut(), self.hw.screens.get(&address))
        else {
            return false;
        };
        if let Some(image) = &screen.image {
            return backend.show_image(bottom, image);
        }
        if !backend.has_display(bottom) {
            return false;
        }
        // In its turn: the transfer that makes this screen may still be queued. Two screens
        // waiting to be shown is as far behind as the display is allowed to fall.
        let waiting = self
            .hw
            .pending
            .iter()
            .filter(|p| matches!(p, Pending::Show { .. }))
            .count();
        self.hw.pending.push_back(Pending::Show {
            bottom,
            key: address,
        });
        self.hw_drain(waiting >= 2);
        true
    }

    /// Puts an image decoded from memory on the backend's display of a screen, if it has one.
    pub fn show_image(&mut self, bottom: bool, image: &Image) -> bool {
        self.backend
            .as_mut()
            .is_some_and(|backend| backend.show_image(bottom, image))
    }
}

/// Turns what a display transfer writes into an upright image. The source holds the transfer's
/// output rows (`rows` of them, `width` pixels each, `src_width` pixels apart; taken in reverse
/// order when the transfer flips). Framebuffer memory is column-major with the bottom pixel of
/// each column first, so each of those rows is one screen column.
fn upright(src: &[u8], src_width: usize, width: usize, rows: usize, flip: bool) -> Image {
    let (w, h) = (rows, width);
    let mut rgba = vec![0u8; w * h * 4];
    // A band of columns at a time: the band's source rows are read side by side and the image
    // rows are written in order, which keeps both within the processor's caches.
    const BAND: usize = 32;
    for x0 in (0..w).step_by(BAND) {
        let x1 = (x0 + BAND).min(w);
        for (y, line) in rgba.chunks_exact_mut(w * 4).enumerate() {
            let column = h - 1 - y;
            for (x, px) in line.as_chunks_mut::<4>().0[x0..x1].iter_mut().enumerate() {
                let x = x0 + x;
                let row = if flip { rows - 1 - x } else { x };
                let at = (row * src_width + column) * 4;
                *px = [src[at], src[at + 1], src[at + 2], 255];
            }
        }
    }
    Image {
        width: w,
        height: h,
        rgba,
    }
}

/// The vertices of a draw for a backend that shades them: the registers `program` reads of
/// each distinct vertex, and the draw's triangles as positions among those.
fn host_vertices(job: &mut GeometryJob, program: Arc<VertexProgram>) -> HostShaded {
    let mut inputs = Vec::new();
    let (stored, drawn) = match job.raw.take() {
        Some(raw) => {
            // Per register, as when the registers are filled here: an attribute of the
            // buffers over a fixed one, the later over the earlier, and zero without any.
            let places = program
                .inputs
                .iter()
                .map(|&reg| {
                    let stored = raw
                        .attributes
                        .iter()
                        .rev()
                        .find(|a| a.register == reg.into());
                    let fixed = raw.fixed.iter().rev().find(|f| f.0 == usize::from(reg));
                    match (stored, fixed) {
                        (Some(a), _) => HostInput::Stored {
                            offset: a.offset,
                            stride: a.buffer,
                            kind: [
                                HostNumber::I8,
                                HostNumber::U8,
                                HostNumber::I16,
                                HostNumber::F32,
                            ][a.ty as usize & 3],
                            count: a.count as u8,
                        },
                        (None, Some(&(_, value))) => HostInput::Fixed(value),
                        (None, None) => HostInput::Fixed([0.0; 4]),
                    }
                })
                .collect();
            (Some((raw.bytes, places)), raw.indices)
        }
        None => {
            inputs.reserve(job.inputs.len() * program.inputs.len() * 4);
            for vertex in job.inputs.iter() {
                for &reg in &program.inputs {
                    inputs.extend_from_slice(&vertex[reg as usize]);
                }
            }
            (None, job.order.iter().map(|&i| i as u32).collect())
        }
    };
    let order = |i: usize| drawn[i];
    let n = drawn.len();
    let mut indices = Vec::with_capacity(3 * n);
    match job.mode {
        1 => {
            for i in 2..n {
                let (a, b) = if i % 2 == 0 {
                    (i - 2, i - 1)
                } else {
                    (i - 1, i - 2)
                };
                indices.extend([order(a), order(b), order(i)]);
            }
        }
        2 => {
            for i in 2..n {
                indices.extend([order(0), order(i - 1), order(i)]);
            }
        }
        _ => {
            for i in (2..n).step_by(3) {
                indices.extend([order(i - 2), order(i - 1), order(i)]);
            }
        }
    }
    HostShaded {
        program,
        constants: Box::new(job.shader.float_uniforms),
        bools: job.shader.bool_uniforms,
        inputs,
        stored,
        indices,
    }
}

/// The triangles of a draw as backend vertices: clipped against the near and far planes and
/// culled. Also returns how many triangles are left.
fn backend_vertices(st: &DrawState, tris: &[[Vertex; 3]]) -> (Vec<f32>, u64) {
    let mut vertices = Vec::with_capacity(tris.len() * 3 * VERTEX_FLOATS);
    let mut count = 0u64;
    for tri in tris {
        if tri
            .iter()
            .all(|v| v.pos[2] <= 0.0 && v.pos[2] + v.pos[3] >= 0.0)
        {
            count += u64::from(push_triangle(st, tri, &mut vertices));
            continue;
        }
        let mut poly: Vec<Vertex> = tri.to_vec();
        for plane in 0..2 {
            poly = clip(&poly, plane);
            if poly.len() < 3 {
                break;
            }
        }
        if poly.len() < 3 {
            continue;
        }
        for i in 1..poly.len() - 1 {
            count += u64::from(push_triangle(
                st,
                &[poly[0], poly[i], poly[i + 1]],
                &mut vertices,
            ));
        }
    }
    (vertices, count)
}

/// Which texture units a draw shows texel for pixel: no perspective, one texel to one pixel
/// along the screen's axes, and pixel centres on texel centres. That is how games draw
/// pixel-exact images (text they wrote into a texture, small symbols), and on the console a
/// bilinear filter then returns each texel unchanged.
fn texel_for_pixel(st: &DrawState, vertices: &[f32]) -> [bool; 3] {
    /// How far a scale may be from one, and a centre from a centre (in texels).
    const SLACK: f32 = 0.02;
    /// Triangles looked at: such draws are a handful of quads.
    const LOOKED_AT: usize = 64;
    let mut exact = [false; 3];
    let Some(w) = vertices.get(3).copied() else {
        return exact;
    };
    if vertices
        .as_chunks::<VERTEX_FLOATS>()
        .0
        .iter()
        .any(|v| (v[3] - w).abs() > w.abs() * 1e-6)
    {
        return exact;
    }
    for (unit, flag) in exact.iter_mut().enumerate() {
        let Some((texture, sampler)) = st.units[unit].as_ref().filter(|_| st.uses_tex[unit]) else {
            continue;
        };
        // Where the unit's coordinates are in a vertex (after the position and the colour).
        let at = match unit {
            0 if st.tex0_projected => continue,
            0 => 8,
            1 => 11,
            _ if st.tex2_uses_tc1 => 11,
            _ => 13,
        };
        if !sampler.linear {
            continue;
        }
        let size = [texture.width as f32, texture.height as f32];
        let half = [st.tw as f32 / 2.0, st.th as f32 / 2.0];
        *flag = vertices
            .as_chunks::<{ 3 * VERTEX_FLOATS }>()
            .0
            .iter()
            .take(LOOKED_AT)
            .all(|tri| {
                // Pixel position and texel position of the three corners.
                let corner = |i: usize| {
                    let v = &tri[i * VERTEX_FLOATS..];
                    (
                        [v[0] / v[3] * half[0], v[1] / v[3] * half[1]],
                        [v[at] * size[0], v[at + 1] * size[1]],
                    )
                };
                let (p0, t0) = corner(0);
                let (p1, t1) = corner(1);
                let (p2, t2) = corner(2);
                let (ax, ay, bx, by) = (p1[0] - p0[0], p1[1] - p0[1], p2[0] - p0[0], p2[1] - p0[1]);
                let det = ax * by - ay * bx;
                if det.abs() < 1e-6 {
                    return false;
                }
                (0..2).all(|axis| {
                    // Texels moved per pixel along each screen axis: one along one of them
                    // (either way) and none along the other.
                    let (da, db) = (t1[axis] - t0[axis], t2[axis] - t0[axis]);
                    let per_x = (da * by - db * ay) / det;
                    let per_y = (db * ax - da * bx) / det;
                    let (major, minor) =
                        (per_x.abs().max(per_y.abs()), per_x.abs().min(per_y.abs()));
                    // The texel coordinate at the centre of the pixel nearest the corner.
                    let centre = [p0[0].floor() + 0.5, p0[1].floor() + 0.5];
                    let texel =
                        t0[axis] + per_x * (centre[0] - p0[0]) + per_y * (centre[1] - p0[1]);
                    (major - 1.0).abs() <= SLACK
                        && minor <= SLACK
                        && (texel.rem_euclid(1.0) - 0.5).abs() <= SLACK
                })
            });
    }
    exact
}

/// Appends one triangle to `out` unless it is degenerate, behind the eye or culled. Returns
/// whether it was kept.
fn push_triangle(st: &DrawState, tri: &[Vertex; 3], out: &mut Vec<f32>) -> bool {
    let mut screen = [[0.0f32; 2]; 3];
    let mut pos = [[0.0f32; 4]; 3];
    for (i, v) in tri.iter().enumerate() {
        let w = v.pos[3];
        if w <= 0.0 {
            return false;
        }
        let (nx, ny, nz) = (v.pos[0] / w, v.pos[1] / w, v.pos[2] / w);
        let mut depth = if st.transform {
            st.scale * nz + st.offset
        } else {
            -nz
        };
        if st.w_buffer {
            depth *= w;
        }
        if st.depth_ctl & 1 == 0 {
            depth = 0.0;
        }
        let (sx, sy) = (
            st.vp_x + st.half_w * (nx + 1.0),
            st.vp_y + st.half_h * (ny + 1.0),
        );
        screen[i] = [sx, sy];
        pos[i] = [
            (2.0 * sx / st.tw as f32 - 1.0) * w,
            (1.0 - 2.0 * sy / st.th as f32) * w,
            (2.0 * depth - 1.0) * w,
            w,
        ];
    }
    // The facing is decided as the software rasteriser decides it: on positions snapped to
    // sixteenths of a pixel.
    let fixed =
        screen.map(|p| p.map(|c| (c * SUBPIXEL as f32).round().clamp(-2.0e8, 2.0e8) as i64));
    let [f0, f1, f2] = fixed;
    let area2 = (f1[0] - f0[0]) * (f2[1] - f0[1]) - (f2[0] - f0[0]) * (f1[1] - f0[1]);
    match (area2, st.cull) {
        (0, _) => return false,
        (a, 1) if a > 0 => return false,
        (a, 2) if a < 0 => return false,
        _ => {}
    }
    let mut attrs = [tri[0].attr, tri[1].attr, tri[2].attr];
    if st.lighting.is_some() {
        // A quaternion and its negative are the same rotation: bring the three to the same side
        // so interpolating between them does not pass through zero.
        let [first, rest @ ..] = &mut attrs;
        for other in rest {
            let dot: f32 = (11..15).map(|k| first[k] * other[k]).sum();
            if dot < 0.0 {
                for q in &mut other[11..15] {
                    *q = -*q;
                }
            }
        }
    }
    for (p, a) in pos.iter().zip(&attrs) {
        out.extend_from_slice(p);
        out.extend_from_slice(a);
    }
    true
}

/// Component selection of a combiner colour operand.
fn swizzle(sel: [u8; 3]) -> String {
    sel.iter()
        .map(|&c| ['r', 'g', 'b', 'a'][c as usize])
        .collect()
}

/// A combiner function over GLSL expressions `a`, `b` and `c` (of any one type).
fn combine(func: u8, zero_five: &str) -> String {
    match func {
        1 => "a * b".into(),
        2 => "a + b".into(),
        3 => format!("a + b - {zero_five}"),
        4 => "a * c + b * (1.0 - c)".into(),
        5 => "a - b".into(),
        8 => "a * b + c".into(),
        9 => "min(a + b, 1.0) * c".into(),
        _ => "a".into(),
    }
}

/// A logic operation as what a graphics card without them can do: what the fragment program
/// gives (0 the colour, 1 zero, 2 one, 3 one minus the colour) and the blend factors of that
/// and of the colour there, if it blends. Sums and products of colours stand for the
/// operations on their bits: the same wherever a channel of the colour drawn is all zeros or
/// all ones, which is what masks are, and close elsewhere. Two of the sixteen cannot be
/// written so (not-and, and or-with-the-inverse) and are drawn as a copy.
fn logic_as_blend(op: u8) -> (u32, Option<[u32; 2]>) {
    // Factors: 0 zero, 1 one, 3 one minus the source, 4 the destination, 5 one minus it.
    match op & 0xF {
        0 => (1, None),
        1 => (0, Some([4, 0])),
        2 => (0, Some([5, 0])),
        4 => (2, None),
        5 => (3, None),
        7 => (2, Some([5, 0])),
        9 => (0, Some([5, 1])),
        10 => (3, Some([5, 0])),
        11 => (0, Some([5, 3])),
        12 => (3, Some([5, 3])),
        13 => (0, Some([0, 3])),
        15 => (3, Some([5, 1])),
        _ => (0, None),
    }
}

/// How many of its inputs a combiner function reads, as [`combine`] writes it.
fn inputs_read(func: u8) -> usize {
    match func {
        1..=3 | 5..=7 => 2,
        4 | 8 | 9 => 3,
        _ => 1,
    }
}

/// The combiner stages of a draw with what does not show taken to one form: the inputs a
/// stage's functions do not read, the alpha function under a dot product that gives the alpha
/// too, a scale that is not applied, and a copy to the buffer that no later stage reads. Games
/// leave whatever was there in those, so draws that come out the same would otherwise each get
/// a program of their own, compiled when first seen (a hitch) and switched to when drawn.
fn plain_stages(program: &[super::CStage]) -> Vec<super::CStage> {
    let mut stages = program.to_vec();
    let mut buffer_read = false;
    for cfg in stages.iter_mut().rev() {
        if cfg.f_rgb == 7 {
            cfg.f_alpha = 0;
        }
        let (rgb, alpha) = (inputs_read(cfg.f_rgb), inputs_read(cfg.f_alpha));
        for i in 0..3 {
            if i >= rgb {
                (cfg.rgb_slot[i], cfg.rgb_sel[i]) = (4, [0, 1, 2]);
                cfg.sign[i][0] = 1.0;
            }
            if i >= alpha || cfg.f_rgb == 7 {
                (cfg.a_slot[i], cfg.a_sel[i]) = (4, 3);
                cfg.sign[i][3] = 1.0;
            }
        }
        if !cfg.clamp {
            cfg.scale = [1.0; 4];
        }
        // (The last stage's copy is read by none; an earlier one's by those two on or later,
        // and to keep it for the very next costs nothing.)
        cfg.buffer_rgb &= buffer_read;
        cfg.buffer_alpha &= buffer_read;
        buffer_read |= cfg.rgb_slot.contains(&5) || cfg.a_slot.contains(&5);
    }
    stages
}

/// Writes the fragment program of a draw: its GLSL source and the values of its `u` array.
/// Everything that is structure (which stages, sources, functions, tests) is in the source;
/// colours and other numbers are uniforms, so draws that differ only in those share a program.
#[cfg(test)]
fn fragment_program(st: &DrawState) -> (String, Vec<[f32; 4]>) {
    let (_, u, source) = fragment_code(st, true);
    (source.unwrap_or_default(), u)
}

/// The texture coordinates of `unit` in a fragment program, before the flip.
fn unit_coords(st: &DrawState, unit: usize) -> &'static str {
    match unit {
        0 if st.tex0_projected => "(v_tc0.z != 0.0 ? v_tc0.xy / v_tc0.z : v_tc0.xy)",
        0 => "v_tc0.xy",
        1 => "v_tc12.xy",
        _ if st.tex2_uses_tc1 => "v_tc12.xy",
        _ => "v_tc12.zw",
    }
}

/// The fragment program of a draw (see [`fragment_program`]): the key of its source, the
/// values of its `u` array and, if `written`, the source. Two draws with the same key have
/// the same source, so one already written need not be written again.
pub(super) fn fragment_code(
    st: &DrawState,
    written: bool,
) -> ((u64, u64), Vec<[f32; 4]>, Option<String>) {
    let mut u: Vec<[f32; 4]> = Vec::with_capacity(16);
    let mut w = Glsl::new(written);
    // Slots, as the software combiner numbers them: 0 vertex colour, 1-3 textures, 4 zero,
    // 5 the combiner buffer, 6 the stage's constant, 7 the previous stage, 8-9 lighting.
    w.write(|s| s.push_str("    vec4 s0 = v_color;\n    vec4 s4 = vec4(0.0);\n"));
    w.note(u32::from(st.tex0_projected) | u32::from(st.tex2_uses_tc1) << 1);
    for unit in 0..3 {
        let Some((_, sampler)) = st.units[unit].as_ref().filter(|_| st.combines_tex[unit]) else {
            w.note(0);
            w.write(|s| {
                let _ = writeln!(s, "    vec4 s{} = vec4(0.0);", unit + 1);
            });
            continue;
        };
        // Outside a unit clamped to its border, the border colour (OpenGL ES has no such
        // wrap mode, so the program does it everywhere).
        let border = [sampler.wrap_s, sampler.wrap_t]
            .map(|wrap| wrap == crate::texture::Wrap::ClampToBorder);
        w.note(1 | u32::from(border[0]) << 1 | u32::from(border[1]) << 2);
        if border != [false; 2] {
            u.push(sampler.border.map(|c| f32::from(c) / 255.0));
        }
        let at = u.len().wrapping_sub(1);
        w.write(|s| {
            let coords = unit_coords(st, unit);
            let _ = writeln!(
                s,
                "    vec2 c{unit} = {coords};\n    vec4 s{n} = texture(tex{unit}, vec2(c{unit}.x, 1.0 - c{unit}.y));",
                n = unit + 1
            );
            let outside: Vec<String> = border
                .iter()
                .zip(["x", "y"])
                .filter(|(clamped, _)| **clamped)
                .map(|(_, axis)| format!("c{unit}.{axis} < 0.0 || c{unit}.{axis} > 1.0"))
                .collect();
            if !outside.is_empty() {
                let _ = writeln!(
                    s,
                    "    if ({}) s{} = u[{at}];",
                    outside.join(" || "),
                    unit + 1,
                );
            }
        });
    }
    let lighting = st.lighting.as_ref().filter(|_| st.uses_light);
    match lighting {
        Some(lighting) => {
            w.note(1);
            let flipped = |c: &str| format!("vec2(({c}).x, 1.0 - ({c}).y)");
            let coords = [0, 1, 2].map(|unit| flipped(unit_coords(st, unit)));
            lighting.glsl(&mut u, [&coords[0], &coords[1], &coords[2]], &mut w);
        }
        None => {
            w.note(0);
            w.write(|s| s.push_str("    vec4 s8 = vec4(0.0);\n    vec4 s9 = vec4(0.0);\n"));
        }
    }
    u.push(st.buffer_color);
    let at = u.len() - 1;
    w.write(|s| {
        let _ = writeln!(
            s,
            "    vec4 s5 = u[{at}];\n    vec4 n5 = s5;\n    vec4 s7 = vec4(0.0);"
        );
    });
    let stages = plain_stages(&st.program);
    w.note(stages.len() as u32);
    for cfg in &stages {
        u.push(cfg.constant);
        let at = u.len() - 1;
        for i in 0..3 {
            let sel = cfg.rgb_sel[i];
            w.note(
                u32::from(cfg.rgb_slot[i])
                    | u32::from(sel[0]) << 8
                    | u32::from(sel[1]) << 12
                    | u32::from(sel[2]) << 16
                    | u32::from(cfg.sign[i][0] < 0.0) << 20
                    | u32::from(cfg.sign[i][3] < 0.0) << 21,
            );
            w.note(u32::from(cfg.a_slot[i]) | u32::from(cfg.a_sel[i]) << 8);
        }
        w.note(
            u32::from(cfg.f_rgb)
                | u32::from(cfg.f_alpha) << 8
                | u32::from(cfg.clamp) << 16
                | u32::from(cfg.buffer_rgb) << 17
                | u32::from(cfg.buffer_alpha) << 18,
        );
        w.note(cfg.scale[0].to_bits());
        w.note(cfg.scale[3].to_bits());
        w.write(|body| {
            let constant = format!("u[{at}]");
            let slot = |s: u8| {
                if s == 6 {
                    constant.clone()
                } else {
                    format!("s{s}")
                }
            };
            body.push_str("    {\n");
            for (i, name) in ["a", "b", "c"].iter().enumerate() {
                let invert = |expr: String, inverted: bool| {
                    if inverted {
                        format!("(1.0 - {expr})")
                    } else {
                        expr
                    }
                };
                let rgb = invert(
                    format!("{}.{}", slot(cfg.rgb_slot[i]), swizzle(cfg.rgb_sel[i])),
                    cfg.sign[i][0] < 0.0,
                );
                let alpha = invert(
                    format!(
                        "{}.{}",
                        slot(cfg.a_slot[i]),
                        ['r', 'g', 'b', 'a'][cfg.a_sel[i] as usize]
                    ),
                    cfg.sign[i][3] < 0.0,
                );
                let _ = writeln!(body, "        vec4 {name} = vec4({rgb}, {alpha});");
            }
            if (6..=7).contains(&cfg.f_rgb) {
                body.push_str(
                    "        float d = clamp(4.0 * dot(a.rgb - 0.5, b.rgb - 0.5), 0.0, 1.0);\n",
                );
                if cfg.f_rgb == 7 {
                    body.push_str("        vec4 o = vec4(d);\n");
                } else {
                    let _ = writeln!(
                        body,
                        "        vec4 o = vec4(vec3(d), ({}).a);",
                        combine(cfg.f_alpha, "0.5")
                    );
                }
            } else {
                let _ = writeln!(
                    body,
                    "        vec4 o = vec4(({}).rgb, ({}).a);",
                    combine(cfg.f_rgb, "0.5"),
                    combine(cfg.f_alpha, "0.5")
                );
            }
            if cfg.clamp {
                let _ = writeln!(
                    body,
                    "        o = clamp(clamp(o, 0.0, 1.0) * vec4(vec3({:?}), {:?}), 0.0, 1.0);",
                    cfg.scale[0], cfg.scale[3]
                );
            }
            // The buffer takes a stage's result one stage late (see `texenv`).
            body.push_str("        s7 = o;\n        s5 = n5;\n");
            if cfg.buffer_rgb {
                body.push_str("        n5.rgb = o.rgb;\n");
            }
            if cfg.buffer_alpha {
                body.push_str("        n5.a = o.a;\n");
            }
            body.push_str("    }\n");
        });
    }
    w.write(|s| s.push_str("    vec4 color = s7;\n"));
    // Whether there is fog, and of which kind, is a value and not text: a game turns fog on
    // for a scene while it draws, which its files do not tell. Linear fog first and the
    // table after it, as the software pipeline applies them.
    let flag = |on: bool| if on { 1.0 } else { 0.0 };
    u.push([
        st.fog_color[0],
        st.fog_color[1],
        st.fog_color[2],
        flag(st.fog_mode == 1),
    ]);
    u.push([
        st.fog_slope,
        st.fog_offset,
        flag(st.fog_zflip),
        flag(st.fog_lut.is_some()),
    ]);
    let (color, linear) = (u.len() - 2, u.len() - 1);
    w.write(|body| {
        let _ = writeln!(
            body,
            "    float fd = u[{linear}].z > 0.5 ? 1.0 - frag_depth : frag_depth;\n    \
             if (u[{color}].w > 0.5) {{\n        \
             float fl = clamp(u[{linear}].x * fd + u[{linear}].y, 0.0, 1.0);\n        \
             color.rgb = fl * color.rgb + (1.0 - fl) * u[{color}].rgb;\n    }}\n    \
             if (u[{linear}].w > 0.5) {{\n        \
             float fp = fd * 128.0;\n        int fi = min(int(fp), 127);\n        \
             vec2 fe = fog_lut[fi];\n        \
             float ft = clamp(fe.x + fe.y * (fp - float(fi)), 0.0, 1.0);\n        \
             color.rgb = ft * color.rgb + (1.0 - ft) * u[{color}].rgb;\n    }}"
        );
    });
    let at = st.alpha_test;
    w.note((at & 1) | ((at >> 4) & 7) << 1);
    if at & 1 != 0 {
        u.push([((at >> 8) & 0xFF) as f32, 0.0, 0.0, 0.0]);
        let place = u.len() - 1;
        w.write(|body| {
            let reference = format!("u[{place}].x");
            let a8 = "floor(clamp(color.a, 0.0, 1.0) * 255.0 + 0.5)";
            match (at >> 4) & 7 {
                0 => body.push_str("    discard;\n"),
                1 => {}
                func => {
                    let op = ["", "", "==", "!=", "<", "<=", ">", ">="][func as usize];
                    let _ = writeln!(body, "    if (!({a8} {op} {reference})) discard;");
                }
            }
        });
    }
    w.write(|s| s.push_str("    frag = clamp(color, 0.0, 1.0);\n"));
    let given = logic_as_blend(st.logic).0;
    w.note(given);
    w.write(|s| {
        s.push_str(match given {
            1 => "    frag = vec4(0.0);\n",
            2 => "    frag = vec4(1.0);\n",
            3 => "    frag = 1.0 - frag;\n",
            _ => "",
        });
    });
    let key = w.key();
    let source = w.into_text().map(|body| {
        let mut source = String::with_capacity(body.len() + 1024);
        let _ = writeln!(source, "uniform vec4 u[{}];", u.len().max(1));
        source.push_str(
            "uniform sampler2D tex0;\nuniform sampler2D tex1;\nuniform sampler2D tex2;\n",
        );
        if lighting.is_some() {
            source.push_str(crate::lighting::GLSL_TABLE_READ);
        }
        source.push_str("uniform vec2 fog_lut[128];\n");
        source.push_str(
            "in vec4 v_color;\nin vec3 v_tc0;\nin vec4 v_tc12;\nin vec4 v_quat;\nin vec3 v_view;\n\
             #ifdef KITSUNE_FRAGMENT_DEPTH\nin float v_depth;\n#endif\n\
             out vec4 frag;\nvoid main() {\n\
             #ifdef KITSUNE_FRAGMENT_DEPTH\n    \
             float frag_depth = clamp(v_depth * gl_FragCoord.w, 0.0, 1.0);\n    \
             gl_FragDepth = frag_depth;\n\
             #else\n    float frag_depth = clamp(gl_FragCoord.z, 0.0, 1.0);\n#endif\n",
        );
        source.push_str(&body);
        source.push_str("}\n");
        source
    });
    (key, u, source)
}

#[cfg(test)]
mod tests {
    use super::super::phys_to_virt;
    use super::*;

    /// A backend that records what it is asked and hands back fixed contents.
    struct Recorder {
        log: Arc<Mutex<Vec<String>>>,
        pixel: [u8; 4],
        /// Whether display transfers can be left for later.
        defers: bool,
    }

    impl Backend for Recorder {
        fn scale(&self) -> usize {
            2
        }
        fn bind_color(&mut self, addr: u32, w: usize, h: usize, upload: Option<&[[u8; 4]]>) {
            let what = upload.map(|p| p[0]);
            self.log
                .lock()
                .unwrap()
                .push(format!("color {addr:#x} {w}x{h} {what:?}"));
        }
        fn bind_depth(&mut self, target: Option<(u32, usize, usize)>, upload: Option<&[u32]>) {
            let what = upload.map(|d| d[0]);
            self.log
                .lock()
                .unwrap()
                .push(format!("depth {target:x?} {what:x?}"));
        }
        fn draw(&mut self, draw: &Draw<'_>) {
            self.log
                .lock()
                .unwrap()
                .push(format!("draw {}", draw.vertices.len() / VERTEX_FLOATS));
        }
        fn read_color(&mut self) -> Vec<[u8; 4]> {
            self.log.lock().unwrap().push("read color".to_string());
            vec![self.pixel; 64]
        }
        fn read_depth(&mut self) -> Vec<u32> {
            vec![0; 64]
        }
        fn read_color_scaled(
            &mut self,
            _addr: u32,
            width: usize,
            _height: usize,
            _first_row: usize,
            rows: usize,
        ) -> Option<Vec<u8>> {
            Some(self.pixel.repeat(width * rows * 4))
        }
        fn keep_screen(&mut self, key: u32, _source: &ScreenSource) -> bool {
            self.log.lock().unwrap().push(format!("keep {key:#x}"));
            self.defers
        }
        fn snapshot_color(&mut self, key: u32, addr: u32, _w: usize, _h: usize) -> bool {
            self.log
                .lock()
                .unwrap()
                .push(format!("snapshot {key:#x} of {addr:#x}"));
            self.defers
        }
        fn read_snapshot(&mut self, key: u32) -> Vec<[u8; 4]> {
            self.log
                .lock()
                .unwrap()
                .push(format!("read snapshot {key:#x}"));
            vec![self.pixel; 64]
        }
        fn defers_transfers(&self) -> bool {
            self.defers
        }
    }

    /// A GPU with a recording backend and an 8x8 RGBA8 colour buffer at the start of VRAM.
    fn recorded() -> (Pica, AddressSpace, Arc<Mutex<Vec<String>>>) {
        recorded_with(false)
    }

    fn recorded_with(defers: bool) -> (Pica, AddressSpace, Arc<Mutex<Vec<String>>>) {
        let mut mem = AddressSpace::new();
        mem.map_zeroed(0x1F00_0000, 0x1000, kitsune_memory::Perm::RW)
            .unwrap();
        let mut pica = Pica::new();
        let log = Arc::new(Mutex::new(Vec::new()));
        pica.set_backend(Box::new(Recorder {
            log: log.clone(),
            pixel: [10, 20, 30, 40],
            defers,
        }));
        pica.regs[0x11D] = 0x1800_0000 >> 3;
        pica.regs[0x11E] = 8 | (7 << 12);
        (pica, mem, log)
    }

    #[test]
    fn a_surface_is_uploaded_only_when_memory_no_longer_matches_it() {
        let (mut pica, mut mem, log) = recorded();
        let take = || std::mem::take(&mut *log.lock().unwrap());
        // First use: the surface is filled from memory.
        assert!(pica.load_target(&mut mem));
        assert_eq!(take(), ["color 0x18000000 8x8 Some([0, 0, 0, 0])"]);
        // Draws changed it: it is read back and memory gets the pixels (stored A, B, G, R).
        pica.hw.color_dirty = true;
        pica.sync(&mut mem).unwrap();
        assert_eq!(
            mem.read_bytes(0x1F00_0000, 4).unwrap(),
            [40, 30, 20, 10],
            "written back"
        );
        assert_eq!(take(), ["color 0x18000000 8x8 None", "read color"]);
        // Memory still holds what was read back: the surface is bound as it is.
        assert!(pica.load_target(&mut mem));
        assert_eq!(take(), ["color 0x18000000 8x8 None"]);
        pica.sync(&mut mem).unwrap();
        // Something else wrote the buffer (a fill, the game itself): upload again.
        mem.kernel_write(0x1F00_0000, &[0xFF; 4]).unwrap();
        assert!(pica.load_target(&mut mem));
        assert_eq!(take(), ["color 0x18000000 8x8 Some([255, 255, 255, 255])"]);
    }

    #[test]
    fn a_surface_is_read_back_only_when_memory_is_needed() {
        let (mut pica, mut mem, log) = recorded();
        let take = || std::mem::take(&mut *log.lock().unwrap());
        assert!(pica.load_target(&mut mem));
        take();
        // The buffer registers change and come back: nothing is read, the surface is reused.
        pica.hw.color_dirty = true;
        pica.flush(&mut mem).unwrap();
        pica.target = None;
        assert_eq!(mem.read_bytes(0x1F00_0000, 4).unwrap(), [0; 4]);
        assert!(pica.load_target(&mut mem));
        assert_eq!(take(), ["color 0x18000000 8x8 None"]);
        // A fill of part of it needs the rest in memory first.
        pica.hw.color_dirty = true;
        pica.sync_fills(&mut mem, &[(0x1F00_0000, 0x1F00_0010)])
            .unwrap();
        assert_eq!(take(), ["color 0x18000000 8x8 None", "read color"]);
        assert_eq!(mem.read_bytes(0x1F00_0000, 4).unwrap(), [40, 30, 20, 10]);
        // A fill of all of it does not, and the surface is then taken from memory, even when
        // the fill leaves the bytes memory already had.
        assert!(pica.load_target(&mut mem));
        pica.hw.color_dirty = true;
        take();
        pica.sync_fills(&mut mem, &[(0x1F00_0000, 0x1F00_0100)])
            .unwrap();
        assert_eq!(take(), [""; 0]);
        assert!(pica.load_target(&mut mem));
        assert_eq!(take(), ["color 0x18000000 8x8 Some([10, 20, 30, 40])"]);
        // A buffer of another shape in the same place needs memory to hold the first one.
        pica.hw.color_dirty = true;
        pica.flush(&mut mem).unwrap();
        pica.target = None;
        mem.kernel_write(0x1F00_0000, &[0; 4]).unwrap();
        pica.regs[0x117] = 2 << 16;
        assert!(pica.load_target(&mut mem));
        assert_eq!(
            take(),
            [
                "color 0x18000000 8x8 None",
                "read color",
                "color 0x18000000 8x8 Some([25, 197, 165, 0])"
            ]
        );
    }

    #[test]
    fn a_display_transfer_left_for_later_writes_what_it_would_have_written() {
        // An 8x8 RGBA8 target into a linear RGBA8 buffer further up in memory.
        let transfer = DisplayTransfer {
            src: 0x1F00_0000,
            dst: 0x1F00_0800,
            in_dim: 8 | (8 << 16),
            out_dim: 8 | (8 << 16),
            flags: 0,
        };
        // Run at once, as a backend that cannot wait makes it.
        let (mut pica, mut mem, _) = recorded();
        assert!(pica.load_target(&mut mem));
        pica.hw.color_dirty = true;
        assert!(!pica.transfer_late(&mut mem, &transfer));
        pica.sync(&mut mem).unwrap();
        crate::transfer::display_transfer(&mut mem, transfer).unwrap();
        let expected = mem.read_bytes(0x1F00_0800, 256).unwrap();
        assert_ne!(expected, [0; 256]);

        // Left for later: nothing is read, memory keeps what it had.
        let (mut pica, mut mem, log) = recorded_with(true);
        let take = || std::mem::take(&mut *log.lock().unwrap());
        assert!(pica.load_target(&mut mem));
        take();
        pica.hw.color_dirty = true;
        assert!(pica.transfer_late(&mut mem, &transfer));
        assert_eq!(
            take(),
            ["keep 0x1f000800", "snapshot 0x1f000800 of 0x18000000"]
        );
        assert_eq!(mem.read_bytes(0x1F00_0800, 256).unwrap(), [0; 256]);
        // The source is cleared and drawn to again; the transfer still gives what it saw.
        pica.sync_fills(&mut mem, &[(0x1F00_0000, 0x1F00_0100)])
            .unwrap();
        assert_eq!(take(), [""; 0]);
        // Something reads the output: now it is written, and the source's memory is as the
        // fill left it.
        pica.sync_ranges(&mut mem, &[(0x1F00_0800, 256)]).unwrap();
        assert_eq!(take(), ["read snapshot 0x1f000800"]);
        assert_eq!(mem.read_bytes(0x1F00_0800, 256).unwrap(), expected);
        assert_eq!(mem.read_bytes(0x1F00_0000, 256).unwrap(), [0; 256]);

        // A second transfer to the same place replaces the first, which never runs; a fill
        // over the output forgets it.
        assert!(pica.load_target(&mut mem));
        pica.hw.color_dirty = true;
        assert!(pica.transfer_late(&mut mem, &transfer));
        pica.hw.color_dirty = true;
        assert!(pica.transfer_late(&mut mem, &transfer));
        take();
        pica.sync_fills(&mut mem, &[(0x1F00_0800, 0x1F00_0900)])
            .unwrap();
        pica.sync_ranges(&mut mem, &[(0x1F00_0800, 256)]).unwrap();
        assert_eq!(take(), [""; 0]);
    }

    #[test]
    fn a_display_transfer_from_a_surface_keeps_its_full_size_image() {
        let (mut pica, mut mem, _log) = recorded();
        // An 8x8 "screen" is not one of the console's, so shrink the check to the bookkeeping:
        // the image is kept for the destination while the framebuffer holds what was written.
        assert!(pica.load_target(&mut mem));
        pica.hw.color_dirty = true;
        pica.sync(&mut mem).unwrap();
        let transfer = DisplayTransfer {
            src: 0x1F00_0000,
            dst: 0x1F00_0800,
            in_dim: (8 << 16) | 8,
            out_dim: (8 << 16) | 8,
            flags: 0,
        };
        crate::transfer::display_transfer(&mut mem, transfer).unwrap();
        pica.transfer_scaled(&mem, &transfer);
        let screen = pica.hw.screens.get(&0x1F00_0800).expect("kept");
        let image = screen.image.as_ref().expect("read back by this backend");
        assert_eq!((image.width, image.height), (16, 16));
        assert_eq!(image.rgba[..4], [10, 20, 30, 255]);
        // A transfer from memory the backend has no surface for forgets it.
        let other = DisplayTransfer {
            src: 0x1F00_0400,
            ..transfer
        };
        pica.transfer_scaled(&mem, &other);
        assert!(pica.hw.screens.is_empty());
    }

    #[test]
    fn the_fragment_program_follows_the_draw_state() {
        let mut pica = Pica::new();
        // One stage that replaces with the vertex colour; alpha test "greater than 0x80".
        pica.regs[0xC0] = 0;
        pica.regs[0x104] = 1 | (6 << 4) | (0x80 << 8);
        let (plain, uniforms) = fragment_program(&pica.draw_state([None, None, None], 64, 64));
        assert!(plain.starts_with("uniform vec4 u["));
        assert!(plain.contains("vec4 a = vec4(s0.rgb, s0.a);"), "{plain}");
        assert!(plain.contains("> u["), "{plain}");
        assert!(!plain.contains("lut_read"), "{plain}");
        assert!(uniforms.contains(&[128.0, 0.0, 0.0, 0.0]));
        // Another reference value is the same program with another uniform.
        pica.regs[0x104] = 1 | (6 << 4) | (0x40 << 8);
        let (again, _) = fragment_program(&pica.draw_state([None, None, None], 64, 64));
        assert_eq!(plain, again);
        // Lighting brings in the table lookups and one block per light.
        pica.regs[0x8F] = 1;
        pica.regs[0xC0] = 1;
        let (lit, _) = fragment_program(&pica.draw_state([None, None, None], 64, 64));
        assert!(
            lit.contains("lut_read") && lit.contains("vec4 s8 = clamp(pri"),
            "{lit}"
        );
    }

    /// A quad over `pixels` (x0, y0, x1, y1 of a 64x64 target) showing `texels` (the same
    /// corners in an 8x8 texture), as two triangles of backend vertices with `w`.
    fn textured_quad(pixels: [f32; 4], texels: [f32; 4], w: [f32; 4]) -> Vec<f32> {
        let corner = |i: usize| {
            let (px, py) = (pixels[(i % 2) * 2], pixels[(i / 2) * 2 + 1]);
            let (tx, ty) = (texels[(i % 2) * 2], texels[(i / 2) * 2 + 1]);
            let mut v = vec![0.0; VERTEX_FLOATS];
            v[0] = (px / 32.0 - 1.0) * w[i];
            v[1] = (py / 32.0 - 1.0) * w[i];
            v[3] = w[i];
            v[8] = tx / 8.0;
            v[9] = ty / 8.0;
            v
        };
        [0, 1, 2, 2, 1, 3].into_iter().flat_map(corner).collect()
    }

    #[test]
    fn logic_operations_written_as_blending_agree_on_all_or_nothing_colours() {
        for op in 0..16u8 {
            // (Not-and, and or-with-the-inverse, are drawn as copies; "no operation" writes
            // no colour at all.)
            if matches!(op, 6 | 8 | 14) {
                continue;
            }
            let (given, blend) = logic_as_blend(op);
            for (s, d) in [(0u8, 0u8), (0, 255), (255, 0), (255, 255)] {
                let (colour, there) = (f32::from(s) / 255.0, f32::from(d) / 255.0);
                let source = [colour, 0.0, 1.0, 1.0 - colour][given as usize];
                let factor = |f: u32| [0.0, 1.0, 0.0, 1.0 - source, there, 1.0 - there][f as usize];
                let out = match blend {
                    Some([fs, fd]) => source * factor(fs) + there * factor(fd),
                    None => source,
                };
                let want = super::super::logic_op(op, s, d);
                assert_eq!(
                    (out.clamp(0.0, 1.0) * 255.0) as u8,
                    want,
                    "op {op} on {s} {d}"
                );
            }
        }
    }

    #[test]
    fn only_a_flat_draw_with_one_texel_to_a_pixel_on_texel_centres_is_texel_for_pixel() {
        use crate::texture::{TextureFormat, Wrap};
        let mut pica = Pica::new();
        // One stage that replaces with texture 0.
        pica.regs[0xC0] = 3 | (3 << 16);
        let texture = Arc::new(Texture::new(TextureFormat::Rgba8, 8, 8, vec![0; 8 * 8 * 4]));
        let unit = |linear| {
            let sampler = Sampler {
                wrap_s: Wrap::ClampToEdge,
                wrap_t: Wrap::ClampToEdge,
                linear,
                border: [0; 4],
            };
            [Some((texture.clone(), sampler)), None, None]
        };
        let smooth = pica.draw_state(unit(true), 64, 64);
        let flat = [1.0; 4];
        let whole = [0.0, 0.0, 8.0, 8.0];
        // Eight texels over eight pixels, from a pixel corner.
        let exact = textured_quad([10.0, 20.0, 18.0, 28.0], whole, flat);
        assert_eq!(texel_for_pixel(&smooth, &exact), [true, false, false]);
        // The same, mirrored: still one texel to a pixel.
        let mirrored = textured_quad([10.0, 20.0, 18.0, 28.0], [8.0, 8.0, 0.0, 0.0], flat);
        assert_eq!(texel_for_pixel(&smooth, &mirrored), [true, false, false]);
        // Nothing to do when the game asked for no filter.
        let sharp = pica.draw_state(unit(false), 64, 64);
        assert_eq!(texel_for_pixel(&sharp, &exact), [false; 3]);
        // Shrunk (eight texels over six pixels), enlarged, and half a pixel off.
        for pixels in [
            [10.0, 20.0, 16.0, 28.0],
            [10.0, 20.0, 26.0, 36.0],
            [10.5, 20.0, 18.5, 28.0],
        ] {
            let quad = textured_quad(pixels, whole, flat);
            assert_eq!(texel_for_pixel(&smooth, &quad), [false; 3], "{pixels:?}");
        }
        // With perspective the texture is not laid out evenly on the screen.
        let deep = textured_quad([10.0, 20.0, 18.0, 28.0], whole, [1.0, 1.0, 2.0, 2.0]);
        assert_eq!(texel_for_pixel(&smooth, &deep), [false; 3]);
        assert_eq!(texel_for_pixel(&smooth, &[]), [false; 3]);
    }

    #[test]
    fn a_unit_clamped_to_its_border_takes_the_border_colour_in_the_program() {
        use crate::texture::{TextureFormat, Wrap};
        let mut pica = Pica::new();
        // One stage that replaces with texture 0.
        pica.regs[0xC0] = 3 | (3 << 16);
        let texture = Arc::new(Texture::new(TextureFormat::Rgba8, 8, 8, vec![0; 8 * 8 * 4]));
        let unit = |wrap_s, wrap_t| {
            let sampler = Sampler {
                wrap_s,
                wrap_t,
                linear: false,
                border: [255, 0, 51, 255],
            };
            [Some((texture.clone(), sampler)), None, None]
        };
        let edge = pica.draw_state(unit(Wrap::ClampToEdge, Wrap::Repeat), 64, 64);
        let (plain, uniforms) = fragment_program(&edge);
        assert!(!plain.contains("c0.x < 0.0"), "{plain}");
        assert!(!uniforms.contains(&[1.0, 0.0, 0.2, 1.0]));
        // Only the clamped axis is checked, and the colour is a uniform.
        let border = pica.draw_state(unit(Wrap::ClampToBorder, Wrap::Repeat), 64, 64);
        let (one, uniforms) = fragment_program(&border);
        assert!(
            one.contains("if (c0.x < 0.0 || c0.x > 1.0) s1 = u["),
            "{one}"
        );
        assert!(uniforms.contains(&[1.0, 0.0, 0.2, 1.0]));
        let both = pica.draw_state(unit(Wrap::ClampToBorder, Wrap::ClampToBorder), 64, 64);
        let (both, _) = fragment_program(&both);
        assert!(
            both.contains("c0.x > 1.0 || c0.y < 0.0 || c0.y > 1.0"),
            "{both}"
        );
    }

    #[test]
    fn the_shaders_write_depth_themselves_only_where_the_backend_asks() {
        let pica = Pica::new();
        let (program, _) = fragment_program(&pica.draw_state([None, None, None], 64, 64));
        for source in [VERTEX_SHADER, program.as_str()] {
            let guarded = source.split("#ifdef KITSUNE_FRAGMENT_DEPTH").count() - 1;
            assert!(guarded >= 2, "{source}");
            assert_eq!(source.matches("#endif").count(), guarded, "{source}");
        }
        assert!(FRAGMENT_DEPTH_DEFINE == "KITSUNE_FRAGMENT_DEPTH");
        assert!(program.contains("gl_FragDepth = frag_depth;"), "{program}");
        assert!(VERTEX_SHADER.contains("gl_Position.z = 0.0;"));
    }

    #[test]
    fn memory_that_is_one_pixel_all_over_is_recognised() {
        assert_eq!(uniform(&[1, 2, 1, 2, 1, 2], 2), Some(&[1u8, 2][..]));
        assert_eq!(uniform(&[1, 2, 3, 4], 4), Some(&[1u8, 2, 3, 4][..]));
        assert_eq!(uniform(&[1, 2, 1, 3], 2), None);
        assert_eq!(uniform(&[1, 2, 3], 4), None);
        assert_eq!(uniform(&[], 0), None);
        // A buffer that was cleared is bound without its pixels being sent.
        let (mut pica, mut mem, log) = recorded();
        mem.kernel_write(0x1F00_0000, &[4, 3, 2, 1].repeat(64))
            .unwrap();
        assert!(pica.load_target(&mut mem));
        assert!(pica.hw.pending.front().is_none());
        assert_eq!(
            *log.lock().unwrap(),
            ["color 0x18000000 8x8 Some([1, 2, 3, 4])"]
        );
    }

    #[test]
    fn hashes_tell_contents_and_lengths_apart() {
        let a = hash_bytes(&[0u8; 64]);
        let mut changed = [0u8; 64];
        changed[63] = 1;
        assert_ne!(a, hash_bytes(&changed));
        assert_ne!(a, hash_bytes(&[0u8; 65]));
        assert_eq!(a, hash_bytes(&[0u8; 64]));
    }

    /// Bytes hashed where memory keeps them, a page at a time and from any address, must
    /// give the hash of the same bytes in one piece.
    #[test]
    fn hashing_in_pieces_gives_the_same_hash() {
        let bytes: Vec<u8> = (0..20_000u32)
            .map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8)
            .collect();
        let mut mem = AddressSpace::new();
        mem.map_zeroed(0x1F00_0000, 0x8000, kitsune_memory::Perm::RW)
            .unwrap();
        for (start, len) in [
            (0, 20_000),
            (1, 4095),
            (4090, 13),
            (37, 9000),
            (4096, 8192),
            (5, 0),
        ] {
            mem.kernel_write(0x1F00_0000 + start, &bytes[..len])
                .unwrap();
            assert_eq!(
                hash_memory(&mem, 0x1F00_0000 + start, len),
                Some(hash_bytes(&bytes[..len])),
                "{start} {len}"
            );
        }
        assert_eq!(hash_memory(&mem, 0x1F00_7000, 0x2000), None);
    }

    #[test]
    fn transfer_rows_become_screen_columns_bottom_first() {
        // Two transfer rows of three pixels: a screen two wide and three tall.
        let px = |v: u8| [v, v, v, 0];
        let src: Vec<u8> = [1, 2, 3, 4, 5, 6].into_iter().flat_map(px).collect();
        let image = upright(&src, 3, 3, 2, false);
        assert_eq!((image.width, image.height), (2, 3));
        let reds: Vec<u8> = image.rgba.as_chunks::<4>().0.iter().map(|p| p[0]).collect();
        // The first row is the left column, its first pixel at the bottom.
        assert_eq!(reds, [3, 6, 2, 5, 1, 4]);
        assert!(image.rgba.as_chunks::<4>().0.iter().all(|p| p[3] == 255));
        let flipped = upright(&src, 3, 3, 2, true);
        let reds: Vec<u8> = flipped
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| p[0])
            .collect();
        assert_eq!(reds, [6, 3, 5, 2, 4, 1]);
    }

    #[test]
    fn addresses_convert_both_ways() {
        for phys in [0x1800_0000u32, 0x1841_9800, 0x2000_0000, 0x27FF_FFF8] {
            assert_eq!(virt_to_phys(phys_to_virt(phys).unwrap()), Some(phys));
        }
        assert_eq!(virt_to_phys(0x0010_0000), None);
    }
}
