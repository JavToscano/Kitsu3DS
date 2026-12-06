//! An OpenGL renderer for the PICA200 pipeline: a [`Backend`] that draws on the host's graphics
//! hardware, optionally at a multiple of the console's resolution.
//!
//! [`kitsune_gpu::pica::Pica`] does everything that is about the console and hands over plain
//! data (see [`kitsune_gpu::pica::hw`]); this crate only talks to OpenGL: surfaces for the render
//! targets, textures, the fragment programs it is given as GLSL, and the per-fragment tests.
//!
//! Written from the OpenGL 4.1 core and OpenGL ES 3.0 specifications and reference pages. Every
//! call used is in both, except depth clamping, which only [`Profile::Desktop`] uses, and
//! program pipelines (OpenGL 4.1, OpenGL ES 3.1), which are used where they exist: the
//! programs of the vertex stages and of the fragment stage are then linked apart and joined
//! for each draw, so that a game's programs are as many as its vertex programs plus its
//! fragment programs and not as many as the pairs it makes of them.
//!
//! This is the one crate of the workspace where `unsafe` is allowed
//! (`docs/adr/ADR-014-opengl-renderer.md`): every OpenGL call is a foreign function.

#[cfg(target_os = "macos")]
mod cgl;
mod compiler;
#[cfg(target_os = "android")]
mod egl;
mod pipeline;
#[cfg(target_os = "android")]
mod presenter;

use glow::HasContext;
use kitsune_gpu::lighting::Luts;
use kitsune_gpu::pica::hw::{
    Backend, Draw, FRAGMENT_DEPTH_DEFINE, HostInput, HostInputs, HostNumber, SAME_SIDE_DEFINE,
    SAME_SIDE_SHADER, ScreenSource, TextureSource, VERTEX_FLOATS, VERTEX_SHADER,
};
use kitsune_gpu::screen::Image;
use kitsune_gpu::texture::{Sampler, Texture, Wrap};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};

/// A window of the host that a screen can be shown on. Only Android has them so far.
#[cfg(target_os = "android")]
pub use egl::Window;

/// A window of the host that a screen can be shown on. Only Android has them so far: here
/// there is no way to make one.
#[cfg(not(target_os = "android"))]
#[derive(Debug)]
pub enum Window {}

/// The windows the two screens are shown on, shared between the renderer and whoever owns the
/// windows. Either side may be on any thread: a change waits here until the thread that shows
/// the screens takes it.
#[derive(Debug, Clone, Default)]
pub struct Outputs(Arc<Mutex<OutputState>>);

#[derive(Debug, Default)]
struct OutputState {
    /// Per screen, a window given (or taken away) and not picked up yet.
    changes: [Option<Option<Window>>; 2],
    /// Per screen, whether its owner last gave a window.
    has: [bool; 2],
}

impl Outputs {
    /// Gives the renderer the window for the upper or the `bottom` screen, or with `None`
    /// takes away the one it had.
    pub fn set(&self, bottom: bool, window: Option<Window>) {
        if let Ok(mut state) = self.0.lock() {
            state.has[usize::from(bottom)] = window.is_some();
            state.changes[usize::from(bottom)] = Some(window);
        }
    }

    /// The changes made since the last call.
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    fn take(&self) -> [Option<Option<Window>>; 2] {
        self.0
            .lock()
            .map(|mut s| std::mem::take(&mut s.changes))
            .unwrap_or_default()
    }

    /// Whether a screen has been given a window.
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    fn has(&self, slot: usize) -> bool {
        self.0.lock().is_ok_and(|s| s.has[slot])
    }
}

/// Comparison functions, indexed by the console's encoding.
const COMPARE: [u32; 8] = [
    glow::NEVER,
    glow::ALWAYS,
    glow::EQUAL,
    glow::NOTEQUAL,
    glow::LESS,
    glow::LEQUAL,
    glow::GREATER,
    glow::GEQUAL,
];

/// Stencil operations, indexed by the console's encoding.
const STENCIL_OP: [u32; 8] = [
    glow::KEEP,
    glow::ZERO,
    glow::REPLACE,
    glow::INCR,
    glow::DECR,
    glow::INVERT,
    glow::INCR_WRAP,
    glow::DECR_WRAP,
];

/// Blend factors, indexed by the console's encoding.
const BLEND_FACTOR: [u32; 16] = [
    glow::ZERO,
    glow::ONE,
    glow::SRC_COLOR,
    glow::ONE_MINUS_SRC_COLOR,
    glow::DST_COLOR,
    glow::ONE_MINUS_DST_COLOR,
    glow::SRC_ALPHA,
    glow::ONE_MINUS_SRC_ALPHA,
    glow::DST_ALPHA,
    glow::ONE_MINUS_DST_ALPHA,
    glow::CONSTANT_COLOR,
    glow::ONE_MINUS_CONSTANT_COLOR,
    glow::CONSTANT_ALPHA,
    glow::ONE_MINUS_CONSTANT_ALPHA,
    glow::SRC_ALPHA_SATURATE,
    glow::ONE,
];

/// Blend equations, indexed by the console's encoding.
const BLEND_EQUATION: [u32; 8] = [
    glow::FUNC_ADD,
    glow::FUNC_SUBTRACT,
    glow::FUNC_REVERSE_SUBTRACT,
    glow::MIN,
    glow::MAX,
    glow::FUNC_ADD,
    glow::FUNC_ADD,
    glow::FUNC_ADD,
];

/// What kind of context the renderer runs on, which decides the first lines of its shaders and
/// whether it may clamp depth.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Profile {
    /// OpenGL 4.1 core: depth is clamped by the pipeline (`GL_DEPTH_CLAMP`).
    Desktop,
    /// OpenGL 4.1 core restricted to what OpenGL ES 3.0 also has: the shaders write the depth
    /// of each fragment themselves. For checking the ES paths on a desktop.
    DesktopPortable,
    /// OpenGL ES 3.0.
    Es3,
}

impl Profile {
    /// Whether the pipeline clamps depth; otherwise the shaders do.
    fn depth_clamp(self) -> bool {
        self == Self::Desktop
    }

    /// The first lines of every shader: version, the depth define and default precisions.
    /// `version` is the context's: the shaders are written in the newest language it has up
    /// to the one with geometry shaders.
    fn header(self, version: (u32, u32)) -> String {
        let (version, precision) = match self {
            Self::Desktop | Self::DesktopPortable => ("#version 410 core", ""),
            // Depth values and table indices need all the bits of a 32-bit float.
            Self::Es3 => (
                if version >= (3, 2) {
                    "#version 320 es"
                } else if version >= (3, 1) {
                    "#version 310 es"
                } else {
                    "#version 300 es"
                },
                "precision highp float;\nprecision highp int;\nprecision highp sampler2D;\n",
            ),
        };
        let define = if self.depth_clamp() {
            String::new()
        } else {
            format!("#define {FRAGMENT_DEPTH_DEFINE}\n")
        };
        format!("{version}\n{define}{precision}")
    }
}

/// What OpenGL (not OpenGL ES) asks of a vertex shader linked without the fragment shader: to
/// say again which of the built-in outputs it writes.
const PER_VERTEX: &str = "\
out gl_PerVertex {
    vec4 gl_Position;
#ifndef KITSUNE_FRAGMENT_DEPTH
    float gl_ClipDistance[2];
#endif
};
";

/// The same for a geometry shader, which also reads them.
const PER_VERTEX_BETWEEN: &str = "\
in gl_PerVertex {
    vec4 gl_Position;
#ifndef KITSUNE_FRAGMENT_DEPTH
    float gl_ClipDistance[2];
#endif
} gl_in[];
out gl_PerVertex {
    vec4 gl_Position;
#ifndef KITSUNE_FRAGMENT_DEPTH
    float gl_ClipDistance[2];
#endif
};
";

/// Vertex shader of the conversions below: one triangle that covers the whole target.
const COVER_VERTEX: &str = "\
void main() {
    gl_Position = vec4(float((gl_VertexID & 1) * 4 - 1), float((gl_VertexID >> 1) * 4 - 1), 0.0, 1.0);
}
";

/// Writes the depth of each pixel of a depth texture as colour: zero in red, then the 24 bits
/// from the most significant byte in green to the least in alpha.
///
/// A sampled depth is a float, and which float stands for which of the 2^24 stored values is
/// the graphics card's business. Rounding `d * (2^24 - 1)` is right where depth is stored as a
/// 24-bit integer. A card that stores it as a 32-bit float (Apple's) fills it with the integer
/// times the single-precision reciprocal of `2^24 - 1`, which rounding alone gets wrong by one
/// for large values; with `reciprocal` set to that constant, the shader looks around the
/// rounded value for the integer that gives exactly `d` (such a card cannot tell the largest
/// value from the one below it: both are 1.0, read as the largest). [`Renderer::setup_convert`] finds out
/// which of the two the context needs.
const DEPTH_FRAGMENT: &str = "\
uniform sampler2D depth;
uniform float reciprocal;
out vec4 frag;
void main() {
    float d = texelFetch(depth, ivec2(gl_FragCoord.xy), 0).r;
    // Rounded to the nearest integer; adding a half first would itself be rounded above 2^23.
    float x = clamp(d, 0.0, 1.0) * 16777215.0;
    uint k = uint(x);
    if (x - float(k) >= 0.5) k += 1u;
    if (reciprocal > 0.0 && d < 1.0 && float(k) * reciprocal != d) {
        for (int i = -2; i <= 2; i++) {
            uint near = uint(int(k) + i);
            if (float(near) * reciprocal == d) {
                k = near;
                break;
            }
        }
    }
    frag = vec4(0.0, float(k >> 16), float((k >> 8) & 255u), float(k & 255u)) / 255.0;
}
";

/// Writes one bit's worth of red; drawn once per stencil bit where that bit is set.
const STENCIL_FRAGMENT: &str = "\
uniform float bit;
out vec4 frag;
void main() {
    frag = vec4(bit, 0.0, 0.0, 0.0);
}
";

/// Writes a screen upright from the part of a colour surface a display transfer shows (see
/// [`ScreenSource`]). The target's row y is the image's row y. `map` holds the image's height,
/// the first surface row, and the image's last column when the transfer flips (else -1);
/// `block` is how many surface pixels are averaged along each axis, rounding down as the
/// console does.
const SCREEN_FRAGMENT: &str = "\
uniform sampler2D surface;
uniform ivec3 map;
uniform ivec2 block;
out vec4 color;
void main() {
    ivec2 p = ivec2(gl_FragCoord.xy);
    int across = map.x - 1 - p.y;
    int along = map.z >= 0 ? map.z - p.x : p.x;
    ivec2 at = ivec2(across * block.x, map.y + along * block.y);
    vec3 sum = vec3(0.0);
    for (int dy = 0; dy < block.y; dy++) {
        for (int dx = 0; dx < block.x; dx++) {
            sum += texelFetch(surface, at + ivec2(dx, dy), 0).rgb;
        }
    }
    color = vec4(floor(sum * 255.0 / float(block.x * block.y) + 0.01) / 255.0, 1.0);
}
";

/// The program that makes upright screens.
#[derive(Clone, Copy)]
struct Present {
    program: glow::Program,
    vertex_array: glow::VertexArray,
}

/// An upright screen kept as a texture, with a framebuffer to draw into it and read from it.
#[derive(Clone, Copy)]
struct Kept {
    texture: glow::Texture,
    fbo: glow::Framebuffer,
    width: usize,
    height: usize,
}

/// What a screen's window shows.
#[derive(Clone, Copy)]
enum Shown {
    /// The screen kept under this key.
    Kept(u32),
    /// The image last uploaded for it.
    Image,
}

/// The programs and objects that turn depth and stencil into colour.
#[derive(Clone, Copy)]
struct Convert {
    depth: glow::Program,
    stencil: glow::Program,
    /// Framebuffer the conversion draws into.
    fbo: glow::Framebuffer,
    /// A vertex array without attributes: the triangle comes from `gl_VertexID`.
    vertex_array: glow::VertexArray,
}

/// A surface standing for a render target: one texture, `scale` times the target's size.
struct Surface {
    width: usize,
    height: usize,
    texture: glow::Texture,
    /// Counts the changes to a depth surface's contents.
    version: u64,
    /// A depth surface's contents as colours, and the version they were taken from.
    view: Option<(glow::Texture, u64)>,
}

/// Textures of a target's own size, through which pixels travel to and from the large surfaces.
struct Staging {
    color: glow::Texture,
    color_fbo: glow::Framebuffer,
    depth: glow::Texture,
    depth_fbo: glow::Framebuffer,
    /// Receives depth and stencil as colour on their way to memory.
    converted: glow::Texture,
    converted_fbo: glow::Framebuffer,
}

/// A linked program of a draw and where its uniforms are: those of the fragment stage
/// (`values`, `fog`) or of the stages before it (`constants`, `bools`, `place`, `depth`). A draw is
/// made with one of each, joined in a pipeline; where there are no pipelines, with one program
/// of all its stages.
#[derive(Clone)]
struct Part {
    program: glow::Program,
    values: Option<glow::UniformLocation>,
    fog: Option<glow::UniformLocation>,
    constants: Option<glow::UniformLocation>,
    bools: Option<glow::UniformLocation>,
    place: Option<glow::UniformLocation>,
    depth: Option<glow::UniformLocation>,
}

/// The programs of a pair, joined for drawing.
#[derive(Clone)]
struct Joined {
    pipeline: u32,
    vertex: Part,
    fragment: Part,
}

/// Linked programs in files, as the graphics driver gives them back: linking one from its
/// source takes the driver of a phone a tenth of a second and more, and a scene needs a dozen.
struct KeptPrograms {
    /// The linked programs, in a folder of their own for each driver and renderer: what
    /// another one linked is of no use to this one.
    linked: std::path::PathBuf,
    /// The source of every program kept, whichever driver linked it: what a new driver
    /// links them all again from before the game starts ([`Renderer::link_kept_sources`]).
    sources: std::path::PathBuf,
}

/// A source nobody has asked for in this long is forgotten.
const SOURCES_KEPT_FOR: std::time::Duration = std::time::Duration::from_secs(90 * 24 * 3600);

/// What the file of a kept program's source starts with (the number went up when programs
/// stopped being whole pairs: those sources are of no use any more); then, for each shader, its kind and
/// the length of its text as 32-bit numbers, and the text.
const SOURCE_MAGIC: &[u8; 8] = b"KITSUSH2";

/// A program's shaders in order: the kind of each and its whole text.
pub(crate) type Stages = Vec<(u32, String)>;

/// The file the source of the program kept in `linked` is kept in.
fn source_file(linked: &std::path::Path) -> Option<std::path::PathBuf> {
    let name = std::path::Path::new(linked.file_name()?).with_extension("src");
    Some(linked.parent()?.parent()?.join("src").join(name))
}

/// Writes `bytes` to `file` so that it is whole or absent: beside it, then renamed.
fn write_whole(file: &std::path::Path, bytes: &[u8]) {
    let partial = file.with_extension("partial");
    if std::fs::write(&partial, bytes).is_ok() {
        let _ = std::fs::rename(&partial, file);
    }
}

/// The shaders in a source file, if it is one.
fn read_stages(bytes: &[u8]) -> Option<Stages> {
    let mut rest = bytes.strip_prefix(SOURCE_MAGIC)?;
    let mut stages = Vec::new();
    while !rest.is_empty() {
        let (kind, after) = rest.split_first_chunk::<4>()?;
        let (len, after) = after.split_first_chunk::<4>()?;
        let len = u32::from_le_bytes(*len) as usize;
        let text = after.get(..len)?;
        stages.push((
            u32::from_le_bytes(*kind),
            String::from_utf8(text.to_vec()).ok()?,
        ));
        rest = &after[len..];
    }
    (!stages.is_empty()).then_some(stages)
}

/// Two sums of the same bytes from different starts, as a file name: 128 bits against two
/// programs taking each other's place.
fn name_of(parts: &[&[u8]]) -> String {
    let mut sums = [0xcbf2_9ce4_8422_2325u64, 0x8422_2325_cbf2_9ce4];
    for sum in &mut sums {
        for bytes in parts {
            for &b in *bytes {
                *sum = (*sum ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3);
            }
            *sum = sum.rotate_left(29) ^ bytes.len() as u64;
        }
    }
    format!("{:016x}{:016x}", sums[0], sums[1])
}

/// Most programs asked of the other threads and not made yet while
/// [`Renderer::link_kept_sources`] waits.
const LINKED_AHEAD: usize = 6;

/// How many threads link programs in the background.
#[cfg(any(target_os = "macos", target_os = "android"))]
const COMPILERS: usize = 2;

/// What a kept program's file starts with, before the driver's format number and its bytes.
const KEPT_MAGIC: &[u8; 8] = b"KITSUPB1";

/// Keeps the linked `program` of `gl`, whose context is current, in `file`, and the
/// `stages` it was made from, if given, beside the others' sources.
pub(crate) fn keep_program(
    gl: &glow::Context,
    file: &std::path::Path,
    program: glow::Program,
    stages: Option<&[(u32, String)]>,
) {
    // SAFETY: the context is current and the program is a linked program of it.
    let Some(binary) = (unsafe { gl.get_program_binary(program) }) else {
        return;
    };
    // SAFETY: the context is current; reading the error flag clears what a driver that
    // gives no programs back left there.
    unsafe { while gl.get_error() != glow::NO_ERROR {} }
    if binary.buffer.is_empty() {
        return;
    }
    let mut bytes = Vec::with_capacity(12 + binary.buffer.len());
    bytes.extend_from_slice(KEPT_MAGIC);
    bytes.extend_from_slice(&binary.format.to_le_bytes());
    bytes.extend_from_slice(&binary.buffer);
    write_whole(file, &bytes);
    if let Some(stages) = stages
        && let Some(source) = source_file(file).filter(|f| !f.exists())
    {
        write_whole(&source, &source_bytes(stages));
    }
}

/// What a source file of the shaders `stages` holds.
fn source_bytes(stages: &[(u32, String)]) -> Vec<u8> {
    let mut bytes = SOURCE_MAGIC.to_vec();
    for (kind, text) in stages {
        bytes.extend_from_slice(&kind.to_le_bytes());
        bytes.extend_from_slice(&(text.len() as u32).to_le_bytes());
        bytes.extend_from_slice(text.as_bytes());
    }
    bytes
}

/// What draws whose vertices are shaded here ([`Draw::host`]) are made with.
struct Host {
    vertex_array: glow::VertexArray,
    vertex_buffer: glow::Buffer,
    index_buffer: glow::Buffer,
    /// How many attributes of `vertex_array` are set up, and for how many in all.
    attributes: (usize, usize),
}

/// The OpenGL renderer.
pub struct Renderer {
    gl: glow::Context,
    /// Makes the context current on the calling thread.
    make_current: Box<dyn Fn() + Send>,
    profile: Profile,
    /// First lines of every shader.
    header: String,
    /// The functions of program pipelines, where the context has them.
    pipelines: Option<pipeline::Functions>,
    /// What draws whose vertices are shaded here need, if the context can do it.
    host: Option<Host>,
    scale: usize,
    convert: Option<Convert>,
    present: Option<Present>,
    /// Upright screens by the key they were kept under.
    kept: HashMap<u32, Kept>,
    /// Colour surfaces as they were, at the console's size, by the key they were kept under.
    snapshots: HashMap<u32, Kept>,
    /// Per key, the texture the next screen kept under it is drawn into: never the one that
    /// was handed out last, which may still be on its way to a window.
    spare: HashMap<u32, Kept>,
    /// Per screen, the image from memory last shown on its window.
    images: [Option<Kept>; 2],
    /// The same alternation for the images from memory.
    spare_images: [Option<Kept>; 2],
    /// Per screen, what its window shows.
    shown: [Option<Shown>; 2],
    /// The thread that puts screens on the windows.
    #[cfg(target_os = "android")]
    presenter: Option<presenter::Presenter>,
    /// Where the windows to show the screens on arrive.
    #[cfg(target_os = "android")]
    outputs: Option<Outputs>,
    /// Where to write every shader compiled (`KITSUNE_GL_DUMP_SHADERS`).
    dump: Option<std::path::PathBuf>,
    /// Where linked programs are kept from one run to the next ([`Renderer::keep_programs`]).
    kept_programs: Option<KeptPrograms>,
    /// The vertex and the fragment programs foretold, until they are linked.
    foretold: (Vec<String>, Vec<String>),
    /// Where the source of every program asked for is written ([`Renderer::record_programs`]).
    recorded_programs: Option<std::path::PathBuf>,
    /// Contexts that share this one's objects and nobody uses yet.
    spare_contexts: Vec<compiler::Enter>,
    /// Where programs are linked while drawing goes on ([`Renderer::link_in_background`]),
    /// and those asked for that have not arrived.
    compiler: Option<compiler::Compiler>,
    awaited: std::collections::HashSet<compiler::Key>,
    vertex_array: Option<glow::VertexArray>,
    vertex_buffer: Option<glow::Buffer>,
    /// Draws go to this framebuffer, which holds the current surfaces.
    draw_fbo: Option<glow::Framebuffer>,
    /// Framebuffers for copies to and from one colour or one depth surface.
    color_fbo: Option<glow::Framebuffer>,
    depth_fbo: Option<glow::Framebuffer>,
    color: HashMap<u32, Surface>,
    depth: HashMap<u32, Surface>,
    current_color: Option<u32>,
    current_depth: Option<u32>,
    staging: HashMap<(usize, usize), Staging>,
    /// The linked programs of draws by what each is of; `None` for one that failed.
    parts: HashMap<compiler::Key, Option<Part>>,
    /// The pipelines that join two of them, by the two.
    joined: HashMap<(compiler::Key, compiler::Key), Option<Joined>>,
    /// Whether every pipeline is given programs of its own, copied from the linked ones as
    /// the driver gives them back. The driver of a phone (Adreno 740) draws wrongly, here
    /// and there, with a program that is in two pipelines; a copy costs it next to nothing.
    own_copies: bool,
    /// The linked programs as the driver gave them back, for the copies.
    binaries: HashMap<compiler::Key, Option<Arc<glow::ProgramBinary>>>,
    /// Shaders compiled on this thread for the programs linked on it.
    shaders: HashMap<(u32, String), glow::Shader>,
    /// Uploaded textures by the address of the decoded texture they were made from.
    textures: HashMap<usize, (Weak<Texture>, glow::Texture)>,
    samplers: HashMap<(u32, u32, bool), glow::Sampler>,
    lighting: Option<(Weak<Luts>, glow::Texture)>,
    draws: u64,
    /// Whether to look for OpenGL errors after each operation and time the operations
    /// (`KITSUNE_GL_DEBUG`).
    debug: bool,
    /// Time spent per operation, reported when the renderer is dropped (debugging aid).
    spent: [(&'static str, std::time::Duration, u64); 7],
}

/// Indices into [`Renderer::spent`].
const T_BIND: usize = 0;
const T_DRAW: usize = 1;
const T_READ_COLOR: usize = 2;
const T_READ_DEPTH: usize = 3;
const T_DEPTH_VIEW: usize = 4;
const T_READ_SCALED: usize = 5;
const T_TEXTURES: usize = 6;

impl Drop for Renderer {
    fn drop(&mut self) {
        if self.debug {
            for (name, time, count) in self.spent {
                eprintln!(
                    "kitsune-gl: {name}: {:.1} ms in {count} calls",
                    time.as_secs_f64() * 1000.0
                );
            }
        }
    }
}

impl std::fmt::Debug for Renderer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Renderer")
            .field("scale", &self.scale)
            .field("surfaces", &(self.color.len() + self.depth.len()))
            .field("programs", &self.parts.len())
            .finish()
    }
}

impl Renderer {
    /// Creates a renderer with a context of its own and no window, drawing `scale` surface
    /// pixels per console pixel along each axis.
    ///
    /// On macOS the context is OpenGL 4.1 core (through CGL), with [`Profile::Desktop`] unless
    /// the environment variable `KITSUNE_GL_PORTABLE` is set, which selects
    /// [`Profile::DesktopPortable`]. On Android it is OpenGL ES 3.0 (through EGL). Elsewhere
    /// this returns an error.
    pub fn headless(scale: usize) -> Result<Self, String> {
        Self::headless_with(scale, std::env::var_os("KITSUNE_GL_PORTABLE").is_some())
    }

    /// Like [`Renderer::headless`], with the choice between the desktop profiles made by the
    /// caller: `portable` restricts a desktop context to what OpenGL ES 3.0 also has. It makes
    /// no difference where the context is OpenGL ES already.
    pub fn headless_with(scale: usize, portable: bool) -> Result<Self, String> {
        Self::headless_with_outputs(scale, portable, None)
    }

    /// Like [`Renderer::headless_with`], showing the screens on the windows that arrive through
    /// `outputs` instead of leaving them to be read back. Windows only exist on Android.
    pub fn headless_with_outputs(
        scale: usize,
        portable: bool,
        outputs: Option<Outputs>,
    ) -> Result<Self, String> {
        #[cfg(target_os = "macos")]
        {
            let context = cgl::Context::new()?;
            context.make_current();
            // SAFETY: the context was made current on this thread just above, and the loader
            // returns addresses of the OpenGL framework's functions (or null).
            let gl = unsafe { glow::Context::from_loader_function_cstr(cgl::Context::function) };
            let profile = if portable {
                Profile::DesktopPortable
            } else {
                Profile::Desktop
            };
            let _ = outputs;
            let spare = (0..COMPILERS)
                .filter_map(|_| context.shared().ok())
                .map(|shared| {
                    Box::new(move || {
                        shared.make_current();
                        // SAFETY: the context was made current on this thread just above, and
                        // the loader returns addresses of the OpenGL framework's functions.
                        let gl = unsafe {
                            glow::Context::from_loader_function_cstr(cgl::Context::function)
                        };
                        (gl, Box::new(shared) as Box<dyn std::any::Any>)
                    }) as compiler::Enter
                });
            let spare: Vec<_> = spare.collect();
            let mut renderer =
                Self::new(gl, Box::new(move || context.make_current()), profile, scale);
            renderer.spare_contexts = spare;
            // Whichever thread draws first takes the context.
            cgl::Context::release();
            Ok(renderer)
        }
        #[cfg(target_os = "android")]
        {
            let _ = portable;
            let context = egl::Context::new()?;
            context.make_current();
            // SAFETY: the context was made current on this thread just above, and the loader
            // returns addresses of the OpenGL ES library's functions (or null).
            let gl = unsafe { glow::Context::from_loader_function_cstr(egl::Context::function) };
            // The windows belong to a thread of their own, with a context that shares this
            // one's textures.
            let presenter = match &outputs {
                Some(outputs) => Some(presenter::Presenter::spawn(
                    context.shared()?,
                    outputs.clone(),
                )),
                None => None,
            };
            let spare = (0..COMPILERS)
                .filter_map(|_| context.shared().ok())
                .map(|shared| {
                    Box::new(move || {
                        shared.make_current();
                        // SAFETY: the context was made current on this thread just above, and
                        // the loader returns addresses of the OpenGL ES library's functions.
                        let gl = unsafe {
                            glow::Context::from_loader_function_cstr(egl::Context::function)
                        };
                        (gl, Box::new(shared) as Box<dyn std::any::Any>)
                    }) as compiler::Enter
                });
            let spare: Vec<_> = spare.collect();
            let mut renderer = Self::new(
                gl,
                Box::new(move || context.make_current()),
                Profile::Es3,
                scale,
            );
            renderer.spare_contexts = spare;
            renderer.presenter = presenter;
            renderer.outputs = outputs;
            // Whichever thread draws first takes the context.
            egl::Context::release();
            Ok(renderer)
        }
        #[cfg(not(any(target_os = "macos", target_os = "android")))]
        {
            let _ = (scale, portable, outputs);
            Err("a headless OpenGL context is only implemented on macOS and Android".to_string())
        }
    }

    /// Creates a renderer on an existing context. `make_current` must make that context current
    /// on the calling thread and is called before every use; it has to be current already.
    /// `profile` says what kind of context it is.
    pub fn new(
        gl: glow::Context,
        make_current: Box<dyn Fn() + Send>,
        profile: Profile,
        scale: usize,
    ) -> Self {
        let version = (gl.version().major, gl.version().minor);
        let pipelines = (profile != Profile::Es3 || version >= (3, 1))
            .then(pipeline::Functions::load)
            .flatten();
        let mut r = Self {
            gl,
            make_current,
            profile,
            header: profile.header(version),
            pipelines,
            host: None,
            scale: scale.clamp(1, 8),
            convert: None,
            present: None,
            kept: HashMap::new(),
            snapshots: HashMap::new(),
            spare: HashMap::new(),
            images: [None, None],
            spare_images: [None, None],
            shown: [None, None],
            #[cfg(target_os = "android")]
            presenter: None,
            #[cfg(target_os = "android")]
            outputs: None,
            dump: std::env::var_os("KITSUNE_GL_DUMP_SHADERS").map(Into::into),
            kept_programs: None,
            foretold: Default::default(),
            recorded_programs: None,
            spare_contexts: Vec::new(),
            compiler: None,
            awaited: std::collections::HashSet::new(),
            vertex_array: None,
            vertex_buffer: None,
            draw_fbo: None,
            color_fbo: None,
            depth_fbo: None,
            color: HashMap::new(),
            depth: HashMap::new(),
            current_color: None,
            current_depth: None,
            staging: HashMap::new(),
            parts: HashMap::new(),
            joined: HashMap::new(),
            own_copies: profile == Profile::Es3,
            binaries: HashMap::new(),
            shaders: HashMap::new(),
            textures: HashMap::new(),
            samplers: HashMap::new(),
            lighting: None,
            draws: 0,
            debug: std::env::var_os("KITSUNE_GL_DEBUG").is_some(),
            spent: [
                "binding surfaces",
                "draws",
                "reading colour",
                "reading depth",
                "depth as texture",
                "reading full-size colour",
                "texture uploads",
            ]
            .map(|name| (name, std::time::Duration::ZERO, 0)),
        };
        r.setup();
        r
    }

    /// A description of the context (vendor's renderer and version strings).
    pub fn description(&self) -> String {
        (self.make_current)();
        // SAFETY: the context is current; these queries have no other preconditions.
        unsafe {
            format!(
                "{} ({})",
                self.gl.get_parameter_string(glow::RENDERER),
                self.gl.get_parameter_string(glow::VERSION)
            )
        }
    }

    /// One-time state: objects that live as long as the renderer and the fixed pipeline state.
    fn setup(&mut self) {
        let gl = &self.gl;
        // SAFETY: the context is current (the constructor's contract). The calls create objects
        // and set state of this context only; the attribute layout matches the buffer every
        // draw uploads (`VERTEX_FLOATS` floats per vertex).
        unsafe {
            gl.pixel_store_i32(glow::PACK_ALIGNMENT, 1);
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
            // Depth is clamped, not clipped: the console's near and far planes were already
            // applied to the triangles. Where the pipeline cannot, the shaders do.
            if self.profile.depth_clamp() {
                gl.enable(glow::DEPTH_CLAMP);
            }
            gl.disable(glow::CULL_FACE);
            gl.disable(glow::DITHER);
            self.draw_fbo = gl.create_framebuffer().ok();
            self.color_fbo = gl.create_framebuffer().ok();
            self.depth_fbo = gl.create_framebuffer().ok();
            gl.bind_framebuffer(glow::FRAMEBUFFER, self.depth_fbo);
            gl.draw_buffers(&[glow::NONE]);
            gl.read_buffer(glow::NONE);
            self.vertex_array = gl.create_vertex_array().ok();
            self.vertex_buffer = gl.create_buffer().ok();
            gl.bind_vertex_array(self.vertex_array);
            gl.bind_buffer(glow::ARRAY_BUFFER, self.vertex_buffer);
            let stride = (VERTEX_FLOATS * 4) as i32;
            for (location, (size, offset)) in [(4, 0), (4, 4), (3, 8), (4, 11), (4, 15), (3, 19)]
                .into_iter()
                .enumerate()
            {
                gl.enable_vertex_attrib_array(location as u32);
                gl.vertex_attrib_pointer_f32(
                    location as u32,
                    size,
                    glow::FLOAT,
                    false,
                    stride,
                    offset * 4,
                );
            }
        }
        self.host = self.setup_host();
        self.convert = self.setup_convert();
        self.present = self.setup_present();
        if self.present.is_none() {
            eprintln!("kitsune-gl: screens are read back instead of being kept upright");
        }
        if self.convert.is_none() {
            eprintln!("kitsune-gl: depth and stencil cannot be read back or sampled");
        } else if !self.calibrate_depth() {
            eprintln!("kitsune-gl: depth read back may be off by one unit of 2^24");
        }
    }

    /// Builds the programs that turn depth and stencil into colour.
    fn setup_convert(&self) -> Option<Convert> {
        let cover = self.compile(glow::VERTEX_SHADER, COVER_VERTEX, "cover.vert")?;
        let depth = self.link_with(cover, DEPTH_FRAGMENT, "depth.frag")?;
        let stencil = self.link_with(cover, STENCIL_FRAGMENT, "stencil.frag")?;
        let gl = &self.gl;
        // SAFETY: the context is current; the program is live and the objects are created here.
        unsafe {
            gl.use_program(Some(depth));
            gl.uniform_1_i32(gl.get_uniform_location(depth, "depth").as_ref(), 0);
            Some(Convert {
                depth,
                stencil,
                fbo: gl.create_framebuffer().ok()?,
                vertex_array: gl.create_vertex_array().ok()?,
            })
        }
    }

    /// Builds the program that makes upright screens.
    fn setup_present(&self) -> Option<Present> {
        let cover = self.compile(glow::VERTEX_SHADER, COVER_VERTEX, "cover.vert")?;
        let program = self.link_with(cover, SCREEN_FRAGMENT, "screen.frag")?;
        let gl = &self.gl;
        // SAFETY: the context is current; the program is live and the object is created here.
        unsafe {
            gl.use_program(Some(program));
            gl.uniform_1_i32(gl.get_uniform_location(program, "surface").as_ref(), 0);
            Some(Present {
                program,
                vertex_array: gl.create_vertex_array().ok()?,
            })
        }
    }

    /// Finds the way of reading depth (see [`DEPTH_FRAGMENT`]) that gives back what was stored,
    /// by trying both on a row of known values. Returns whether one of them is exact; if none
    /// is, plain rounding stays, which is then off by one unit of 2^24 for some values.
    fn calibrate_depth(&mut self) -> bool {
        const N: usize = 256;
        let Some(convert) = self.convert else {
            return false;
        };
        // Spread over the whole range, the largest value included.
        let values: Vec<u32> = (0..N as u32)
            .map(|i| (i * 65_793 + i * i * 31) & 0xFF_FFFF)
            .chain([0xFF_FFFF, 0x80_0001])
            .collect();
        let n = values.len();
        let (Some(source), Some(target)) =
            (self.new_texture(n, 1, true), self.new_texture(n, 1, false))
        else {
            return false;
        };
        let bytes: Vec<u8> = values.iter().flat_map(|v| (v << 8).to_ne_bytes()).collect();
        let mut exact = false;
        for reciprocal in [0.0, 1.0f32 / 16_777_215.0] {
            // SAFETY: the context is current; `bytes` holds one 32-bit value per pixel of the
            // source texture, the program is live, and the framebuffer has the target attached
            // (by `depth_to_color`) when it is read into a vector of the target's size.
            let read = unsafe {
                let gl = &self.gl;
                gl.bind_texture(glow::TEXTURE_2D, Some(source));
                gl.tex_sub_image_2d(
                    glow::TEXTURE_2D,
                    0,
                    0,
                    0,
                    n as i32,
                    1,
                    glow::DEPTH_STENCIL,
                    glow::UNSIGNED_INT_24_8,
                    glow::PixelUnpackData::Slice(Some(&bytes)),
                );
                gl.use_program(Some(convert.depth));
                let location = gl.get_uniform_location(convert.depth, "reciprocal");
                gl.uniform_1_f32(location.as_ref(), reciprocal);
                if self.depth_to_color(source, target, n, 1).is_none() {
                    break;
                }
                self.read_staging_color(convert.fbo, n, 1)
            };
            if read
                .into_iter()
                .map(u32::from_be_bytes)
                .eq(values.iter().copied())
            {
                exact = true;
                break;
            }
        }
        // SAFETY: the context is current and the two textures were created above for this
        // check only; the framebuffer's attachment is replaced before its next use.
        unsafe {
            self.gl.delete_texture(source);
            self.gl.delete_texture(target);
        }
        exact
    }

    /// Writes the depth and stencil of `source` (`width` by `height` pixels) into the colour
    /// texture `target` of the same size: stencil in red, the depth bytes from the most
    /// significant in green to the least in alpha.
    ///
    /// Neither OpenGL 4.1 nor OpenGL ES 3.0 can sample stencil, and ES cannot read depth or
    /// stencil back with `glReadPixels` either, so the graphics card converts: one pass samples
    /// the depth, and one pass per stencil bit adds that bit's weight where the stencil test
    /// finds it set.
    fn depth_to_color(
        &self,
        source: glow::Texture,
        target: glow::Texture,
        width: usize,
        height: usize,
    ) -> Option<()> {
        let convert = self.convert?;
        let gl = &self.gl;
        // SAFETY: the context is current; the textures are live and of the given size, the
        // programs and the framebuffer belong to this renderer. The source is not attached
        // while it is sampled, and not bound to a unit while it is attached. State that draws
        // do not set themselves (masks, the stencil attachment) is put back.
        unsafe {
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(convert.fbo));
            gl.framebuffer_texture_2d(
                glow::FRAMEBUFFER,
                glow::COLOR_ATTACHMENT0,
                glow::TEXTURE_2D,
                Some(target),
                0,
            );
            gl.viewport(0, 0, width as i32, height as i32);
            gl.disable(glow::SCISSOR_TEST);
            gl.disable(glow::DEPTH_TEST);
            gl.disable(glow::STENCIL_TEST);
            gl.disable(glow::BLEND);
            gl.depth_mask(false);
            gl.stencil_mask(0);
            gl.color_mask(true, true, true, true);
            gl.bind_vertex_array(Some(convert.vertex_array));
            gl.use_program(Some(convert.depth));
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(source));
            gl.bind_sampler(0, None);
            gl.draw_arrays(glow::TRIANGLES, 0, 3);
            gl.bind_texture(glow::TEXTURE_2D, None);

            gl.framebuffer_texture_2d(
                glow::FRAMEBUFFER,
                glow::DEPTH_STENCIL_ATTACHMENT,
                glow::TEXTURE_2D,
                Some(source),
                0,
            );
            gl.use_program(Some(convert.stencil));
            let bit = gl.get_uniform_location(convert.stencil, "bit");
            gl.enable(glow::STENCIL_TEST);
            gl.stencil_op(glow::KEEP, glow::KEEP, glow::KEEP);
            gl.enable(glow::BLEND);
            gl.blend_equation(glow::FUNC_ADD);
            gl.blend_func(glow::ONE, glow::ONE);
            gl.color_mask(true, false, false, false);
            for n in 0..8 {
                gl.stencil_func(glow::EQUAL, 1 << n, 1 << n);
                gl.uniform_1_f32(bit.as_ref(), f32::from(1u8 << n) / 255.0);
                gl.draw_arrays(glow::TRIANGLES, 0, 3);
            }
            gl.framebuffer_texture_2d(
                glow::FRAMEBUFFER,
                glow::DEPTH_STENCIL_ATTACHMENT,
                glow::TEXTURE_2D,
                None,
                0,
            );
            gl.disable(glow::STENCIL_TEST);
            gl.disable(glow::BLEND);
            gl.color_mask(true, true, true, true);
            gl.depth_mask(true);
            gl.stencil_mask(0xFF);
        }
        self.check("depth as colour");
        Some(())
    }

    /// Compiles a shader, reporting a failure on standard error.
    fn compile(&self, kind: u32, source: &str, name: &str) -> Option<glow::Shader> {
        let header = &self.header;
        if let Some(dir) = &self.dump {
            let _ = std::fs::write(dir.join(name), format!("{header}{source}"));
        }
        let gl = &self.gl;
        // SAFETY: the context is current; the shader object is created here and deleted on
        // failure, so no dangling name escapes.
        unsafe {
            let shader = gl.create_shader(kind).ok()?;
            gl.shader_source(shader, &format!("{header}{source}"));
            gl.compile_shader(shader);
            if gl.get_shader_compile_status(shader) {
                return Some(shader);
            }
            eprintln!(
                "kitsune-gl: shader does not compile: {}\n{source}",
                gl.get_shader_info_log(shader)
            );
            gl.delete_shader(shader);
            None
        }
    }

    /// Compiles the fragment shader `source` and links it with `vertex`.
    fn link_with(&self, vertex: glow::Shader, source: &str, name: &str) -> Option<glow::Program> {
        let fragment = self.compile(glow::FRAGMENT_SHADER, source, name)?;
        let gl = &self.gl;
        // SAFETY: the context is current; both shaders are live objects of it, and the program
        // is deleted again if it does not link.
        unsafe {
            let program = gl.create_program().ok()?;
            gl.attach_shader(program, vertex);
            gl.attach_shader(program, fragment);
            gl.link_program(program);
            gl.delete_shader(fragment);
            if !gl.get_program_link_status(program) {
                eprintln!(
                    "kitsune-gl: program does not link: {}",
                    gl.get_program_info_log(program)
                );
                gl.delete_program(program);
                return None;
            }
            Some(program)
        }
    }

    /// From now on every draw is made with one program of all its stages, as where there are
    /// no pipelines (OpenGL ES 3.0), and the processor shades the vertices: for checking
    /// that way of drawing on a context that has pipelines.
    pub fn link_whole(&mut self) {
        self.pipelines = None;
        self.host = None;
    }

    /// The shaders of the program `key`: of the stages of `d` before the fragments, or of
    /// its fragment program.
    fn stages(&self, key: compiler::Key, d: &Draw<'_>) -> Stages {
        let header = &self.header;
        match (key, &d.host) {
            (compiler::Key::Vertex(_, same_side), Some(h)) => {
                self.vertex_stages(&h.program.source, same_side)
            }
            (compiler::Key::Between, _) => {
                let per_vertex = if self.declares_per_vertex() {
                    PER_VERTEX_BETWEEN
                } else {
                    ""
                };
                vec![(
                    glow::GEOMETRY_SHADER,
                    format!("{header}{per_vertex}{SAME_SIDE_SHADER}"),
                )]
            }
            (compiler::Key::Fragment(_), _) => self.fragment_stages(&d.program.fragment),
            _ => vec![self.fixed_vertex()],
        }
    }

    /// Whether shaders linked without the fragment shader say which built-in outputs they
    /// write: only OpenGL (not OpenGL ES) asks for it.
    fn declares_per_vertex(&self) -> bool {
        self.pipelines.is_some() && self.profile != Profile::Es3
    }

    /// The vertex shader of draws whose vertices the processor shaded.
    fn fixed_vertex(&self) -> (u32, String) {
        let per_vertex = if self.declares_per_vertex() {
            PER_VERTEX
        } else {
            ""
        };
        (
            glow::VERTEX_SHADER,
            format!("{}{per_vertex}{VERTEX_SHADER}", self.header),
        )
    }

    /// The shaders of the program of a vertex program's `source`, followed or not by the
    /// shader that brings quaternions to one side.
    fn vertex_stages(&self, source: &str, same_side: bool) -> Stages {
        let define = if same_side {
            format!("#define {SAME_SIDE_DEFINE}\n")
        } else {
            String::new()
        };
        let per_vertex = if self.declares_per_vertex() {
            PER_VERTEX
        } else {
            ""
        };
        vec![(
            glow::VERTEX_SHADER,
            format!("{}{define}{per_vertex}{source}", self.header),
        )]
    }

    /// The shaders of the program of a fragment program's `source`: where there are no
    /// pipelines, with the fixed vertex shader.
    fn fragment_stages(&self, source: &str) -> Stages {
        let fragment = (glow::FRAGMENT_SHADER, format!("{}{source}", self.header));
        if self.pipelines.is_some() {
            vec![fragment]
        } else {
            vec![self.fixed_vertex(), fragment]
        }
    }

    /// The program `key` of the draw `d`, if it is there. One that is not is taken from the
    /// port, or asked of the other threads, or linked here and now; `None` is one that
    /// failed or that the other threads have not made yet: its draws are left out.
    fn part(&mut self, key: compiler::Key, d: &Draw<'_>) -> Option<Part> {
        if let Some(known) = self.parts.get(&key) {
            return known.clone();
        }
        if self.awaited.contains(&key) {
            return None;
        }
        let linking = std::time::Instant::now();
        let stages = self.stages(key, d);
        if let Some(dir) = &self.dump {
            for (kind, text) in &stages {
                let ending = match *kind {
                    glow::VERTEX_SHADER => "vert",
                    glow::GEOMETRY_SHADER => "geom",
                    _ => "frag",
                };
                let name = match key {
                    compiler::Key::Vertex(id, same_side) => {
                        format!("{id:016x}-{}.{ending}", u8::from(same_side))
                    }
                    compiler::Key::Fragment(id) => format!("{id:016x}.{ending}"),
                    _ => format!("draw.{ending}"),
                };
                let _ = std::fs::write(dir.join(name), text);
            }
        }
        let file = self.kept_file(&stages);
        let mut program = file.as_deref().and_then(|f| self.load_kept(f));
        if program.is_none() {
            let job = compiler::Job {
                key,
                stages,
                file,
                keep_source: true,
                separable: self.pipelines,
            };
            let job = match &self.compiler {
                // Made elsewhere: until it arrives its draws are left out.
                Some(compiler) => match compiler.make(job) {
                    Ok(()) => {
                        self.awaited.insert(key);
                        kitsune_gpu::pica::spent(kitsune_gpu::pica::PROGRAM_LINK, linking);
                        return None;
                    }
                    Err(job) => job,
                },
                None => job,
            };
            program = compiler::make(&self.gl, &mut self.shaders, &job);
        }
        let part = program.map(|p| self.located(p));
        kitsune_gpu::pica::spent(kitsune_gpu::pica::PROGRAM_LINK, linking);
        self.parts.insert(key, part.clone());
        part
    }

    /// A program of its own for one pipeline: a copy of the linked program `key`, made
    /// from what the driver gives back of it. Where pipelines can share programs, or the
    /// driver gives nothing back, it is `program` itself.
    fn own(&mut self, key: compiler::Key, program: glow::Program) -> glow::Program {
        if !self.own_copies {
            return program;
        }
        let gl = &self.gl;
        let binary = self.binaries.entry(key).or_insert_with(|| {
            // SAFETY: the context is current and the program is a linked program of it;
            // reading the error flag clears what a driver that gives no programs back
            // left there.
            let binary = unsafe {
                let binary = gl.get_program_binary(program);
                while gl.get_error() != glow::NO_ERROR {}
                binary
            };
            binary.filter(|b| !b.buffer.is_empty()).map(Arc::new)
        });
        let Some(binary) = binary.clone() else {
            return program;
        };
        // SAFETY: the context is current and has pipelines (only then are there pairs to
        // join); the program is created here and deleted again if the driver refuses its
        // own bytes, which it reads for their own length.
        unsafe {
            let Ok(copy) = gl.create_program() else {
                return program;
            };
            if let Some(pipelines) = &self.pipelines {
                pipelines.separable(copy);
            }
            gl.program_binary(copy, &binary);
            let linked = gl.get_program_link_status(copy);
            while gl.get_error() != glow::NO_ERROR {}
            if linked {
                copy
            } else {
                gl.delete_program(copy);
                program
            }
        }
    }

    /// The pipeline that joins the programs of the pair `keys`: `vertex`, the shader that
    /// brings quaternions to one side if the pair has it, and `fragment`.
    fn join(
        &mut self,
        keys: (compiler::Key, compiler::Key),
        vertex: &Part,
        between: Option<glow::Program>,
        fragment: &Part,
    ) -> Option<Joined> {
        if let Some(known) = self.joined.get(&keys) {
            return known.clone();
        }
        let vertex = self.own(keys.0, vertex.program);
        let between = between.map(|b| self.own(compiler::Key::Between, b));
        let fragment = self.own(keys.1, fragment.program);
        // SAFETY: the context is current and has pipelines (their functions were found on
        // it); these are separable programs of it, each linked of the stage it is given as.
        let pipeline = unsafe {
            self.pipelines
                .as_ref()
                .and_then(|p| p.join(vertex, between, fragment))
        };
        let joined = pipeline.map(|pipeline| Joined {
            pipeline,
            vertex: self.located(vertex),
            fragment: self.located(fragment),
        });
        self.joined.insert(keys, joined.clone());
        joined
    }

    /// From now on programs are linked on other threads, and a draw whose program is not
    /// there yet is left out instead of waiting for it: something appears a moment late the
    /// first time, where otherwise everything would stop. Returns whether that is possible
    /// here. What is drawn then depends on timing, so tools that compare results do without.
    pub fn link_in_background(&mut self) -> bool {
        if self.compiler.is_none() {
            self.compiler = compiler::Compiler::spawn(std::mem::take(&mut self.spare_contexts));
        }
        self.compiler.is_some()
    }

    /// Takes in the programs the other threads have finished.
    fn arrivals(&mut self) {
        while let Some((key, program)) = self.compiler.as_ref().and_then(|c| c.finished()) {
            self.arrived(key, program);
        }
    }

    /// Takes in a program another thread has finished, or failed to make.
    fn arrived(&mut self, key: compiler::Key, program: Option<glow::Program>) {
        self.awaited.remove(&key);
        if matches!(key, compiler::Key::Kept(_)) {
            return;
        }
        let part = program.map(|p| self.located(p));
        self.parts.insert(key, part);
    }

    /// Keeps linked programs in files under `dir` from now on, and takes from there those
    /// linked before by this driver. Returns whether the driver can give programs back.
    pub fn keep_programs(&mut self, dir: &std::path::Path) -> bool {
        (self.make_current)();
        let gl = &self.gl;
        // SAFETY: the context is current; these queries have no other preconditions.
        let (formats, tag) = unsafe {
            (
                gl.get_parameter_i32(glow::NUM_PROGRAM_BINARY_FORMATS),
                format!(
                    "{}\n{}\n{}\n{}\nprograms of stages",
                    gl.get_parameter_string(glow::VENDOR),
                    gl.get_parameter_string(glow::RENDERER),
                    gl.get_parameter_string(glow::VERSION),
                    env!("CARGO_PKG_VERSION"),
                ),
            )
        };
        self.check("program formats");
        let linked = dir.join(name_of(&[tag.as_bytes()]));
        let sources = dir.join("src");
        if formats <= 0
            || std::fs::create_dir_all(&linked).is_err()
            || std::fs::create_dir_all(&sources).is_err()
        {
            return false;
        }
        // What another driver or renderer linked, and what was kept before programs had
        // folders, is of no use any more.
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path == linked || path == sources {
                continue;
            }
            let _ = if path.is_dir() {
                std::fs::remove_dir_all(&path)
            } else {
                std::fs::remove_file(&path)
            };
        }
        self.kept_programs = Some(KeptPrograms { linked, sources });
        true
    }

    /// From now on the source of every program a draw asks for is written to a file in
    /// `dir`, in the format of the sources [`Renderer::keep_programs`] keeps, whether or not
    /// the driver gives linked programs back: to look at what a game asks for.
    pub fn record_programs(&mut self, dir: &std::path::Path) {
        self.recorded_programs = std::fs::create_dir_all(dir)
            .is_ok()
            .then(|| dir.to_path_buf());
    }

    /// Takes in the programs a game's files foretell (the source of each vertex program and
    /// of each fragment program, as a draw would bring it): [`Renderer::link_kept_sources`]
    /// links them too.
    pub fn foretell(&mut self, vertex: Vec<String>, fragment: Vec<String>) {
        self.foretold = (vertex, fragment);
    }

    /// Links, on the other threads, every program whose source is kept or was foretold and
    /// that this driver has not linked yet (after a new driver or a new version of this
    /// renderer, all of them), and waits for them; `progress` is told how many are done and
    /// how many there are, before the first and after each, and says whether to go on.
    /// Nothing is drawn meanwhile. Returns how many were linked. Without
    /// [`Renderer::link_in_background`] it does nothing.
    pub fn link_kept_sources(&mut self, progress: &mut dyn FnMut(usize, usize) -> bool) -> usize {
        let Some(sources) = self.kept_programs.as_ref().map(|k| k.sources.clone()) else {
            return 0;
        };
        if self.compiler.is_none() {
            return 0;
        }
        let now = std::time::SystemTime::now();
        // Each with whether its source is to be kept.
        let mut jobs = Vec::new();
        let (vertex, fragment) = std::mem::take(&mut self.foretold);
        let mut foretold: Vec<Stages> = Vec::new();
        if self.host.is_some() {
            for source in &vertex {
                foretold.extend([false, true].map(|same| self.vertex_stages(source, same)));
            }
        }
        foretold.extend(fragment.iter().map(|source| self.fragment_stages(source)));
        for stages in foretold {
            if let Some(file) = self.kept_file(&stages).filter(|f| !f.exists()) {
                jobs.push((file, stages, false));
            }
        }
        for entry in std::fs::read_dir(&sources).into_iter().flatten().flatten() {
            let path = entry.path();
            let stale = entry
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|at| now.duration_since(at).ok())
                .is_some_and(|age| age > SOURCES_KEPT_FOR);
            let stages = std::fs::read(&path).ok().and_then(|b| read_stages(&b));
            let file = stages.as_ref().and_then(|s| self.kept_file(s));
            // A file that is not what its name says (cut short, or from another version of
            // the format) goes, as does one nobody has used for a long time.
            let named = file.as_deref().and_then(source_file).as_deref() == Some(path.as_path());
            match (stages, file) {
                (Some(stages), Some(file)) if named && !stale => {
                    if !file.exists() {
                        jobs.push((file, stages, true));
                    }
                }
                _ => {
                    let _ = std::fs::remove_file(&path);
                }
            }
        }
        let total = jobs.len();
        if total == 0 {
            return 0;
        }
        if !progress(0, total) {
            return 0;
        }
        let mut jobs = jobs.into_iter().enumerate();
        let (mut asked, mut done, mut go_on) = (0, 0, true);
        loop {
            // A few at a time, so that being told to stop leaves little still to be made.
            while go_on && asked < done + LINKED_AHEAD {
                let Some((i, (file, stages, keep_source))) = jobs.next() else {
                    break;
                };
                let job = compiler::Job {
                    key: compiler::Key::Kept(i),
                    stages,
                    file: Some(file),
                    keep_source,
                    separable: self.pipelines,
                };
                if self.compiler.as_ref().is_some_and(|c| c.make(job).is_ok()) {
                    asked += 1;
                }
            }
            if done >= asked {
                break;
            }
            // A driver that takes this long over one program has stopped answering.
            let Some((key, program)) = self
                .compiler
                .as_ref()
                .and_then(|c| c.wait(std::time::Duration::from_secs(60)))
            else {
                break;
            };
            match key {
                compiler::Key::Kept(_) => {
                    // Only its file was wanted: the program is taken from there when a
                    // draw needs it.
                    if let Some(program) = program {
                        (self.make_current)();
                        // SAFETY: the context is current and shares the objects of the one
                        // the program was made on; nothing uses the program.
                        unsafe { self.gl.delete_program(program) };
                    }
                    done += 1;
                    go_on &= progress(done, total);
                }
                other => self.arrived(other, program),
            }
        }
        done
    }

    /// The file a program made of `stages` is kept in, if programs are kept.
    fn kept_file(&self, stages: &[(u32, String)]) -> Option<std::path::PathBuf> {
        if let Some(dir) = &self.recorded_programs {
            let bytes = source_bytes(stages);
            let file = dir.join(format!("{}.src", name_of(&[&bytes])));
            if !file.exists() {
                write_whole(&file, &bytes);
            }
        }
        let kept = self.kept_programs.as_ref()?;
        let kinds: Vec<[u8; 4]> = stages.iter().map(|(kind, _)| kind.to_le_bytes()).collect();
        // A program linked for a pipeline is another one than the same shaders linked whole.
        let mut parts: Vec<&[u8]> = vec![if self.pipelines.is_some() {
            b"apart"
        } else {
            b"whole"
        }];
        for ((_, text), kind) in stages.iter().zip(&kinds) {
            parts.push(kind);
            parts.push(text.as_bytes());
        }
        Some(kept.linked.join(format!("{}.bin", name_of(&parts))))
    }

    /// The program kept in `file`, if there is one and the driver still takes it.
    fn load_kept(&self, file: &std::path::Path) -> Option<glow::Program> {
        let bytes = std::fs::read(file).ok()?;
        let rest = bytes.strip_prefix(KEPT_MAGIC)?;
        let (format, buffer) = rest.split_first_chunk::<4>()?;
        let binary = glow::ProgramBinary {
            buffer: buffer.to_vec(),
            format: u32::from_le_bytes(*format),
        };
        let gl = &self.gl;
        // SAFETY: the context is current; the program is created here and deleted again if
        // the driver refuses the bytes, which it reads for their own length.
        let program = unsafe {
            let program = gl.create_program().ok()?;
            if let Some(pipelines) = &self.pipelines {
                pipelines.separable(program);
            }
            gl.program_binary(program, &binary);
            if gl.get_program_link_status(program) {
                Some(program)
            } else {
                gl.delete_program(program);
                None
            }
        };
        // SAFETY: the context is current; reading the error flag clears what a refused
        // program left there.
        unsafe { while gl.get_error() != glow::NO_ERROR {} }
        if program.is_none() {
            // From another driver version, or cut short: it is made again.
            let _ = std::fs::remove_file(file);
        } else if let Some(source) = source_file(file) {
            // Its source is still in use (see `SOURCES_KEPT_FOR`).
            let _ = std::fs::File::options()
                .write(true)
                .open(source)
                .and_then(|f| f.set_modified(std::time::SystemTime::now()));
        }
        program
    }

    /// Where the uniforms of a draw's linked program are, with its texture units set.
    fn located(&self, program: glow::Program) -> Part {
        let gl = &self.gl;
        // SAFETY: the context is current and the program is a linked program of it.
        unsafe {
            gl.use_program(Some(program));
            for (unit, name) in ["tex0", "tex1", "tex2", "lut"].into_iter().enumerate() {
                let location = gl.get_uniform_location(program, name);
                gl.uniform_1_i32(location.as_ref(), unit as i32);
            }
            gl.use_program(None);
            Part {
                program,
                values: gl.get_uniform_location(program, "u"),
                fog: gl.get_uniform_location(program, "fog_lut"),
                constants: gl.get_uniform_location(program, "c"),
                bools: gl.get_uniform_location(program, "bools"),
                place: gl.get_uniform_location(program, "place"),
                depth: gl.get_uniform_location(program, "depth"),
            }
        }
    }

    /// What draws whose vertices are shaded here need, if this context has geometry shaders
    /// (OpenGL ES from 3.2) and pipelines.
    fn setup_host(&self) -> Option<Host> {
        let gl = &self.gl;
        let version = gl.version();
        if self.profile == Profile::Es3 && (version.major, version.minor) < (3, 2) {
            return None;
        }
        self.pipelines.as_ref()?;
        // SAFETY: the context is current; the calls create objects of it and tie the index
        // buffer to the vertex array, then restore the binding every other draw relies on.
        unsafe {
            let host = Host {
                vertex_array: gl.create_vertex_array().ok()?,
                vertex_buffer: gl.create_buffer().ok()?,
                index_buffer: gl.create_buffer().ok()?,
                attributes: (0, 0),
            };
            gl.bind_vertex_array(Some(host.vertex_array));
            gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(host.index_buffer));
            gl.bind_vertex_array(self.vertex_array);
            Some(host)
        }
    }

    /// Creates a texture of the given size and internal format with undefined contents.
    fn new_texture(&self, width: usize, height: usize, depth: bool) -> Option<glow::Texture> {
        let gl = &self.gl;
        let (internal, format, kind) = if depth {
            (
                glow::DEPTH24_STENCIL8,
                glow::DEPTH_STENCIL,
                glow::UNSIGNED_INT_24_8,
            )
        } else {
            (glow::RGBA8, glow::RGBA, glow::UNSIGNED_BYTE)
        };
        // SAFETY: the context is current; no pixel data is passed, so nothing is read from
        // memory.
        unsafe {
            let texture = gl.create_texture().ok()?;
            gl.bind_texture(glow::TEXTURE_2D, Some(texture));
            gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                internal as i32,
                width as i32,
                height as i32,
                0,
                format,
                kind,
                glow::PixelUnpackData::Slice(None),
            );
            for parameter in [glow::TEXTURE_MIN_FILTER, glow::TEXTURE_MAG_FILTER] {
                gl.tex_parameter_i32(glow::TEXTURE_2D, parameter, glow::NEAREST as i32);
            }
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAX_LEVEL, 0);
            Some(texture)
        }
    }

    /// The staging textures for targets of `width` by `height`, created on first use.
    fn staging(&mut self, width: usize, height: usize) -> Option<&Staging> {
        if !self.staging.contains_key(&(width, height)) {
            let color = self.new_texture(width, height, false)?;
            let depth = self.new_texture(width, height, true)?;
            let converted = self.new_texture(width, height, false)?;
            let gl = &self.gl;
            // SAFETY: the context is current; the textures were created just above and each
            // framebuffer gets an attachment of the kind it is used for.
            let (color_fbo, depth_fbo, converted_fbo) = unsafe {
                let converted_fbo = gl.create_framebuffer().ok()?;
                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(converted_fbo));
                gl.framebuffer_texture_2d(
                    glow::FRAMEBUFFER,
                    glow::COLOR_ATTACHMENT0,
                    glow::TEXTURE_2D,
                    Some(converted),
                    0,
                );
                let color_fbo = gl.create_framebuffer().ok()?;
                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(color_fbo));
                gl.framebuffer_texture_2d(
                    glow::FRAMEBUFFER,
                    glow::COLOR_ATTACHMENT0,
                    glow::TEXTURE_2D,
                    Some(color),
                    0,
                );
                let depth_fbo = gl.create_framebuffer().ok()?;
                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(depth_fbo));
                gl.draw_buffers(&[glow::NONE]);
                gl.read_buffer(glow::NONE);
                gl.framebuffer_texture_2d(
                    glow::FRAMEBUFFER,
                    glow::DEPTH_STENCIL_ATTACHMENT,
                    glow::TEXTURE_2D,
                    Some(depth),
                    0,
                );
                (color_fbo, depth_fbo, converted_fbo)
            };
            self.staging.insert(
                (width, height),
                Staging {
                    color,
                    color_fbo,
                    depth,
                    depth_fbo,
                    converted,
                    converted_fbo,
                },
            );
        }
        self.staging.get(&(width, height))
    }

    /// The surface for `addr` in `map`, replaced if its size changed. Returns its texture and
    /// whether it was created just now.
    fn surface(
        &mut self,
        depth: bool,
        addr: u32,
        width: usize,
        height: usize,
    ) -> Option<(glow::Texture, bool)> {
        let map = if depth { &self.depth } else { &self.color };
        if let Some(s) = map.get(&addr) {
            if (s.width, s.height) == (width, height) {
                return Some((s.texture, false));
            }
            // SAFETY: the context is current and the textures belong to it; the entry that
            // names them is replaced below.
            unsafe {
                self.gl.delete_texture(s.texture);
                if let Some((view, _)) = s.view {
                    self.gl.delete_texture(view);
                }
            }
        }
        let texture = self.new_texture(width * self.scale, height * self.scale, depth)?;
        let surface = Surface {
            width,
            height,
            texture,
            version: 0,
            view: None,
        };
        if depth {
            self.depth.insert(addr, surface);
        } else {
            self.color.insert(addr, surface);
        }
        Some((texture, true))
    }

    /// Copies between a staging texture and a large surface (`to_surface`) or back, colour or
    /// depth and stencil.
    fn copy(
        &self,
        staging: (glow::Framebuffer, usize, usize),
        surface: glow::Texture,
        depth: bool,
        to_surface: bool,
    ) {
        let gl = &self.gl;
        let (small_fbo, width, height) = staging;
        let (w, h) = (width as i32, height as i32);
        let (bw, bh) = ((width * self.scale) as i32, (height * self.scale) as i32);
        let (big_fbo, attachment, mask, filter) = if depth {
            (
                self.depth_fbo,
                glow::DEPTH_STENCIL_ATTACHMENT,
                glow::DEPTH_BUFFER_BIT | glow::STENCIL_BUFFER_BIT,
                glow::NEAREST,
            )
        } else if to_surface {
            (
                self.color_fbo,
                glow::COLOR_ATTACHMENT0,
                glow::COLOR_BUFFER_BIT,
                glow::NEAREST,
            )
        } else {
            // Shrinking averages the surface's pixels.
            (
                self.color_fbo,
                glow::COLOR_ATTACHMENT0,
                glow::COLOR_BUFFER_BIT,
                glow::LINEAR,
            )
        };
        // SAFETY: the context is current; both framebuffers and the texture are live objects of
        // it, and the rectangles are the full sizes the textures were created with.
        unsafe {
            gl.disable(glow::SCISSOR_TEST);
            gl.bind_framebuffer(glow::FRAMEBUFFER, big_fbo);
            gl.framebuffer_texture_2d(
                glow::FRAMEBUFFER,
                attachment,
                glow::TEXTURE_2D,
                Some(surface),
                0,
            );
            if to_surface {
                gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(small_fbo));
                gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, big_fbo);
                gl.blit_framebuffer(0, 0, w, h, 0, 0, bw, bh, mask, filter);
            } else {
                gl.bind_framebuffer(glow::READ_FRAMEBUFFER, big_fbo);
                gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(small_fbo));
                gl.blit_framebuffer(0, 0, bw, bh, 0, 0, w, h, mask, filter);
            }
        }
        self.check(if depth { "depth copy" } else { "colour copy" });
    }

    /// Adds the time since `start` to an operation's total (when debugging).
    fn spend(&mut self, operation: usize, start: std::time::Instant) {
        if self.debug {
            // The driver may still be working: wait for it so the time lands where it is spent.
            // SAFETY: the context is current (callers have just used it).
            unsafe { self.gl.finish() };
            self.spent[operation].1 += start.elapsed();
            self.spent[operation].2 += 1;
        }
    }

    /// With `KITSUNE_GL_DEBUG` set, reports any OpenGL error raised since the last check.
    fn check(&self, what: &str) {
        if !self.debug {
            return;
        }
        // SAFETY: the context is current (callers have just used it); reading the error flag
        // has no other preconditions.
        let error = unsafe { self.gl.get_error() };
        if error != glow::NO_ERROR {
            eprintln!("kitsune-gl: OpenGL error {error:#x} after {what}");
        }
    }

    /// Attaches the current surfaces to the framebuffer draws go to.
    fn attach(&self) {
        let gl = &self.gl;
        let color = self
            .current_color
            .and_then(|a| self.color.get(&a))
            .map(|s| s.texture);
        let depth = self
            .current_depth
            .and_then(|a| self.depth.get(&a))
            .map(|s| s.texture);
        // SAFETY: the context is current; the textures, when present, are live surfaces.
        unsafe {
            gl.bind_framebuffer(glow::FRAMEBUFFER, self.draw_fbo);
            gl.framebuffer_texture_2d(
                glow::FRAMEBUFFER,
                glow::COLOR_ATTACHMENT0,
                glow::TEXTURE_2D,
                color,
                0,
            );
            gl.framebuffer_texture_2d(
                glow::FRAMEBUFFER,
                glow::DEPTH_STENCIL_ATTACHMENT,
                glow::TEXTURE_2D,
                depth,
                0,
            );
        }
    }

    /// The OpenGL texture for a decoded texture, uploaded on first use.
    fn texture(&mut self, texture: &Arc<Texture>) -> Option<glow::Texture> {
        let key = Arc::as_ptr(texture) as usize;
        if let Some((weak, uploaded)) = self.textures.get(&key) {
            if weak.upgrade().is_some_and(|t| Arc::ptr_eq(&t, texture)) {
                return Some(*uploaded);
            }
            // SAFETY: the context is current; the texture is ours and its entry is replaced.
            unsafe { self.gl.delete_texture(*uploaded) };
        }
        let start = std::time::Instant::now();
        let pixels = texture.rgba8();
        let gl = &self.gl;
        // SAFETY: the context is current; `pixels` holds width * height RGBA pixels, which is
        // what the call reads with an unpack alignment of 1.
        let uploaded = unsafe {
            let uploaded = gl.create_texture().ok()?;
            gl.bind_texture(glow::TEXTURE_2D, Some(uploaded));
            gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                glow::RGBA8 as i32,
                texture.width as i32,
                texture.height as i32,
                0,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(Some(&pixels)),
            );
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAX_LEVEL, 0);
            uploaded
        };
        self.textures
            .insert(key, (Arc::downgrade(texture), uploaded));
        kitsune_gpu::pica::spent(kitsune_gpu::pica::TEXTURE_UPLOAD, start);
        self.spend(T_TEXTURES, start);
        Some(uploaded)
    }

    /// The depth and stencil surface at `addr` as an RGBA texture of the same (full) size
    /// (see [`Renderer::depth_to_color`] for the layout), converted once per change of the
    /// surface.
    fn depth_view(&mut self, addr: u32) -> Option<glow::Texture> {
        let s = self.depth.get(&addr)?;
        if let Some((view, version)) = s.view
            && version == s.version
        {
            return Some(view);
        }
        let start = std::time::Instant::now();
        let (w, h) = (s.width * self.scale, s.height * self.scale);
        let (texture, version, old) = (s.texture, s.version, s.view.map(|(view, _)| view));
        let view = match old {
            Some(view) => view,
            None => self.new_texture(w, h, false)?,
        };
        self.depth_to_color(texture, view, w, h)?;
        self.spend(T_DEPTH_VIEW, start);
        if let Some(s) = self.depth.get_mut(&addr) {
            s.view = Some((view, version));
        }
        Some(view)
    }

    /// The sampler object for a texture unit's sampling state.
    fn sampler(&mut self, s: &Sampler) -> Option<glow::Sampler> {
        let wrap = |w: Wrap| match w {
            // The fragment program replaces what lies outside the border itself.
            Wrap::ClampToEdge | Wrap::ClampToBorder => glow::CLAMP_TO_EDGE,
            Wrap::Repeat => glow::REPEAT,
            Wrap::MirroredRepeat => glow::MIRRORED_REPEAT,
        };
        let key = (wrap(s.wrap_s), wrap(s.wrap_t), s.linear);
        if let Some(sampler) = self.samplers.get(&key) {
            return Some(*sampler);
        }
        let gl = &self.gl;
        let filter = if s.linear {
            glow::LINEAR
        } else {
            glow::NEAREST
        };
        // SAFETY: the context is current; the sampler is created here.
        let sampler = unsafe {
            let sampler = gl.create_sampler().ok()?;
            gl.sampler_parameter_i32(sampler, glow::TEXTURE_WRAP_S, wrap(s.wrap_s) as i32);
            gl.sampler_parameter_i32(sampler, glow::TEXTURE_WRAP_T, wrap(s.wrap_t) as i32);
            gl.sampler_parameter_i32(sampler, glow::TEXTURE_MIN_FILTER, filter as i32);
            gl.sampler_parameter_i32(sampler, glow::TEXTURE_MAG_FILTER, filter as i32);
            sampler
        };
        self.samplers.insert(key, sampler);
        Some(sampler)
    }

    /// The lighting tables as a 256x24 texture of `[value, difference]` pairs.
    fn lighting_tables(&mut self, tables: &Arc<Luts>) -> Option<glow::Texture> {
        if let Some((weak, texture)) = &self.lighting {
            if weak.upgrade().is_some_and(|t| Arc::ptr_eq(&t, tables)) {
                return Some(*texture);
            }
            // SAFETY: the context is current; the texture is ours and is replaced below.
            unsafe { self.gl.delete_texture(*texture) };
            self.lighting = None;
        }
        let floats: Vec<f32> = tables.iter().flatten().flatten().copied().collect();
        let gl = &self.gl;
        // SAFETY: the context is current; `floats` holds 256 * 24 pairs of floats, exactly what
        // the upload reads, and viewing them as bytes is sound (see `bytes_of`).
        let texture = unsafe {
            let texture = gl.create_texture().ok()?;
            gl.bind_texture(glow::TEXTURE_2D, Some(texture));
            gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                glow::RG32F as i32,
                256,
                tables.len() as i32,
                0,
                glow::RG,
                glow::FLOAT,
                glow::PixelUnpackData::Slice(Some(bytes_of(&floats))),
            );
            for parameter in [glow::TEXTURE_MIN_FILTER, glow::TEXTURE_MAG_FILTER] {
                gl.tex_parameter_i32(glow::TEXTURE_2D, parameter, glow::NEAREST as i32);
            }
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAX_LEVEL, 0);
            texture
        };
        self.lighting = Some((Arc::downgrade(tables), texture));
        Some(texture)
    }

    /// Deletes the textures whose decoded sources no longer exist.
    fn collect_textures(&mut self) {
        let gl = &self.gl;
        self.textures.retain(|_, (weak, texture)| {
            let alive = weak.strong_count() > 0;
            if !alive {
                // SAFETY: the context is current (this runs inside `draw`); the texture is ours
                // and its entry is removed with it.
                unsafe { gl.delete_texture(*texture) };
            }
            alive
        });
    }

    /// Reads the staging colour texture of the given size.
    fn read_staging_color(
        &self,
        fbo: glow::Framebuffer,
        width: usize,
        height: usize,
    ) -> Vec<[u8; 4]> {
        let mut pixels = vec![[0u8; 4]; width * height];
        let gl = &self.gl;
        // SAFETY: the context is current; the destination holds width * height RGBA pixels,
        // which is what the call writes with a pack alignment of 1.
        unsafe {
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(fbo));
            gl.read_pixels(
                0,
                0,
                width as i32,
                height as i32,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelPackData::Slice(Some(pixels.as_flattened_mut())),
            );
        }
        pixels
    }
}

/// A number whose bytes OpenGL takes as they are: no padding, every bit pattern valid.
trait Plain: Copy {}
impl Plain for f32 {}
impl Plain for u32 {}

/// The bytes of a slice of numbers, for handing vertex, index and table data to OpenGL.
fn bytes_of<T: Plain>(numbers: &[T]) -> &[u8] {
    // SAFETY: a `Plain` type has no padding and every bit pattern is a valid `u8`; the pointer
    // and the length describe exactly the memory of `numbers`, which stays borrowed for the
    // lifetime of the result, and `u8` has no alignment requirement.
    unsafe {
        std::slice::from_raw_parts(
            numbers.as_ptr().cast::<u8>(),
            std::mem::size_of_val(numbers),
        )
    }
}

impl Renderer {
    fn do_bind_color(
        &mut self,
        addr: u32,
        width: usize,
        height: usize,
        upload: Option<&[[u8; 4]]>,
        fill: Option<[u8; 4]>,
    ) {
        (self.make_current)();
        let Some((texture, created)) = self.surface(false, addr, width, height) else {
            return;
        };
        if let Some(pixel) = fill {
            let [r, g, b, a] = pixel.map(|c| f32::from(c) / 255.0);
            let gl = &self.gl;
            // SAFETY: the context is current; the framebuffer and the texture are live objects
            // of it. Each component is a multiple of 1/255, which an 8-bit surface stores as
            // the byte it came from.
            unsafe {
                gl.bind_framebuffer(glow::FRAMEBUFFER, self.color_fbo);
                gl.framebuffer_texture_2d(
                    glow::FRAMEBUFFER,
                    glow::COLOR_ATTACHMENT0,
                    glow::TEXTURE_2D,
                    Some(texture),
                    0,
                );
                gl.disable(glow::SCISSOR_TEST);
                gl.color_mask(true, true, true, true);
                gl.clear_color(r, g, b, a);
                gl.clear(glow::COLOR_BUFFER_BIT);
            }
            self.check("colour fill");
        }
        let upload = if fill.is_some() { None } else { upload };
        let created = created && fill.is_none();
        let zeroes;
        let pixels = match upload {
            Some(pixels) if pixels.len() == width * height => Some(pixels),
            // A surface that should exist and does not starts out black.
            _ if created => {
                zeroes = vec![[0u8; 4]; width * height];
                Some(&zeroes[..])
            }
            _ => None,
        };
        if let Some(pixels) = pixels
            && let Some((small, fbo)) = self.staging(width, height).map(|s| (s.color, s.color_fbo))
        {
            // SAFETY: the context is current; `pixels` holds width * height RGBA pixels, the
            // size of the staging texture.
            unsafe {
                self.gl.bind_texture(glow::TEXTURE_2D, Some(small));
                self.gl.tex_sub_image_2d(
                    glow::TEXTURE_2D,
                    0,
                    0,
                    0,
                    width as i32,
                    height as i32,
                    glow::RGBA,
                    glow::UNSIGNED_BYTE,
                    glow::PixelUnpackData::Slice(Some(pixels.as_flattened())),
                );
            }
            self.copy((fbo, width, height), texture, false, true);
        }
        self.current_color = Some(addr);
        // A depth surface of another size cannot stay attached next to this one.
        if let Some(d) = self.current_depth.and_then(|a| self.depth.get(&a))
            && (d.width, d.height) != (width, height)
        {
            self.current_depth = None;
        }
        self.attach();
    }

    fn do_bind_depth(
        &mut self,
        target: Option<(u32, usize, usize)>,
        upload: Option<&[u32]>,
        fill: Option<u32>,
    ) {
        (self.make_current)();
        let Some((addr, width, height)) = target else {
            if self.current_depth.take().is_some() {
                self.attach();
            }
            return;
        };
        let Some((texture, created)) = self.surface(true, addr, width, height) else {
            return;
        };
        // Only the two ends of the depth range are set this way: every depth format stores
        // them exactly.
        let fill = fill.filter(|v| matches!(v & 0xFF_FFFF, 0 | 0xFF_FFFF));
        if let Some(value) = fill {
            let gl = &self.gl;
            // SAFETY: the context is current; the framebuffer and the texture are live objects
            // of it.
            unsafe {
                gl.bind_framebuffer(glow::FRAMEBUFFER, self.depth_fbo);
                gl.framebuffer_texture_2d(
                    glow::FRAMEBUFFER,
                    glow::DEPTH_STENCIL_ATTACHMENT,
                    glow::TEXTURE_2D,
                    Some(texture),
                    0,
                );
                gl.disable(glow::SCISSOR_TEST);
                gl.depth_mask(true);
                gl.stencil_mask(0xFF);
                gl.clear_depth_f32(if value & 0xFF_FFFF == 0 { 0.0 } else { 1.0 });
                gl.clear_stencil((value >> 24) as i32);
                gl.clear(glow::DEPTH_BUFFER_BIT | glow::STENCIL_BUFFER_BIT);
            }
            self.check("depth fill");
            if let Some(s) = self.depth.get_mut(&addr) {
                s.version += 1;
            }
        }
        let upload = if fill.is_some() { None } else { upload };
        let created = created && fill.is_none();
        // OpenGL packs depth above stencil; the console's layout is the other way round.
        let packed: Option<Vec<u32>> = match upload {
            Some(values) if values.len() == width * height => {
                Some(values.iter().map(|v| v.rotate_left(8)).collect())
            }
            _ if created => Some(vec![0; width * height]),
            _ => None,
        };
        if let Some(packed) = packed
            && let Some((small, fbo)) = self.staging(width, height).map(|s| (s.depth, s.depth_fbo))
        {
            let bytes: Vec<u8> = packed.iter().flat_map(|v| v.to_ne_bytes()).collect();
            // SAFETY: the context is current; `bytes` holds width * height 32-bit values, the
            // size of the staging texture.
            unsafe {
                self.gl.bind_texture(glow::TEXTURE_2D, Some(small));
                self.gl.tex_sub_image_2d(
                    glow::TEXTURE_2D,
                    0,
                    0,
                    0,
                    width as i32,
                    height as i32,
                    glow::DEPTH_STENCIL,
                    glow::UNSIGNED_INT_24_8,
                    glow::PixelUnpackData::Slice(Some(&bytes)),
                );
            }
            self.copy((fbo, width, height), texture, true, true);
            if let Some(s) = self.depth.get_mut(&addr) {
                s.version += 1;
            }
        }
        let fits = self
            .current_color
            .and_then(|a| self.color.get(&a))
            .is_none_or(|c| (c.width, c.height) == (width, height));
        self.current_depth = fits.then_some(addr);
        self.attach();
    }

    fn do_draw(&mut self, d: &Draw<'_>) {
        (self.make_current)();
        let Some((width, height)) = self
            .current_color
            .and_then(|a| self.color.get(&a))
            .map(|s| (s.width, s.height))
        else {
            return;
        };
        self.draws += 1;
        if self.draws.is_multiple_of(512) {
            self.collect_textures();
        }
        self.arrivals();
        if d.host.is_some() && self.host.is_none() {
            return;
        }
        let keys = (
            match &d.host {
                Some(h) => compiler::Key::Vertex(h.program.id, h.same_side),
                None => compiler::Key::Plain,
            },
            compiler::Key::Fragment(d.program.id),
        );
        // Both are asked for before the draw is given up, so that neither waits for the other.
        let fragment = self.part(keys.1, d);
        let vertex = if self.pipelines.is_some() {
            self.part(keys.0, d)
        } else {
            fragment.clone()
        };
        let between = match keys.0 {
            compiler::Key::Vertex(_, true) => match self.part(compiler::Key::Between, d) {
                Some(part) => Some(part.program),
                None => return,
            },
            _ => None,
        };
        let (Some(vertex), Some(fragment)) = (vertex, fragment) else {
            return;
        };
        let pipelines = self.pipelines;
        // The first draw with two programs makes the driver finish joining them, and the
        // driver of a phone does that one at a time with whatever the other threads are
        // linking: the draw would wait for them. It is left out until they are done.
        if pipelines.is_some() && !self.joined.contains_key(&keys) && !self.awaited.is_empty() {
            return;
        }
        // What the draw is made with: the programs of its pipeline, or the one program.
        let (pipeline, vertex, fragment) = match pipelines {
            Some(_) => match self.join(keys, &vertex, between, &fragment) {
                Some(joined) => (Some(joined.pipeline), joined.vertex, joined.fragment),
                None => return,
            },
            None => (None, vertex, fragment),
        };
        let host = d.host.as_ref();
        // How the vertex array of such a draw is laid out now, and how this draw needs it.
        let attributes = self.host.as_ref().map_or((0, 0), |h| h.attributes);
        let wanted = d.host.as_ref().map_or(0, |h| h.program.inputs.len());
        let clip_distances = self.profile.depth_clamp();
        let objects = self
            .host
            .as_ref()
            .map(|h| (h.vertex_array, h.vertex_buffer));
        let mut units = [None; 3];
        for (unit, slot) in units.iter_mut().enumerate() {
            if let Some((source, sampler)) = &d.textures[unit] {
                let texture = match *source {
                    TextureSource::Decoded(texture) => self.texture(texture),
                    TextureSource::Color(addr) => self.color.get(&addr).map(|s| s.texture),
                    TextureSource::Depth(addr) => self.depth_view(addr),
                };
                *slot = texture.zip(self.sampler(sampler));
            }
        }
        let tables = d.lighting_tables.and_then(|t| self.lighting_tables(t));
        let has_depth = self.current_depth.is_some();
        if (d.depth_write || d.stencil.is_some_and(|s| s.write_mask != 0))
            && let Some(s) = self.current_depth.and_then(|a| self.depth.get_mut(&a))
        {
            s.version += 1;
        }
        let scale = self.scale as i32;
        let gl = &self.gl;
        // SAFETY: the context is current. Every object named is a live object of it, created by
        // this renderer. The uniform, vertex and index slices are read for their own lengths
        // only (`bytes_of` covers the buffer uploads), and the vertex count drawn is the
        // number of whole vertices uploaded just before. Where the renderer shades the
        // vertices, the attributes are set up for exactly the registers uploaded per vertex,
        // and the indices drawn are those uploaded just before, which `HostVertices` says
        // are positions among those vertices.
        unsafe {
            gl.bind_framebuffer(glow::FRAMEBUFFER, self.draw_fbo);
            gl.viewport(0, 0, width as i32 * scale, height as i32 * scale);
            gl.enable(glow::SCISSOR_TEST);
            let [x, y, w, h] = d.scissor.map(|v| v * scale);
            gl.scissor(x, y, w, h);
            // With a pipeline no program is in use and each program is given its own
            // uniforms; without, the one program is.
            match (&pipelines, pipeline) {
                (Some(pipelines), Some(pipeline)) => {
                    gl.use_program(None);
                    pipelines.bind(pipeline);
                }
                _ => gl.use_program(Some(fragment.program)),
            }
            let apart = pipeline.is_some();
            let set = |part: &Part, at: &Option<glow::UniformLocation>, size, v: &[f32]| {
                let at = at.as_ref();
                match (apart, size) {
                    (true, 2) => gl.program_uniform_2_f32_slice(part.program, at, v),
                    (true, 3) => gl.program_uniform_3_f32_slice(part.program, at, v),
                    (true, _) => gl.program_uniform_4_f32_slice(part.program, at, v),
                    (false, 2) => gl.uniform_2_f32_slice(at, v),
                    (false, 3) => gl.uniform_3_f32_slice(at, v),
                    (false, _) => gl.uniform_4_f32_slice(at, v),
                }
            };
            if !d.uniforms.is_empty() {
                set(&fragment, &fragment.values, 4, d.uniforms.as_flattened());
            }
            if let Some(fog) = d.fog_table {
                set(&fragment, &fragment.fog, 2, fog.as_flattened());
            }
            for (unit, slot) in units.iter().enumerate() {
                gl.active_texture(glow::TEXTURE0 + unit as u32);
                gl.bind_texture(glow::TEXTURE_2D, slot.map(|(t, _)| t));
                gl.bind_sampler(unit as u32, slot.map(|(_, s)| s));
            }
            gl.active_texture(glow::TEXTURE3);
            gl.bind_texture(glow::TEXTURE_2D, tables);
            gl.bind_sampler(3, None);
            gl.active_texture(glow::TEXTURE0);
            match d.depth_test.filter(|_| has_depth) {
                Some(func) => {
                    gl.enable(glow::DEPTH_TEST);
                    gl.depth_func(COMPARE[(func & 7) as usize]);
                    gl.depth_mask(d.depth_write);
                }
                None => gl.disable(glow::DEPTH_TEST),
            }
            match d.stencil.filter(|_| has_depth) {
                Some(s) => {
                    gl.enable(glow::STENCIL_TEST);
                    gl.stencil_func(COMPARE[(s.func & 7) as usize], s.reference as i32, s.mask);
                    let [fail, depth_fail, pass] = s.ops.map(|op| STENCIL_OP[(op & 7) as usize]);
                    gl.stencil_op(fail, depth_fail, pass);
                    gl.stencil_mask(s.write_mask);
                }
                None => gl.disable(glow::STENCIL_TEST),
            }
            let [r, g, b, a] = d.color_mask;
            gl.color_mask(r, g, b, a);
            match &d.blend {
                Some(blend) => {
                    gl.enable(glow::BLEND);
                    let [rgb, alpha] = blend.equations.map(|e| BLEND_EQUATION[(e & 7) as usize]);
                    gl.blend_equation_separate(rgb, alpha);
                    let [sc, dc, sa, da] = blend.factors.map(|f| BLEND_FACTOR[(f & 15) as usize]);
                    gl.blend_func_separate(sc, dc, sa, da);
                    let [r, g, b, a] = blend.color;
                    gl.blend_color(r, g, b, a);
                }
                None => gl.disable(glow::BLEND),
            }
            if let (Some(h), Some((vertex_array, vertex_buffer))) = (host, objects) {
                set(&vertex, &vertex.constants, 4, h.constants.as_flattened());
                if apart {
                    let at = vertex.bools.as_ref();
                    gl.program_uniform_1_i32(vertex.program, at, h.bools.into());
                } else {
                    gl.uniform_1_i32(vertex.bools.as_ref(), h.bools.into());
                }
                set(&vertex, &vertex.place, 4, &h.place);
                set(&vertex, &vertex.depth, 3, &h.depth);
                gl.bind_vertex_array(Some(vertex_array));
                gl.bind_buffer(glow::ARRAY_BUFFER, Some(vertex_buffer));
                match h.inputs {
                    HostInputs::Floats(floats) => {
                        gl.buffer_data_u8_slice(
                            glow::ARRAY_BUFFER,
                            bytes_of(floats),
                            glow::STREAM_DRAW,
                        );
                        if attributes != (wanted, wanted) {
                            // Each register the program reads is four floats, one after
                            // another.
                            for location in 0..wanted.max(attributes.0) {
                                if location < wanted {
                                    gl.enable_vertex_attrib_array(location as u32);
                                    gl.vertex_attrib_pointer_f32(
                                        location as u32,
                                        4,
                                        glow::FLOAT,
                                        false,
                                        (wanted * 16) as i32,
                                        (location * 16) as i32,
                                    );
                                } else {
                                    gl.disable_vertex_attrib_array(location as u32);
                                }
                            }
                        }
                    }
                    HostInputs::Bytes(bytes, places) => {
                        gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, bytes, glow::STREAM_DRAW);
                        // The numbers are read where the game stored them: the conversion to
                        // float and the missing components (0, 0, 1) are the vertex array's.
                        for location in 0..wanted.max(attributes.0) {
                            let at = location as u32;
                            match places.get(location).filter(|_| location < wanted) {
                                Some(&HostInput::Stored {
                                    offset,
                                    stride,
                                    kind,
                                    count,
                                }) => {
                                    gl.enable_vertex_attrib_array(at);
                                    gl.vertex_attrib_pointer_f32(
                                        at,
                                        i32::from(count.clamp(1, 4)),
                                        match kind {
                                            HostNumber::I8 => glow::BYTE,
                                            HostNumber::U8 => glow::UNSIGNED_BYTE,
                                            HostNumber::I16 => glow::SHORT,
                                            HostNumber::F32 => glow::FLOAT,
                                        },
                                        false,
                                        stride as i32,
                                        offset as i32,
                                    );
                                }
                                Some(&HostInput::Fixed([x, y, z, w])) => {
                                    gl.disable_vertex_attrib_array(at);
                                    gl.vertex_attrib_4_f32(at, x, y, z, w);
                                }
                                None => gl.disable_vertex_attrib_array(at),
                            }
                        }
                    }
                }
                gl.buffer_data_u8_slice(
                    glow::ELEMENT_ARRAY_BUFFER,
                    bytes_of(h.indices),
                    glow::STREAM_DRAW,
                );
                if let Some(clockwise) = h.cull_clockwise {
                    gl.enable(glow::CULL_FACE);
                    gl.front_face(glow::CCW);
                    gl.cull_face(if clockwise { glow::BACK } else { glow::FRONT });
                }
                if clip_distances {
                    gl.enable(glow::CLIP_DISTANCE0);
                    gl.enable(glow::CLIP_DISTANCE1);
                }
                gl.draw_elements(
                    glow::TRIANGLES,
                    h.indices.len() as i32,
                    glow::UNSIGNED_INT,
                    0,
                );
                gl.disable(glow::CULL_FACE);
                if clip_distances {
                    gl.disable(glow::CLIP_DISTANCE0);
                    gl.disable(glow::CLIP_DISTANCE1);
                }
            } else {
                gl.bind_vertex_array(self.vertex_array);
                gl.bind_buffer(glow::ARRAY_BUFFER, self.vertex_buffer);
                gl.buffer_data_u8_slice(
                    glow::ARRAY_BUFFER,
                    bytes_of(d.vertices),
                    glow::STREAM_DRAW,
                );
                gl.draw_arrays(
                    glow::TRIANGLES,
                    0,
                    (d.vertices.len() / VERTEX_FLOATS) as i32,
                );
            }
            // Copies between surfaces must not be masked by this draw's state.
            gl.color_mask(true, true, true, true);
            gl.depth_mask(true);
            gl.stencil_mask(0xFF);
        }
        if let (Some(h), Some(host)) = (self.host.as_mut(), &d.host) {
            // After the game's own buffers nothing is where a draw of floats expects it.
            h.attributes = match host.inputs {
                HostInputs::Floats(_) => (wanted, wanted),
                HostInputs::Bytes(..) => (wanted, usize::MAX),
            };
        }
        self.check("draw");
    }

    fn do_read_color(&mut self) -> Vec<[u8; 4]> {
        (self.make_current)();
        let Some((texture, width, height)) = self
            .current_color
            .and_then(|a| self.color.get(&a))
            .map(|s| (s.texture, s.width, s.height))
        else {
            return Vec::new();
        };
        let Some(fbo) = self.staging(width, height).map(|s| s.color_fbo) else {
            return vec![[0; 4]; width * height];
        };
        self.copy((fbo, width, height), texture, false, false);
        self.read_staging_color(fbo, width, height)
    }

    fn do_read_depth(&mut self) -> Vec<u32> {
        (self.make_current)();
        let Some((texture, width, height)) = self
            .current_depth
            .and_then(|a| self.depth.get(&a))
            .map(|s| (s.texture, s.width, s.height))
        else {
            return Vec::new();
        };
        let Some((fbo, small, converted, converted_fbo)) = self
            .staging(width, height)
            .map(|s| (s.depth_fbo, s.depth, s.converted, s.converted_fbo))
        else {
            return vec![0; width * height];
        };
        self.copy((fbo, width, height), texture, true, false);
        if self
            .depth_to_color(small, converted, width, height)
            .is_none()
        {
            return vec![0; width * height];
        }
        // The console keeps the stencil in the top byte, above 24 bits of depth.
        self.read_staging_color(converted_fbo, width, height)
            .into_iter()
            .map(u32::from_be_bytes)
            .collect()
    }

    fn do_read_color_scaled(
        &mut self,
        addr: u32,
        width: usize,
        height: usize,
        first_row: usize,
        rows: usize,
    ) -> Option<Vec<u8>> {
        (self.make_current)();
        let surface = self.color.get(&addr)?;
        if (surface.width, surface.height) != (width, height) || first_row + rows > height {
            return None;
        }
        let (w, h) = (width * self.scale, rows * self.scale);
        let mut pixels = vec![0u8; w * h * 4];
        let gl = &self.gl;
        // SAFETY: the context is current; the surface is a live texture that holds the rows
        // asked for (checked above), and `pixels` holds w by h RGBA pixels.
        unsafe {
            gl.bind_framebuffer(glow::FRAMEBUFFER, self.color_fbo);
            gl.framebuffer_texture_2d(
                glow::FRAMEBUFFER,
                glow::COLOR_ATTACHMENT0,
                glow::TEXTURE_2D,
                Some(surface.texture),
                0,
            );
            gl.read_pixels(
                0,
                (first_row * self.scale) as i32,
                w as i32,
                h as i32,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelPackData::Slice(Some(&mut pixels)),
            );
        }
        Some(pixels)
    }
}

impl Renderer {
    /// A colour texture of the given size with a framebuffer on it: `old` if it is that size,
    /// otherwise a new one in its place.
    fn kept_target(&self, old: Option<Kept>, width: usize, height: usize) -> Option<Kept> {
        if let Some(kept) = old.filter(|k| (k.width, k.height) == (width, height)) {
            return Some(kept);
        }
        let texture = self.new_texture(width, height, false)?;
        let gl = &self.gl;
        // SAFETY: the context is current; the old objects, when there are any, belong to this
        // renderer and nothing else names them; the new texture is live and of colour format.
        unsafe {
            if let Some(old) = old {
                gl.delete_framebuffer(old.fbo);
                gl.delete_texture(old.texture);
            }
            let fbo = gl.create_framebuffer().ok()?;
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fbo));
            gl.framebuffer_texture_2d(
                glow::FRAMEBUFFER,
                glow::COLOR_ATTACHMENT0,
                glow::TEXTURE_2D,
                Some(texture),
                0,
            );
            Some(Kept {
                texture,
                fbo,
                width,
                height,
            })
        }
    }

    fn do_keep_screen(&mut self, key: u32, source: &ScreenSource) -> Option<()> {
        (self.make_current)();
        let present = self.present?;
        let surface = self.color.get(&source.addr)?;
        let (sx, sy) = source.shrink;
        if (surface.width, surface.height) != (source.target_width, source.target_height)
            || sx == 0
            || sy == 0
            || source.width * sx > surface.width
            || source.first_row + source.rows * sy > surface.height
        {
            return None;
        }
        let texture = surface.texture;
        let (width, height) = (source.rows * self.scale, source.width * self.scale);
        // Into the texture that was not handed out last.
        let spare = self.spare.remove(&key);
        let kept = self.kept_target(spare, width, height)?;
        if let Some(last) = self.kept.insert(key, kept) {
            self.spare.insert(key, last);
        }
        let gl = &self.gl;
        // SAFETY: the context is current; the program, the vertex array, the framebuffer and
        // the textures are live objects of this renderer. The surface sampled is not attached
        // to the framebuffer drawn into, and the program reads only texels inside it (the
        // checks above). Draws and copies set the rest of the state themselves.
        unsafe {
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(kept.fbo));
            gl.viewport(0, 0, width as i32, height as i32);
            gl.disable(glow::SCISSOR_TEST);
            gl.disable(glow::DEPTH_TEST);
            gl.disable(glow::STENCIL_TEST);
            gl.disable(glow::BLEND);
            gl.color_mask(true, true, true, true);
            gl.bind_vertex_array(Some(present.vertex_array));
            gl.use_program(Some(present.program));
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(texture));
            gl.bind_sampler(0, None);
            let last = if source.flip { width as i32 - 1 } else { -1 };
            gl.uniform_3_i32(
                gl.get_uniform_location(present.program, "map").as_ref(),
                height as i32,
                (source.first_row * self.scale) as i32,
                last,
            );
            gl.uniform_2_i32(
                gl.get_uniform_location(present.program, "block").as_ref(),
                sx as i32,
                sy as i32,
            );
            gl.draw_arrays(glow::TRIANGLES, 0, 3);
            gl.bind_texture(glow::TEXTURE_2D, None);
        }
        self.check("keeping a screen");
        Some(())
    }

    /// Copies a colour surface, shrunk to the console's size as a read-back shrinks it, into a
    /// texture of its own.
    fn do_snapshot_color(
        &mut self,
        key: u32,
        addr: u32,
        width: usize,
        height: usize,
    ) -> Option<()> {
        (self.make_current)();
        let texture = self
            .color
            .get(&addr)
            .filter(|s| (s.width, s.height) == (width, height))?
            .texture;
        let kept = self.kept_target(self.snapshots.get(&key).copied(), width, height)?;
        self.snapshots.insert(key, kept);
        self.copy((kept.fbo, width, height), texture, false, false);
        Some(())
    }

    /// Whether a screen has a window to be shown on.
    fn do_has_display(&self, slot: usize) -> bool {
        #[cfg(target_os = "android")]
        {
            self.presenter.is_some() && self.outputs.as_ref().is_some_and(|o| o.has(slot))
        }
        #[cfg(not(target_os = "android"))]
        {
            let _ = slot;
            false
        }
    }

    fn do_read_screen(&mut self, key: u32) -> Option<Image> {
        (self.make_current)();
        let kept = *self.kept.get(&key)?;
        let mut rgba = vec![0u8; kept.width * kept.height * 4];
        // SAFETY: the context is current; the framebuffer is live with a texture of the size
        // recorded, and `rgba` holds that many RGBA pixels.
        unsafe {
            self.gl
                .bind_framebuffer(glow::READ_FRAMEBUFFER, Some(kept.fbo));
            self.gl.read_pixels(
                0,
                0,
                kept.width as i32,
                kept.height as i32,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelPackData::Slice(Some(&mut rgba)),
            );
        }
        Some(Image {
            width: kept.width,
            height: kept.height,
            rgba,
        })
    }

    /// Hands what a screen shows to the thread that puts it on the screen's window. Returns
    /// whether there is a window for it. The context must be current.
    fn put(&mut self, slot: usize) -> bool {
        let source = match self.shown[slot] {
            Some(Shown::Kept(key)) => self.kept.get(&key).copied(),
            Some(Shown::Image) => self.images[slot],
            None => None,
        };
        let Some(source) = source else {
            return false;
        };
        if !self.do_has_display(slot) {
            return false;
        }
        #[cfg(target_os = "android")]
        if let Some(presenter) = &self.presenter {
            // SAFETY: the context is current. The sync object follows everything drawn into
            // the texture so far, and the flush sends it all on its way, so that the other
            // thread's wait ends.
            let done = unsafe {
                let done = self.gl.fence_sync(glow::SYNC_GPU_COMMANDS_COMPLETE, 0).ok();
                self.gl.flush();
                done
            };
            let frame = presenter::Frame {
                texture: source.texture,
                width: source.width,
                height: source.height,
                done: done.map(presenter::Fence),
            };
            if let Some(presenter::Fence(unused)) = presenter.show(slot, frame) {
                // SAFETY: the context is current; the sync object was made in it and its
                // only holder was the frame just replaced.
                unsafe { self.gl.delete_sync(unused) };
            }
            return true;
        }
        let _ = source;
        false
    }

    /// Shows `what` on a screen's window.
    fn show(&mut self, slot: usize, what: Shown) -> bool {
        self.shown[slot] = Some(what);
        self.put(slot)
    }

    fn do_show_image(&mut self, slot: usize, image: &Image) -> bool {
        (self.make_current)();
        if image.rgba.len() != image.width * image.height * 4 || image.rgba.is_empty() {
            return false;
        }
        // Nothing to upload for when no window is there to show it on.
        if !self.do_has_display(slot) {
            return false;
        }
        let spare = self.spare_images[slot].take();
        let Some(kept) = self.kept_target(spare, image.width, image.height) else {
            return false;
        };
        self.spare_images[slot] = self.images[slot].replace(kept);
        // SAFETY: the context is current; the texture is live and `image.rgba` holds exactly
        // its width * height RGBA pixels (checked above).
        unsafe {
            self.gl.bind_texture(glow::TEXTURE_2D, Some(kept.texture));
            self.gl.tex_sub_image_2d(
                glow::TEXTURE_2D,
                0,
                0,
                0,
                image.width as i32,
                image.height as i32,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(Some(&image.rgba)),
            );
            self.gl.bind_texture(glow::TEXTURE_2D, None);
        }
        self.show(slot, Shown::Image)
    }
}

/// A renderer that is also reachable from outside the pipeline it draws for, to call
/// [`Renderer::refresh`] on.
#[derive(Debug, Clone)]
pub struct Shared(Arc<Mutex<Renderer>>);

impl Shared {
    /// [`Renderer::foretell`] on the renderer inside.
    pub fn foretell(&self, vertex: Vec<String>, fragment: Vec<String>) {
        if let Ok(mut r) = self.0.lock() {
            r.foretell(vertex, fragment);
        }
    }

    /// [`Renderer::link_kept_sources`].
    pub fn link_kept_sources(&self, progress: &mut dyn FnMut(usize, usize) -> bool) -> usize {
        self.0
            .lock()
            .map_or(0, |mut r| r.link_kept_sources(progress))
    }

    /// Wraps a renderer.
    pub fn new(renderer: Renderer) -> Self {
        Self(Arc::new(Mutex::new(renderer)))
    }

    fn with<T>(&self, otherwise: T, f: impl FnOnce(&mut Renderer) -> T) -> T {
        match self.0.lock() {
            Ok(mut renderer) => f(&mut renderer),
            Err(_) => otherwise,
        }
    }
}

impl Backend for Shared {
    fn scale(&self) -> usize {
        self.0.lock().map_or(1, |r| r.scale)
    }

    fn bind_color(&mut self, addr: u32, width: usize, height: usize, upload: Option<&[[u8; 4]]>) {
        self.with((), |r| r.bind_color(addr, width, height, upload));
    }

    fn bind_depth(&mut self, target: Option<(u32, usize, usize)>, upload: Option<&[u32]>) {
        self.with((), |r| r.bind_depth(target, upload));
    }

    fn bind_color_filled(&mut self, addr: u32, width: usize, height: usize, pixel: [u8; 4]) {
        self.with((), |r| r.bind_color_filled(addr, width, height, pixel));
    }

    fn bind_depth_filled(&mut self, addr: u32, width: usize, height: usize, value: u32) {
        self.with((), |r| r.bind_depth_filled(addr, width, height, value));
    }

    fn draw(&mut self, draw: &Draw<'_>) {
        self.with((), |r| r.draw(draw));
    }

    fn read_color(&mut self) -> Vec<[u8; 4]> {
        self.with(Vec::new(), |r| r.read_color())
    }

    fn read_depth(&mut self) -> Vec<u32> {
        self.with(Vec::new(), |r| r.read_depth())
    }

    fn read_color_scaled(
        &mut self,
        addr: u32,
        width: usize,
        height: usize,
        first_row: usize,
        rows: usize,
    ) -> Option<Vec<u8>> {
        self.with(None, |r| {
            r.read_color_scaled(addr, width, height, first_row, rows)
        })
    }

    fn keep_screen(&mut self, key: u32, source: &ScreenSource) -> bool {
        self.with(false, |r| r.keep_screen(key, source))
    }

    fn read_screen(&mut self, key: u32) -> Option<Image> {
        self.with(None, |r| r.read_screen(key))
    }

    fn show_screen(&mut self, bottom: bool, key: u32) -> bool {
        self.with(false, |r| r.show_screen(bottom, key))
    }

    fn show_image(&mut self, bottom: bool, image: &Image) -> bool {
        self.with(false, |r| r.show_image(bottom, image))
    }

    fn has_display(&mut self, bottom: bool) -> bool {
        self.with(false, |r| r.has_display(bottom))
    }

    fn snapshot_color(&mut self, key: u32, addr: u32, width: usize, height: usize) -> bool {
        self.with(false, |r| r.snapshot_color(key, addr, width, height))
    }

    fn read_snapshot(&mut self, key: u32) -> Vec<[u8; 4]> {
        self.with(Vec::new(), |r| r.read_snapshot(key))
    }

    fn defers_transfers(&self) -> bool {
        self.0.lock().is_ok_and(|r| r.defers_transfers())
    }

    fn shades_vertices(&self) -> bool {
        self.0.lock().is_ok_and(|r| r.shades_vertices())
    }
}

impl Backend for Renderer {
    fn scale(&self) -> usize {
        self.scale
    }

    fn bind_color(&mut self, addr: u32, width: usize, height: usize, upload: Option<&[[u8; 4]]>) {
        let start = std::time::Instant::now();
        self.do_bind_color(addr, width, height, upload, None);
        self.spend(T_BIND, start);
    }

    fn bind_color_filled(&mut self, addr: u32, width: usize, height: usize, pixel: [u8; 4]) {
        let start = std::time::Instant::now();
        self.do_bind_color(addr, width, height, None, Some(pixel));
        self.spend(T_BIND, start);
    }

    fn bind_depth_filled(&mut self, addr: u32, width: usize, height: usize, value: u32) {
        let start = std::time::Instant::now();
        if matches!(value & 0xFF_FFFF, 0 | 0xFF_FFFF) {
            self.do_bind_depth(Some((addr, width, height)), None, Some(value));
        } else {
            let values = vec![value; width * height];
            self.do_bind_depth(Some((addr, width, height)), Some(&values), None);
        }
        self.spend(T_BIND, start);
    }

    fn bind_depth(&mut self, target: Option<(u32, usize, usize)>, upload: Option<&[u32]>) {
        let start = std::time::Instant::now();
        self.do_bind_depth(target, upload, None);
        self.spend(T_BIND, start);
    }

    fn draw(&mut self, draw: &Draw<'_>) {
        let start = std::time::Instant::now();
        self.do_draw(draw);
        self.spend(T_DRAW, start);
    }

    fn read_color(&mut self) -> Vec<[u8; 4]> {
        let start = std::time::Instant::now();
        let pixels = self.do_read_color();
        self.spend(T_READ_COLOR, start);
        pixels
    }

    fn read_depth(&mut self) -> Vec<u32> {
        let start = std::time::Instant::now();
        let values = self.do_read_depth();
        self.spend(T_READ_DEPTH, start);
        values
    }

    fn read_color_scaled(
        &mut self,
        addr: u32,
        width: usize,
        height: usize,
        first_row: usize,
        rows: usize,
    ) -> Option<Vec<u8>> {
        let start = std::time::Instant::now();
        let pixels = self.do_read_color_scaled(addr, width, height, first_row, rows);
        self.spend(T_READ_SCALED, start);
        pixels
    }

    fn keep_screen(&mut self, key: u32, source: &ScreenSource) -> bool {
        self.do_keep_screen(key, source).is_some()
    }

    fn read_screen(&mut self, key: u32) -> Option<Image> {
        let start = std::time::Instant::now();
        let image = self.do_read_screen(key);
        self.spend(T_READ_SCALED, start);
        image
    }

    fn show_screen(&mut self, bottom: bool, key: u32) -> bool {
        (self.make_current)();
        self.kept.contains_key(&key) && self.show(usize::from(bottom), Shown::Kept(key))
    }

    fn show_image(&mut self, bottom: bool, image: &Image) -> bool {
        self.do_show_image(usize::from(bottom), image)
    }

    fn has_display(&mut self, bottom: bool) -> bool {
        self.do_has_display(usize::from(bottom))
    }

    fn snapshot_color(&mut self, key: u32, addr: u32, width: usize, height: usize) -> bool {
        self.do_snapshot_color(key, addr, width, height).is_some()
    }

    fn read_snapshot(&mut self, key: u32) -> Vec<[u8; 4]> {
        (self.make_current)();
        let Some(kept) = self.snapshots.get(&key).copied() else {
            return Vec::new();
        };
        let start = std::time::Instant::now();
        let pixels = self.read_staging_color(kept.fbo, kept.width, kept.height);
        self.spend(T_READ_COLOR, start);
        pixels
    }

    fn defers_transfers(&self) -> bool {
        self.present.is_some()
    }

    fn shades_vertices(&self) -> bool {
        self.host.is_some()
    }
}
