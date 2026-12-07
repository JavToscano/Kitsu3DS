//! The PICA200 3D pipeline: command lists, register file, vertex fetch, primitive assembly,
//! rasterisation and the fragment pipeline.
//!
//! The command-list format and the registers listed under "GPU/Internal Registers" on 3dbrew are
//! implemented; fields on parts of that page that could not be read (framebuffer and geometry
//! register bit layouts) follow commonly documented layouts and are checked by rendering, not
//! against a reference. Not implemented yet: procedural textures, gas, shadows, LOD selection
//! (level 0 is always sampled).

// Register and attribute handling indexes several parallel arrays by one component index.
#![allow(clippy::needless_range_loop)]

use crate::format::PixelFormat;
use crate::lighting::{LUT_COUNT, Lighting, Luts, RawLuts, decode_luts};
use crate::shader::{Native, NativeRunner, Registers, Runner, Shader, f24_to_f32};
use crate::texture::{Sampler, Texture, TextureFormat, Wrap};
use kitsune_errors::Result;
use kitsune_memory::AddressSpace;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Condvar, Mutex};

pub mod foresee;
pub mod hw;
mod vertex_glsl;

/// Converts a physical address (VRAM or FCRAM) to the guest virtual address the emulator maps.
pub fn phys_to_virt(phys: u32) -> Option<u32> {
    match phys {
        0x1800_0000..=0x185F_FFFF => Some(phys - 0x1800_0000 + 0x1F00_0000),
        0x2000_0000..=0x27FF_FFFF => Some(phys - 0x2000_0000 + 0x1400_0000),
        _ => None,
    }
}

/// Counters describing what a command list did (debugging and tests).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Stats {
    /// Command lists run.
    pub lists: u64,
    /// Draw calls.
    pub draws: u64,
    /// Triangles submitted to the rasteriser (after clipping).
    pub triangles: u64,
    /// Fragments written to the colour buffer.
    pub fragments: u64,
    /// Pixels inside the bounding boxes of rasterised triangles.
    pub tested: u64,
    /// Draws skipped because the render target or a resource was unusable.
    pub skipped: u64,
}

const REG_COUNT: usize = 0x400;

/// `(x, y)` of the `k`-th pixel of an 8x8 tile in Morton order.
const MORTON_XY: [(usize, usize); 64] = {
    let mut t = [(0usize, 0usize); 64];
    let mut k = 0;
    while k < 64 {
        let x = (k & 1) | ((k >> 1) & 2) | ((k >> 2) & 4);
        let y = ((k >> 1) & 1) | ((k >> 2) & 2) | ((k >> 3) & 4);
        t[k] = (x, y);
        k += 1;
    }
    t
};

/// Vertex outputs after the shader and output map, ready for clipping and interpolation.
#[derive(Clone, Copy, Default)]
struct Vertex {
    /// Clip-space position.
    pos: [f32; 4],
    /// Interpolated attributes: color rgba (0..4), texcoord0 uvw (4..7), texcoord1 uv (7..9),
    /// texcoord2 uv (9..11), normal quaternion xyzw (11..15), view vector (15..18).
    attr: [f32; NATTR],
}

/// Number of interpolated vertex attributes.
const NATTR: usize = 18;

/// Where the colour buffer lives; its pixels are held by the render thread.
#[derive(Clone, PartialEq)]
struct Target {
    addr: u32,
    width: usize,
    height: usize,
    format: PixelFormat,
}

/// A colour buffer the GPU rendered into during the current frame (physical address).
#[derive(Clone, Copy, Debug)]
pub struct RenderedColor {
    /// Physical address of the colour buffer.
    pub addr: u32,
    /// Buffer width in pixels.
    pub width: usize,
    /// Buffer height in pixels.
    pub height: usize,
    /// Pixel format.
    pub format: PixelFormat,
    /// Fragments drawn into it this frame.
    pub fragments: u64,
    /// When it was last touched (higher is later).
    pub order: u64,
    /// Inclusive row range that received colour fragments (0..height if unknown).
    pub top: usize,
    /// Inclusive last row that received colour fragments.
    pub bottom: usize,
}

/// Where the depth buffer lives; its values are held by the render thread, one word per pixel:
/// 24 bits of depth and, above them, the stencil byte (zero in formats without stencil).
#[derive(Clone, PartialEq)]
struct DepthTarget {
    addr: u32,
    bits: u32,
    stencil: bool,
    width: usize,
    height: usize,
}

impl Target {
    /// Bytes the buffer takes in memory.
    fn len(&self) -> usize {
        self.width * self.height * self.format.bytes()
    }
}

impl DepthTarget {
    /// Bytes one value takes in memory.
    fn bytes(&self) -> usize {
        match (self.bits, self.stencil) {
            (16, _) => 2,
            (_, false) => 3,
            _ => 4,
        }
    }

    /// Bytes the buffer takes in memory.
    fn len(&self) -> usize {
        self.width * self.height * self.bytes()
    }
}

/// The render buffers, owned by the render thread while draws are in flight.
struct Buffers {
    /// Colour pixels, linear, row-major from memory row 0.
    pixels: Vec<[u8; 4]>,
    /// Depth as 0..=0xFFFFFF (scaled for 16-bit).
    depth: Option<Vec<u32>>,
    color_dirty: bool,
    depth_dirty: bool,
    fragments: u64,
    /// Inclusive row range that received colour fragments, if any.
    color_rows: Option<(usize, usize)>,
}

/// Rows per stripe: few enough that the threads stay evenly loaded, enough that walking a draw's
/// triangles once per stripe stays cheap.
const STRIPE_ROWS: usize = 8;

/// A horizontal slice of the render buffers.
struct Stripe {
    first_row: usize,
    pixels: Vec<[u8; 4]>,
    depth: Option<Vec<u32>>,
    fragments: u64,
    color_dirty: bool,
    depth_dirty: bool,
}

/// Where the thread that runs command lists spends its time, in nanoseconds per stage.
static PROFILE: [std::sync::atomic::AtomicU64; PROFILE_STAGES.len()] =
    [const { std::sync::atomic::AtomicU64::new(0) }; PROFILE_STAGES.len()];
const PROFILE_STAGES: [&str; 13] = [
    "lists",
    "textures",
    "targets",
    "vertex inputs",
    "vertex shader",
    "assembly",
    "setup",
    "finish",
    "write-back",
    "program link",
    "texture upload",
    "backend draw",
    "files",
];

/// Stages of the profile that others add to with [`spent`]: linking a program on the graphics
/// card, sending it a texture, a draw on it as a whole, and reading the game's files.
pub const PROGRAM_LINK: usize = 9;
/// See [`PROGRAM_LINK`].
pub const TEXTURE_UPLOAD: usize = 10;
/// See [`PROGRAM_LINK`].
pub const BACKEND_DRAW: usize = 11;
/// See [`PROGRAM_LINK`].
pub const FILES: usize = 12;

/// Adds the time since `start` to stage `stage` of the profile.
pub fn spent(stage: usize, start: std::time::Instant) {
    if let Some(total) = PROFILE.get(stage) {
        total.fetch_add(
            start.elapsed().as_nanos() as u64,
            std::sync::atomic::Ordering::Relaxed,
        );
    }
}

/// Runs `f`, adding the time it takes to stage `stage` of the profile.
fn timed<T>(stage: usize, f: impl FnOnce() -> T) -> T {
    let start = std::time::Instant::now();
    let out = f();
    PROFILE[stage].fetch_add(
        start.elapsed().as_nanos() as u64,
        std::sync::atomic::Ordering::Relaxed,
    );
    out
}

/// Milliseconds spent so far in each stage of command list processing (stages nest: "lists"
/// contains the others, "write-back" contains "finish").
pub fn profile() -> Vec<(&'static str, f64)> {
    PROFILE_STAGES
        .iter()
        .zip(&PROFILE)
        .map(|(name, ns)| {
            (
                *name,
                ns.load(std::sync::atomic::Ordering::Relaxed) as f64 / 1e6,
            )
        })
        .collect()
}

type Job = (DrawState, Vec<Prepared>);
/// Draws handed over together.
type Batch = Arc<Vec<Arc<Job>>>;

/// What the rasterising threads share: the stripes of the render buffers and the draws queued
/// for them. Every stripe receives every batch, in order; which thread applies them is decided
/// as they go, so a slow core never holds the others back.
#[derive(Default)]
struct PoolState {
    width: usize,
    /// The stripes, top to bottom; `None` while a thread is drawing into one.
    stripes: Vec<Option<Stripe>>,
    /// Per stripe, how many batches (counted since the pool started) it has received.
    done: Vec<usize>,
    /// Batches some stripe still needs; the first one is number `base`.
    batches: VecDeque<Batch>,
    base: usize,
    /// Stripes currently taken by a thread.
    out: usize,
    /// Where the next search for work starts, so consecutive takers spread over the stripes.
    cursor: usize,
    shutdown: bool,
}

impl PoolState {
    fn total(&self) -> usize {
        self.base + self.batches.len()
    }

    /// Takes a stripe that is behind, with the batches it is missing.
    fn take(&mut self) -> Option<(usize, Stripe, Vec<Batch>)> {
        let (n, total) = (self.stripes.len(), self.total());
        for k in 0..n {
            let i = (self.cursor + k) % n;
            if self.done[i] < total
                && let Some(stripe) = self.stripes[i].take()
            {
                let work = self
                    .batches
                    .iter()
                    .skip(self.done[i] - self.base)
                    .cloned()
                    .collect();
                self.cursor = i + 1;
                self.out += 1;
                return Some((i, stripe, work));
            }
        }
        None
    }

    /// Returns a stripe after `applied` more batches.
    fn give(&mut self, i: usize, stripe: Stripe, applied: usize) {
        self.stripes[i] = Some(stripe);
        self.done[i] += applied;
        self.out -= 1;
    }

    /// Whether every stripe is back and up to date.
    fn idle(&self) -> bool {
        let total = self.total();
        self.out == 0 && self.done.iter().all(|&d| d == total)
    }

    /// Forgets the batches every stripe has received.
    fn trim(&mut self) {
        let reached = self.done.iter().copied().min().unwrap_or(self.total());
        while self.base < reached && self.batches.pop_front().is_some() {
            self.base += 1;
        }
    }
}

#[derive(Default)]
struct PoolShared {
    state: Mutex<PoolState>,
    /// Signalled when batches arrive (or the pool shuts down).
    work: Condvar,
    /// Signalled when a stripe comes back.
    returned: Condvar,
}

impl PoolShared {
    fn lock(&self) -> std::sync::MutexGuard<'_, PoolState> {
        // The state stays consistent between operations, so a poisoned lock is still usable.
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// Applies `work` to one stripe.
fn render_stripe(width: usize, st: &mut Stripe, work: &[Batch]) {
    for job in work.iter().flat_map(|batch| batch.iter()) {
        let mut band = Band {
            first_row: st.first_row,
            width,
            pixels: &mut st.pixels,
            depth: st.depth.as_deref_mut(),
            fragments: 0,
            color_dirty: false,
            depth_dirty: false,
        };
        render_band(&job.0, &job.1, &mut band);
        st.fragments += band.fragments;
        st.color_dirty |= band.color_dirty;
        st.depth_dirty |= band.depth_dirty;
    }
}

fn worker_main(shared: &PoolShared) {
    let mut state = shared.lock();
    loop {
        if state.shutdown {
            return;
        }
        let Some((i, mut stripe, work)) = state.take() else {
            state = shared
                .work
                .wait(state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            continue;
        };
        let width = state.width;
        drop(state);
        render_stripe(width, &mut stripe, &work);
        state = shared.lock();
        state.give(i, stripe, work.len());
        shared.returned.notify_all();
    }
}

/// Threads that rasterise draws while the emulated CPU carries on. The render buffers are cut
/// into stripes of rows; a stripe is drawn into by one thread at a time and receives the draws
/// in submission order, so the picture does not depend on how the work was shared out.
struct RenderPool {
    shared: Arc<PoolShared>,
    geometry: std::sync::mpsc::Sender<GeometryMsg>,
    /// Triangles set up and bounding-box pixels reported by the geometry thread and not yet
    /// collected with [`RenderPool::take_counts`].
    counts: (u64, u64),
    width: usize,
    height: usize,
}

impl Drop for RenderPool {
    fn drop(&mut self) {
        self.shared.lock().shutdown = true;
        self.shared.work.notify_all();
    }
}

impl RenderPool {
    fn spawn() -> Self {
        // `KITSUNE_GPU_THREADS` overrides the worker count (useful for steady benchmarks).
        let n = std::env::var("KITSUNE_GPU_THREADS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or_else(|| {
                std::thread::available_parallelism()
                    .map_or(2, |n| n.get())
                    .saturating_sub(1)
                    .clamp(1, 8)
            });
        let shared = Arc::new(PoolShared::default());
        for _ in 0..n {
            let shared = shared.clone();
            std::thread::spawn(move || worker_main(&shared));
        }
        let (geometry, jobs) = std::sync::mpsc::channel();
        {
            let shared = shared.clone();
            std::thread::spawn(move || geometry_main(&jobs, &shared));
        }
        Self {
            shared,
            geometry,
            counts: (0, 0),
            width: 0,
            height: 0,
        }
    }

    /// Queues a draw for the geometry thread.
    fn draw(&mut self, job: Box<GeometryJob>) {
        let _ = self.geometry.send(GeometryMsg::Draw(job));
    }

    /// Queues a draw whose triangles are already set up.
    fn ready(&mut self, state: DrawState, prepared: Vec<Prepared>) {
        let _ = self
            .geometry
            .send(GeometryMsg::Ready(Box::new((state, prepared))));
    }

    /// The triangles set up and bounding-box pixels counted since the last call.
    fn take_counts(&mut self) -> (u64, u64) {
        std::mem::take(&mut self.counts)
    }

    /// Waits until every draw issued so far has reached every stripe, rasterising on this thread
    /// too instead of just waiting.
    fn finish(&mut self) -> std::sync::MutexGuard<'_, PoolState> {
        let (reply, synced) = std::sync::mpsc::channel();
        // Until the geometry thread answers, more batches may still arrive.
        let mut geometry_busy = self.geometry.send(GeometryMsg::Sync(reply)).is_ok();
        let mut state = self.shared.lock();
        loop {
            if geometry_busy {
                match synced.try_recv() {
                    Ok((triangles, tested)) => {
                        self.counts.0 += triangles;
                        self.counts.1 += tested;
                        geometry_busy = false;
                    }
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => geometry_busy = false,
                    Err(std::sync::mpsc::TryRecvError::Empty) => {}
                }
            }
            if let Some((i, mut stripe, work)) = state.take() {
                let width = state.width;
                drop(state);
                render_stripe(width, &mut stripe, &work);
                state = self.shared.lock();
                state.give(i, stripe, work.len());
            } else if geometry_busy {
                state = self
                    .shared
                    .returned
                    .wait_timeout(state, std::time::Duration::from_micros(50))
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .0;
            } else if state.idle() {
                state.trim();
                return state;
            } else {
                state = self
                    .shared
                    .returned
                    .wait(state)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
            }
        }
    }

    /// Installs the colour buffer, cut into stripes.
    fn install_color(&mut self, width: usize, height: usize, pixels: Vec<[u8; 4]>) {
        let stripes: Vec<Option<Stripe>> = pixels
            .chunks(STRIPE_ROWS * width)
            .enumerate()
            .map(|(i, chunk)| {
                Some(Stripe {
                    first_row: i * STRIPE_ROWS,
                    pixels: chunk.to_vec(),
                    depth: None,
                    fragments: 0,
                    color_dirty: false,
                    depth_dirty: false,
                })
            })
            .collect();
        let mut state = self.finish();
        state.width = width;
        state.done = vec![state.total(); stripes.len()];
        state.stripes = stripes;
        drop(state);
        self.width = width;
        self.height = height;
    }

    fn install_depth(&mut self, depth: Vec<u32>) {
        let rows = STRIPE_ROWS * self.width;
        let mut state = self.finish();
        if rows == 0 {
            return;
        }
        for (stripe, chunk) in state.stripes.iter_mut().zip(depth.chunks(rows)) {
            if let Some(stripe) = stripe {
                stripe.depth = Some(chunk.to_vec());
            }
        }
    }

    /// Waits for every queued draw and takes the buffers back.
    fn fetch(&mut self) -> Option<Buffers> {
        let (width, height) = (self.width, self.height);
        let mut state = self.finish();
        let stripes = std::mem::take(&mut state.stripes);
        state.done.clear();
        drop(state);
        if width == 0 {
            return None;
        }
        let mut b = Buffers {
            pixels: vec![[0; 4]; width * height],
            depth: None,
            color_dirty: false,
            depth_dirty: false,
            fragments: 0,
            color_rows: None,
        };
        let mut have_stripes = false;
        for st in stripes.into_iter().flatten() {
            have_stripes = true;
            let at = st.first_row * width;
            b.pixels[at..at + st.pixels.len()].copy_from_slice(&st.pixels);
            if let Some(d) = st.depth {
                let all = b.depth.get_or_insert_with(|| vec![0; width * height]);
                all[at..at + d.len()].copy_from_slice(&d);
            }
            b.fragments += st.fragments;
            b.color_dirty |= st.color_dirty;
            b.depth_dirty |= st.depth_dirty;
            if st.color_dirty {
                let rows = st.pixels.len() / width;
                // Only rows the GPU actually covered (the scene's background), not sparse
                // stray draws that would otherwise stretch the range over a stale border.
                if st.fragments * 4 >= (rows * width) as u64 {
                    let (lo, hi) = (st.first_row, st.first_row + rows.saturating_sub(1));
                    b.color_rows = Some(match b.color_rows {
                        Some((a, c)) => (a.min(lo), c.max(hi)),
                        None => (lo, hi),
                    });
                }
            }
        }
        have_stripes.then_some(b)
    }
}

/// The input registers of one vertex, and the output registers its shader run leaves.
type VertexRegs = [[f32; 4]; 16];

/// Runs the vertex shader over `inputs`, one fresh register set per vertex.
fn shade_vertices(
    shader: &Shader,
    native: Option<&Native>,
    inputs: &[VertexRegs],
) -> Vec<VertexRegs> {
    if let Some(code) = native {
        let mut runner = NativeRunner::new(code, shader);
        let mut outputs = SPARE_SHADED.take();
        outputs.clear();
        outputs.resize(inputs.len(), [[0.0; 4]; 16]);
        for (input, output) in inputs.iter().zip(&mut outputs) {
            runner.shade(input, output);
        }
        return outputs;
    }
    // One runner for the whole draw: the program is decoded as it is first walked.
    let mut runner = Runner::new(shader);
    inputs.iter().map(|input| runner.shade(input)).collect()
}

/// One attribute read from a vertex buffer: where it is inside a vertex, how it is stored and
/// which shader input register receives it.
#[derive(Clone, Copy)]
struct BufferAttribute {
    buffer: usize,
    offset: usize,
    ty: u32,
    count: usize,
    register: usize,
}

/// The vertex buffers of one draw, read once, with the layout of the attributes in them.
struct VertexFetcher {
    /// Fixed attributes: (input register, value).
    fixed: Vec<(usize, [f32; 4])>,
    attributes: Vec<BufferAttribute>,
    /// Per attribute buffer: its bytes from vertex `first` on, and its stride.
    buffers: Vec<(Vec<u8>, usize)>,
    first: usize,
}

impl VertexFetcher {
    /// The shader input registers for vertex `index`.
    fn inputs(&self, index: usize) -> VertexRegs {
        let mut regs = [[0.0f32; 4]; 16];
        for &(register, value) in &self.fixed {
            regs[register] = value;
        }
        for a in &self.attributes {
            let (data, stride) = &self.buffers[a.buffer];
            let size = [1usize, 1, 2, 4][a.ty as usize];
            let at = (index - self.first) * stride + a.offset;
            let mut value = [0.0, 0.0, 0.0, 1.0];
            if let Some(raw) = data.get(at..at + size * a.count) {
                for (c, v) in value.iter_mut().enumerate().take(a.count) {
                    let r = &raw[c * size..(c + 1) * size];
                    *v = match a.ty {
                        0 => f32::from(r[0] as i8),
                        1 => f32::from(r[0]),
                        2 => f32::from(i16::from_le_bytes([r[0], r[1]])),
                        _ => f32::from_bits(u32::from_le_bytes([r[0], r[1], r[2], r[3]])),
                    };
                }
            }
            regs[a.register] = value;
        }
        regs
    }
}

/// The vertex buffers of a draw as the game wrote them, for a backend that shades the vertices
/// itself and can read the numbers in them as they are stored.
struct RawVertices {
    /// The bytes of every buffer from the draw's lowest vertex to its highest, one buffer
    /// after another, each starting on a multiple of four.
    bytes: Vec<u8>,
    /// Attributes in `bytes`: `buffer` is the stride, `offset` counts from the start of `bytes`.
    attributes: Vec<BufferAttribute>,
    /// Fixed attributes: (input register, value).
    fixed: Vec<(usize, [f32; 4])>,
    /// The draw's vertices in order, counted from the lowest.
    indices: Vec<u32>,
}

impl RawVertices {
    /// `fetcher`'s buffers put together for the vertices `indices` name. `None` when a number
    /// in them does not start on a multiple of its own size, which graphics cards need not
    /// accept.
    fn new(fetcher: &VertexFetcher, indices: &[usize]) -> Option<Self> {
        let aligned = fetcher.attributes.iter().all(|a| {
            let size = [1usize, 1, 2, 4][a.ty as usize];
            let stride = fetcher.buffers[a.buffer].1;
            stride > 0 && stride.is_multiple_of(size) && a.offset.is_multiple_of(size)
        });
        if !aligned {
            return None;
        }
        let mut bytes = Vec::with_capacity(
            fetcher
                .buffers
                .iter()
                .map(|(data, _)| data.len().next_multiple_of(4))
                .sum(),
        );
        let starts: Vec<usize> = fetcher
            .buffers
            .iter()
            .map(|(data, _)| {
                let start = bytes.len();
                bytes.extend_from_slice(data);
                bytes.resize(bytes.len().next_multiple_of(4), 0);
                start
            })
            .collect();
        Some(Self {
            bytes,
            attributes: fetcher
                .attributes
                .iter()
                .map(|a| BufferAttribute {
                    buffer: fetcher.buffers[a.buffer].1,
                    offset: starts[a.buffer] + a.offset,
                    ..*a
                })
                .collect(),
            fixed: fetcher.fixed.clone(),
            indices: indices
                .iter()
                .map(|&ix| (ix - fetcher.first) as u32)
                .collect(),
        })
    }
}

/// What decides the host code of a vertex program: the program and the constants that choose
/// which of its instructions run.
#[derive(PartialEq, Eq)]
struct ProgramKey {
    code: [u32; crate::shader::MAX_CODE],
    desc: [u32; crate::shader::MAX_DESC],
    entry: usize,
    /// The boolean constants, for a program whose text is only for them.
    bools: Option<u16>,
    ints: [[u8; 4]; 4],
}

impl ProgramKey {
    fn of(shader: &Shader, any_bools: bool) -> Self {
        Self {
            code: shader.code,
            desc: shader.desc,
            entry: shader.entry,
            bools: (!any_bools).then_some(shader.bool_uniforms),
            ints: shader.int_uniforms,
        }
    }

    fn is(&self, shader: &Shader) -> bool {
        self.bools.is_none_or(|bools| bools == shader.bool_uniforms)
            && self.entry == shader.entry
            && self.ints == shader.int_uniforms
            && self.code == shader.code
            && self.desc == shader.desc
    }

    fn hash(shader: &Shader) -> u64 {
        let mut h =
            (shader.entry as u64) << 48 | u64::from(u32::from_le_bytes(shader.int_uniforms[0]));
        for i in &shader.int_uniforms[1..] {
            h = (h ^ u64::from(u32::from_le_bytes(*i))).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        }
        for w in shader.code.iter().chain(&shader.desc) {
            h = (h ^ u64::from(*w)).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        }
        h
    }
}

/// A program and its host code, if it has any.
type Translated = (Arc<ProgramKey>, Option<Arc<Native>>);

/// What the draw before used: the stamp of its program ([`ShaderUnit::stamp`]) and what was
/// found for it.
type Last<T> = Option<(u64, T)>;

/// Most vertex programs whose host code is kept; past it all are forgotten and made again as
/// they come.
const NATIVE_KEPT: usize = 256;

/// The vertex programs seen and their host code (`None` for one the translator refused), so
/// that a program is translated once and not per draw.
#[derive(Default)]
struct NativePrograms {
    /// The program of the last draw: most draws use the one before's.
    last: Last<Option<Arc<Native>>>,
    known: HashMap<u64, Vec<Translated>>,
    count: usize,
}

impl NativePrograms {
    /// Host code for `shader` as it is now, if it can have any.
    fn code(&mut self, shader: &Shader, stamp: u64) -> Option<Arc<Native>> {
        if crate::debug_env!("KITSUNE_SHADER_INTERPRET").is_some() {
            return None;
        }
        if let Some((same, code)) = &self.last
            && *same == stamp
        {
            return code.clone();
        }
        let hash = ProgramKey::hash(shader);
        let found = self
            .known
            .get(&hash)
            .and_then(|same| same.iter().find(|(key, _)| key.is(shader)))
            .cloned();
        let entry = found.unwrap_or_else(|| {
            if self.count >= NATIVE_KEPT {
                self.known.clear();
                self.count = 0;
            }
            let entry = (
                Arc::new(ProgramKey::of(shader, false)),
                shader.native().map(Arc::new),
            );
            self.known.entry(hash).or_default().push(entry.clone());
            self.count += 1;
            entry
        });
        let code = entry.1;
        self.last = Some((stamp, code.clone()));
        code
    }
}

/// A program with an output map, and both as GLSL if they can be.
type Hosted = (
    Arc<ProgramKey>,
    [u32; 7],
    Option<Arc<vertex_glsl::VertexProgram>>,
);

/// The vertex programs seen, with the output map of the draw, as GLSL for a backend that
/// shades vertices itself (`None` for one the translator refused).
#[derive(Default)]
struct HostPrograms {
    /// The program of the last draw: most draws use the one before's.
    last: Last<([u32; 7], Option<Arc<vertex_glsl::VertexProgram>>)>,
    known: HashMap<u64, Vec<Hosted>>,
    /// Programs made so far: the next one's identifier.
    made: u64,
    /// Draws still to be shaded here although the backend could: see [`HOST_HOLD`].
    hold: usize,
}

/// After a draw whose program has no GLSL, this many of the draws the backend could shade
/// are shaded here instead. Games draw one model in several passes that must land on the
/// same depths, with a program each; the backend's arithmetic gives the same depths from one
/// program to another, but not the same as the processor's, so a model is not to be split
/// between the two.
const HOST_HOLD: usize = 4096;

impl HostPrograms {
    /// GLSL for `shader` as it is now and the output map `map`, if it can have any.
    fn program(
        &mut self,
        shader: &Shader,
        stamp: u64,
        map: &[u32; 7],
    ) -> Option<Arc<vertex_glsl::VertexProgram>> {
        if let Some((same, (mapped, program))) = &self.last
            && *same == stamp
            && mapped == map
        {
            return program.clone();
        }
        let hash = ProgramKey::hash(shader);
        let found = self
            .known
            .get(&hash)
            .and_then(|all| {
                all.iter()
                    .find(|(key, same, _)| same == map && key.is(shader))
            })
            .cloned();
        let entry = found.unwrap_or_else(|| {
            let program = vertex_glsl::VertexProgram::new(shader, map, self.made).map(Arc::new);
            self.made += 1;
            // One the translator refused is refused for these constants only.
            let any_bools = program.as_ref().is_some_and(|p| p.any_bools);
            let entry = (Arc::new(ProgramKey::of(shader, any_bools)), *map, program);
            self.known.entry(hash).or_default().push(entry.clone());
            entry
        });
        let program = entry.2;
        self.last = Some((stamp, (*map, program.clone())));
        program
    }
}

/// Allocations kept from one use to the next for what is read from memory again and again:
/// asking for memory anew each time costs more than the reading (the system clears it first).
#[derive(Default)]
struct Spare {
    /// A render target's bytes while it is bound.
    surface: Vec<u8>,
    /// A texture's bytes while they are compared with the decoded copy.
    texture: Vec<u8>,
    /// Vertex buffers of a draw.
    vertex: Vec<Vec<u8>>,
}

/// One programmable shader unit's configuration: its program, uniforms and upload cursors.
struct ShaderUnit {
    shader: Shader,
    float_index: usize,
    float_words: Vec<u32>,
    float_f32: bool,
    code_index: usize,
    desc_index: usize,
    /// A number no other program has had: a new one each time anything but the float
    /// constants changes, so that two draws with the same number have the same program
    /// without comparing it.
    stamp: u64,
    /// `shader` as it is now, for the threads that shade: copied once per change and not per
    /// draw.
    shared: Option<Arc<Shader>>,
}

/// A number for [`ShaderUnit::stamp`] that has not been given before.
fn fresh_stamp() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

impl Default for ShaderUnit {
    fn default() -> Self {
        Self {
            shader: Shader::default(),
            float_index: 0,
            float_words: Vec::new(),
            float_f32: false,
            code_index: 0,
            desc_index: 0,
            stamp: fresh_stamp(),
            shared: None,
        }
    }
}

impl ShaderUnit {
    /// Handles a write to the register at `offset` from this unit's register block (the vertex
    /// shader block starts at 0x2B0, the geometry shader block at 0x280).
    fn write(&mut self, offset: usize, v: u32, value: u32) {
        match offset {
            0x00 => {
                if self.shader.bool_uniforms != v as u16 {
                    self.shader.bool_uniforms = v as u16;
                    self.changed();
                }
            }
            0x01..=0x04 => {
                let bytes = v.to_le_bytes();
                if self.shader.int_uniforms[offset - 1] != bytes {
                    self.shader.int_uniforms[offset - 1] = bytes;
                    self.changed();
                }
            }
            0x0A => {
                let entry = (v & 0xFFFF) as usize;
                if self.shader.entry != entry {
                    self.shader.entry = entry;
                    self.changed();
                }
            }
            0x10 => {
                self.float_index = (v & 0xFF) as usize;
                self.float_f32 = v >> 31 != 0;
                self.float_words.clear();
            }
            0x11..=0x18 => self.uniform_word(value),
            0x1B => self.code_index = (v & 0x1FF) as usize,
            0x1C..=0x23 => {
                if self.code_index < self.shader.code.len()
                    && self.shader.code[self.code_index] != value
                {
                    self.shader.code[self.code_index] = value;
                    self.changed();
                }
                self.code_index += 1;
            }
            0x25 => self.desc_index = (v & 0x7F) as usize,
            0x26..=0x2D => {
                if self.desc_index < self.shader.desc.len()
                    && self.shader.desc[self.desc_index] != value
                {
                    self.shader.desc[self.desc_index] = value;
                    self.changed();
                }
                self.desc_index += 1;
            }
            _ => {}
        }
    }

    /// The program is no longer the one it was (anything but its float constants).
    fn changed(&mut self) {
        self.stamp = fresh_stamp();
        self.shared = None;
    }

    /// The program and its constants as they are now, to hand to another thread.
    fn share(&mut self) -> Arc<Shader> {
        self.shared
            .get_or_insert_with(|| Arc::new(self.shader.clone()))
            .clone()
    }

    fn uniform_word(&mut self, value: u32) {
        self.float_words.push(value);
        let need = if self.float_f32 { 4 } else { 3 };
        if self.float_words.len() == need {
            let w = std::mem::take(&mut self.float_words);
            let comps = if self.float_f32 {
                // Words arrive as w, z, y, x.
                [
                    f32::from_bits(w[3]),
                    f32::from_bits(w[2]),
                    f32::from_bits(w[1]),
                    f32::from_bits(w[0]),
                ]
            } else {
                unpack_f24x4(&w)
            };
            if self.float_index < crate::shader::FLOAT_UNIFORMS
                && self.shader.float_uniforms[self.float_index].map(f32::to_bits)
                    != comps.map(f32::to_bits)
            {
                self.shader.float_uniforms[self.float_index] = comps;
                self.shared = None;
            }
            self.float_index += 1;
        }
    }
}

impl kitsune_memory::state::State for ShaderUnit {
    fn save(&self, w: &mut kitsune_memory::state::Writer) {
        self.shader.save(w);
        self.float_index.save(w);
        self.float_words.save(w);
        self.float_f32.save(w);
        self.code_index.save(w);
        self.desc_index.save(w);
    }

    fn load(r: &mut kitsune_memory::state::Reader<'_>) -> Result<Self> {
        Ok(Self {
            shader: r.get()?,
            float_index: r.get()?,
            float_words: r.get()?,
            float_f32: r.get()?,
            code_index: r.get()?,
            desc_index: r.get()?,
            ..Self::default()
        })
    }
}
kitsune_memory::impl_state!(Stats {
    lists,
    draws,
    triangles,
    fragments,
    tested,
    skipped
});
kitsune_memory::impl_state!(RenderedColor {
    addr,
    width,
    height,
    format,
    fragments,
    order,
    top,
    bottom
});

/// A PICA breakpoint requested through `KITSUNE_PICA_BREAK` (a debugging aid).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DebugBreak {
    /// Stop (dump state) when this register is written.
    Reg(u32),
    /// Dump state before a draw whose colour target is at this physical address.
    Draw(u32),
}

/// Parses `KITSUNE_PICA_BREAK`, either `reg:<hex>` or `draw:<hex physical target>`.
fn parse_pica_break(spec: &str) -> Option<DebugBreak> {
    let (kind, value) = spec.split_once(':')?;
    let value = u32::from_str_radix(value.trim_start_matches("0x"), 16).ok()?;
    match kind {
        "reg" => Some(DebugBreak::Reg(value)),
        "draw" => Some(DebugBreak::Draw(value)),
        _ => None,
    }
}

/// Which pictures are left out while the host is behind the console's pace.
///
/// A picture is the draws into one colour buffer between two of its transfers to a screen (or
/// fills). It is left out whole or not at all: one that had begun when the host fell behind is
/// finished, and one left out stays so even if its draws run on after the host has caught up.
/// A buffer loses at most one picture each time the host says it is behind, so that a game
/// that sends two pictures in one frame's time does not lose both. A buffer that is drawn to
/// and never transferred or filled (a shadow or a reflection kept from frame to frame) is
/// never left out.
#[derive(Debug, Default)]
struct Hurry {
    armed: bool,
    /// Colour buffers whose picture is being left out.
    holed: Vec<u32>,
    /// Those that already lost a picture since the host last said it was behind.
    spent: Vec<u32>,
    /// Those whose picture has draws made.
    started: Vec<u32>,
}

impl Hurry {
    /// Whether a draw into the colour buffer at `addr` is to be left out.
    fn leaves_out(&mut self, addr: u32) -> bool {
        if self.holed.contains(&addr) {
            return true;
        }
        if self.started.contains(&addr) {
            return false;
        }
        // There are only ever a few buffers; the cap is against a game that never reuses one.
        if self.armed && !self.spent.contains(&addr) && self.holed.len() < 16 {
            self.holed.push(addr);
            self.spent.push(addr);
            return true;
        }
        if self.started.len() >= 16 {
            self.started.remove(0);
        }
        self.started.push(addr);
        false
    }
}

/// The GPU state machine.
pub struct Pica {
    regs: Box<[u32; REG_COUNT]>,
    vs: ShaderUnit,
    gs: ShaderUnit,
    /// Host code of the vertex programs drawn with.
    native: NativePrograms,
    /// Vertex programs as GLSL, for a backend that shades vertices itself.
    hosted: HostPrograms,
    /// The colour buffer whose draws are left out (see [`Pica::leave_out`]), and how many
    /// have been.
    left_out: Option<(u32, u64)>,
    /// Leaving pictures out when the host is behind (see [`Pica::hurry`]).
    hurry: Hurry,
    /// `KITSUNE_HOST_WHY`: draws and vertices by who shaded them and why, since last told.
    host_why: std::collections::BTreeMap<&'static str, (usize, usize)>,
    spare: Spare,
    fixed_index: usize,
    fixed_words: Vec<u32>,
    fixed: [[f32; 4]; 12],
    /// Immediate-mode submission (fixed attribute index 0xF): the vertices complete so far and
    /// not drawn yet, and the one being written with the number of attributes it has.
    immediate: Vec<[[f32; 4]; 16]>,
    immediate_vertex: ([[f32; 4]; 16], usize),
    target: Option<Target>,
    depth: Option<DepthTarget>,
    /// Colour buffers rendered into since the last [`Pica::begin_frame`].
    frame_colors: Vec<RenderedColor>,
    /// Monotonic counter for `RenderedColor::order`.
    frame_order: u64,
    textures: HashMap<(u32, usize, usize, u32), Arc<Texture>>,
    /// Counts the moments texture memory may have changed: the start of each command list (the
    /// CPU ran in between) and each write of the render targets back to memory.
    texture_epoch: u64,
    /// The epoch at which each decoded texture was last compared with its source bytes.
    texture_checked: HashMap<(u32, usize, usize, u32), u64>,
    worker: RenderPool,
    /// The hardware renderer that replaces the software rasteriser, when one is set, and what
    /// is known about its surfaces.
    backend: Option<Box<dyn hw::Backend>>,
    hw: hw::Tracking,
    /// The fog look-up table as written: 128 entries of 24 bits.
    fog_lut: Box<[u32; 128]>,
    /// Fragment lighting look-up tables as written, and decoded (until one is written again).
    lut_raw: Box<RawLuts>,
    luts: Mutex<Option<Arc<Luts>>>,
    /// What has been done so far.
    pub stats: Stats,
    /// Log lines about skipped or unusual work (bounded).
    pub notes: Vec<String>,
    /// When set, every draw is described in [`Pica::notes`] (the last 200 are kept).
    pub trace: bool,
    /// Counts of writes to selected trigger registers (when tracing).
    pub reg_hits: HashMap<u32, u64>,
    /// Colour targets already reported by `KITSUNE_DRAW_TARGETS`.
    reported_targets: HashSet<u32>,
    /// Command buffer (process address, byte size) a `CMDBUF_JUMP` write asked to continue in.
    pending_jump: Option<(u32, u32)>,
    /// Active breakpoint (debugging aid).
    debug_break: Option<DebugBreak>,
    /// Command list address to trace verbosely (debugging aid).
    debug_list: Option<u32>,
    /// Address of the command list currently executing.
    list_addr: u32,
    /// Index of the command word currently executing.
    list_index: usize,
}

impl std::fmt::Debug for Pica {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pica").field("stats", &self.stats).finish()
    }
}

impl Default for Pica {
    fn default() -> Self {
        Self::new()
    }
}

fn dim(w: u32) -> (usize, usize) {
    ((w & 0xFFF) as usize, (((w >> 12) & 0xFFF) + 1) as usize)
}

/// Most command buffers one submitted list may jump through.
const MAX_JUMPS: u32 = 65_536;

impl Pica {
    /// Creates a GPU in its reset state.
    pub fn new() -> Self {
        Self {
            regs: Box::new([0; REG_COUNT]),
            vs: ShaderUnit::default(),
            gs: ShaderUnit::default(),
            native: NativePrograms::default(),
            hosted: HostPrograms::default(),
            host_why: Default::default(),
            left_out: None,
            hurry: Hurry::default(),
            spare: Spare::default(),
            fixed_index: 0,
            immediate: Vec::new(),
            immediate_vertex: ([[0.0, 0.0, 0.0, 1.0]; 16], 0),
            fixed_words: Vec::new(),
            fixed: [[0.0, 0.0, 0.0, 1.0]; 12],
            target: None,
            depth: None,
            frame_colors: Vec::new(),
            frame_order: 0,
            textures: HashMap::new(),
            texture_epoch: 0,
            texture_checked: HashMap::new(),
            worker: RenderPool::spawn(),
            backend: None,
            hw: hw::Tracking::default(),
            fog_lut: Box::new([0; 128]),
            lut_raw: Box::new([[0; 256]; LUT_COUNT]),
            luts: Mutex::new(None),
            stats: Stats::default(),
            notes: Vec::new(),
            trace: false,
            reg_hits: HashMap::new(),
            reported_targets: HashSet::new(),
            pending_jump: None,
            debug_break: std::env::var("KITSUNE_PICA_BREAK")
                .ok()
                .and_then(|s| parse_pica_break(&s)),
            debug_list: std::env::var("KITSUNE_PICA_LIST")
                .ok()
                .and_then(|s| u32::from_str_radix(s.trim_start_matches("0x"), 16).ok()),
            list_addr: 0,
            list_index: 0,
        }
    }

    /// Dumps the PICA state at a breakpoint (a debugging aid).
    fn debug_dump(&self, why: &str) {
        let target = self.target.as_ref().map_or("none".to_string(), |t| {
            format!("{:#010x} {}x{} {:?}", t.addr, t.width, t.height, t.format)
        });
        eprintln!(
            "pica break {why}: list {:#010x} index {} target {target} dims {:x} colour {:#x} depth {:#x} fmt {:#x}/{:#x}",
            self.list_addr,
            self.list_index,
            self.regs[0x11E],
            self.regs[0x11D],
            self.regs[0x11C],
            self.regs[0x116],
            self.regs[0x117],
        );
    }

    fn note_hits(&mut self) {
        let mut hits: Vec<_> = self.reg_hits.iter().map(|(k, v)| (*k, *v)).collect();
        hits.sort();
        let msg = format!("register hits {hits:x?}");
        self.notes.push(msg);
    }

    fn note(&mut self, msg: String) {
        let cap = std::env::var("KITSUNE_GPU_NOTES")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(200);
        if self.notes.len() >= cap {
            self.notes.remove(0);
        }
        self.notes.push(msg);
    }

    /// Runs the command list of `size` bytes at guest virtual address `addr`.
    pub fn run_list(&mut self, mem: &mut AddressSpace, addr: u32, size: u32) -> Result<()> {
        self.stats.lists += 1;
        self.texture_epoch += 1;
        let d0 = self.stats.draws;
        if let Some(v) = std::env::var_os("KITSUNE_LIST_DUMP").and_then(|v| {
            v.into_string()
                .ok()
                .and_then(|v| u32::from_str_radix(&v, 16).ok())
        }) && v == addr
            && let Ok(b) = mem.read_bytes(addr, size as usize)
        {
            let w: Vec<String> = b
                .as_chunks::<4>()
                .0
                .iter()
                .map(|c| format!("{:08x}", u32::from_le_bytes(*c)))
                .collect();
            eprintln!("dump {}", w.join(" "));
        }
        let r = self.run_list_at(mem, addr, size);
        if std::env::var_os("KITSUNE_LIST_TRACE").is_some() {
            eprintln!(
                "list {addr:#x} size {size:#x} draws {}",
                self.stats.draws - d0
            );
        }
        r
    }

    /// Runs the command buffer at `addr` and every buffer it jumps on to.
    fn run_list_at(&mut self, mem: &mut AddressSpace, addr: u32, size: u32) -> Result<()> {
        self.pending_jump = None;
        let mut next = Some((addr, size));
        let mut hops = 0;
        while let Some((addr, size)) = next.take() {
            timed(0, || self.run_buffer(mem, addr, size))?;
            if !self.immediate.is_empty() {
                self.draw_immediate(mem)?;
            }
            next = self.pending_jump.take();
            hops += 1;
            if hops > MAX_JUMPS {
                // A chain that never ends would hang the emulator; real lists are far shorter.
                self.stats.skipped += 1;
                break;
            }
        }
        // The render targets stay cached (and dirty) between lists; [`Pica::sync`] writes them
        // back before anything else touches the memory.
        Ok(())
    }

    /// Runs one command buffer until its end or until a command jumps to another buffer (left in
    /// `pending_jump`).
    fn run_buffer(&mut self, mem: &mut AddressSpace, addr: u32, size: u32) -> Result<()> {
        self.list_addr = addr;
        if self.trace && self.stats.lists.is_multiple_of(500) {
            self.note_hits();
        }
        let trace_list = self.debug_list == Some(addr);
        let words = mem.read_bytes(addr, (size & !7) as usize)?;
        let word =
            |i: usize| u32::from_le_bytes(words[i * 4..i * 4 + 4].try_into().unwrap_or([0; 4]));
        let total = words.len() / 4;
        let mut i = 0;
        'list: while i + 1 < total {
            let (param, header) = (word(i), word(i + 1));
            let id = header & 0xFFFF;
            let mask = (header >> 16) & 0xF;
            let extra = ((header >> 20) & 0xFF) as usize;
            let consecutive = header >> 31 != 0;
            self.list_index = i;
            if trace_list {
                eprintln!(
                    "pica list {addr:#010x} [{i}] reg {id:#06x} = {param:#010x} mask {mask:#x} extra {extra} cons {consecutive}"
                );
            }
            let mut reg = id;
            self.write_register(mem, reg, param, mask)?;
            // GPUREG_FINALIZE (0x10) is an action trigger (flush the pipeline), not a command
            // list terminator: the list continues after it.
            for k in 0..extra {
                if self.pending_jump.is_some() {
                    break 'list;
                }
                if consecutive {
                    reg += 1;
                }
                if i + 2 + k >= total {
                    break 'list;
                }
                self.write_register(mem, reg, word(i + 2 + k), mask)?;
            }
            if self.pending_jump.is_some() {
                break;
            }
            // Commands are padded to a multiple of 8 bytes.
            i += (2 + extra).div_ceil(2) * 2;
        }
        Ok(())
    }

    /// Writes the cached render targets back to memory and forgets them. Call before anything
    /// other than a command list reads or writes the buffers (fills, transfers, DMA).
    pub fn sync(&mut self, mem: &mut AddressSpace) -> Result<()> {
        self.flush(mem)?;
        self.hw_settle(mem, None)?;
        self.target = None;
        self.depth = None;
        Ok(())
    }

    /// The same when only the virtual ranges `ranges` (start and length) are about to be read
    /// or written: render targets elsewhere need not reach memory yet.
    pub fn sync_ranges(&mut self, mem: &mut AddressSpace, ranges: &[(u32, usize)]) -> Result<()> {
        self.flush(mem)?;
        for &(start, len) in ranges {
            match hw::virt_to_phys(start) {
                Some(phys) => self.hw_settle(mem, Some((phys, len)))?,
                // Not where render targets live, as far as is known: take no chances.
                None => self.hw_settle(mem, None)?,
            }
        }
        self.target = None;
        self.depth = None;
        Ok(())
    }

    /// The same before memory fills of the virtual ranges `fills` (start and end): a surface
    /// a fill covers whole is not written back, since nothing of it is left.
    pub fn sync_fills(&mut self, mem: &mut AddressSpace, fills: &[(u32, u32)]) -> Result<()> {
        self.flush(mem)?;
        self.hw_settle_fills(mem, fills)?;
        self.target = None;
        self.depth = None;
        Ok(())
    }

    /// Waits for the render thread and writes the render targets back to memory.
    pub fn flush(&mut self, mem: &mut AddressSpace) -> Result<()> {
        if self.target.is_none() && self.depth.is_none() {
            return Ok(());
        }
        self.texture_epoch += 1;
        let flush_start = std::time::Instant::now();
        if self.backend.is_some() {
            // The surfaces stay on the graphics card; memory gets them when something needs it.
            self.hw_defer();
            PROFILE[8].fetch_add(
                flush_start.elapsed().as_nanos() as u64,
                std::sync::atomic::Ordering::Relaxed,
            );
            return Ok(());
        }
        let b = {
            let Some(b) = timed(7, || self.worker.fetch()) else {
                return Ok(());
            };
            self.stats.fragments += b.fragments;
            let (triangles, tested) = self.worker.take_counts();
            self.stats.triangles += triangles;
            self.stats.tested += tested;
            b
        };
        let target = self.target.clone().filter(|_| b.color_dirty);
        if let Some(t) = target.as_ref()
            && let Some(base) = phys_to_virt(t.addr)
        {
            if crate::debug_env!("KITSUNE_FOREST_WRITE").is_some()
                && (0x1F10_0000..=0x1F27_0000).contains(&base)
            {
                eprintln!("forest write flush {base:#010x} {}x{}", t.width, t.height);
            }
            let out = tile_color(t, &b.pixels);
            if let Some(spec) = crate::debug_env!("KITSUNE_DUMP_TARGET")
                && let Some((phys, path)) = spec.split_once(':')
                && u32::from_str_radix(phys.trim_start_matches("0x"), 16).ok() == Some(t.addr)
            {
                let _ = std::fs::write(path, &out);
            }
            mem.kernel_write(base, &out)?;
            self.note_rendered_color(t, b.fragments, b.color_rows);
        }
        if let (Some(d), Some(depth)) = (self.depth.as_ref(), b.depth.as_ref())
            && b.depth_dirty
            && let Some(base) = phys_to_virt(d.addr)
        {
            mem.kernel_write(base, &tile_depth(d, depth))?;
        }
        PROFILE[8].fetch_add(
            flush_start.elapsed().as_nanos() as u64,
            std::sync::atomic::Ordering::Relaxed,
        );
        Ok(())
    }

    fn note_rendered_color(
        &mut self,
        t: &Target,
        fragments: u64,
        color_rows: Option<(usize, usize)>,
    ) {
        self.frame_order += 1;
        let order = self.frame_order;
        let (top, bottom) = color_rows.unwrap_or((0, t.height.saturating_sub(1)));
        if let Some(e) = self.frame_colors.iter_mut().find(|e| e.addr == t.addr) {
            e.fragments = e.fragments.saturating_add(fragments);
            e.width = t.width;
            e.height = t.height;
            e.format = t.format;
            e.order = order;
            e.top = e.top.min(top);
            e.bottom = e.bottom.max(bottom);
        } else {
            self.frame_colors.push(RenderedColor {
                addr: t.addr,
                width: t.width,
                height: t.height,
                format: t.format,
                fragments,
                order,
                top,
                bottom,
            });
        }
    }

    /// Writes the GPU state to a snapshot. The cached render targets are written back to memory
    /// first (and reloaded on the next draw), so the snapshot only holds registers, shader
    /// programs and the per-frame record of rendered colour buffers.
    pub fn save_state(
        &mut self,
        w: &mut kitsune_memory::state::Writer,
        mem: &mut AddressSpace,
    ) -> Result<()> {
        self.sync(mem)?;
        w.put(&self.regs);
        w.put(&self.vs);
        w.put(&self.gs);
        w.put(&self.fixed_index);
        w.put(&self.fixed_words);
        w.put(&self.fixed);
        w.put(&self.frame_colors);
        w.put(&self.frame_order);
        w.put(&self.stats);
        Ok(())
    }

    /// Writes the lighting look-up tables. They are kept apart from [`Pica::save_state`], at
    /// the end of the owner's state, so snapshots older than fragment lighting still load.
    pub fn save_lighting(&self, w: &mut kitsune_memory::state::Writer) {
        w.put(&self.lut_raw);
        w.put(&self.fog_lut);
    }

    /// Restores what [`Pica::save_lighting`] wrote, or clears the tables when `r` has nothing
    /// left (an older snapshot).
    pub fn load_lighting(&mut self, r: &mut kitsune_memory::state::Reader<'_>) -> Result<()> {
        self.lut_raw = if r.is_empty() {
            Box::new([[0; 256]; LUT_COUNT])
        } else {
            r.get()?
        };
        *self.luts.get_mut().unwrap_or_else(|e| e.into_inner()) = None;
        // The fog table came later still.
        self.fog_lut = if r.is_empty() {
            Box::new([0; 128])
        } else {
            r.get()?
        };
        Ok(())
    }

    /// The light environment of the next draw, when fragment lighting is enabled.
    fn lighting(&self) -> Option<Lighting> {
        if self.regs[0x8F] & 1 == 0 {
            return None;
        }
        let mut cache = self.luts.lock().unwrap_or_else(|e| e.into_inner());
        let luts = cache.get_or_insert_with(|| Arc::from(decode_luts(&self.lut_raw)));
        Lighting::from_regs(&self.regs[..], luts)
    }

    /// Restores what [`Pica::save_state`] wrote. Cached render targets and decoded textures are
    /// dropped; they are rebuilt from memory on demand.
    pub fn load_state(&mut self, r: &mut kitsune_memory::state::Reader<'_>) -> Result<()> {
        // Let the workers finish and discard whatever they were rendering.
        let _ = self.worker.fetch();
        self.hw.reset();
        self.target = None;
        self.depth = None;
        self.textures.clear();
        self.texture_checked.clear();
        self.pending_jump = None;
        self.regs = r.get()?;
        self.vs = r.get()?;
        self.gs = r.get()?;
        self.fixed_index = r.get()?;
        self.fixed_words = r.get()?;
        self.fixed = r.get()?;
        self.frame_colors = r.get()?;
        self.frame_order = r.get()?;
        self.stats = r.get()?;
        Ok(())
    }

    /// Starts a new frame: forgets which colour buffers the previous frame rendered into.
    pub fn begin_frame(&mut self) {
        self.frame_colors.clear();
        self.frame_order = 0;
    }

    /// The colour buffer that received the most fragments since [`Pica::begin_frame`]. This is the
    /// GPU's main rendered image for the frame (the 3D scene, when there is one).
    pub fn dominant_color(&self) -> Option<RenderedColor> {
        self.frame_colors
            .iter()
            .copied()
            .max_by_key(|c| (c.fragments, c.order))
    }

    /// The colour buffers the GPU rendered into since [`Pica::begin_frame`].
    pub fn rendered_colors(&self) -> &[RenderedColor] {
        &self.frame_colors
    }

    fn write_register(
        &mut self,
        mem: &mut AddressSpace,
        id: u32,
        value: u32,
        mask: u32,
    ) -> Result<()> {
        let id = id as usize & (REG_COUNT - 1);
        // Vertices submitted in immediate mode are drawn with the state they were written
        // under: anything else arriving ends the run.
        if !self.immediate.is_empty() && !(0x233..=0x235).contains(&id) {
            self.draw_immediate(mem)?;
        }
        let old = self.regs[id];
        let mut v = old;
        for b in 0..4 {
            if mask & (1 << b) != 0 {
                v = (v & !(0xFF << (8 * b))) | (value & (0xFF << (8 * b)));
            }
        }
        self.regs[id] = v;
        if self.debug_break == Some(DebugBreak::Reg(id as u32)) {
            self.debug_dump("reg");
        }
        if let Some(spec) = crate::debug_env!("KITSUNE_REG_TRACE")
            && u32::from_str_radix(spec.trim_start_matches("0x"), 16).ok() == Some(id as u32)
        {
            eprintln!("reg {id:#05x} = {v:#010x} (value {value:#x} mask {mask:#x})");
        }
        if self.trace && matches!(id, 0x23C | 0x23D | 0x22F | 0x231 | 0x22E) {
            self.stats.skipped += 0;
            *self.reg_hits.entry(id as u32).or_default() += 1;
        }
        match id {
            // Colour/depth buffer geometry changes: write back and drop cached targets. Games
            // write the same values again at the head of every list, which changes nothing.
            0x116 | 0x117 | 0x11C | 0x11D | 0x11E if v != old => {
                self.flush(mem)?;
                self.target = None;
                self.depth = None;
            }
            // Fog table data goes to the entry GPUREG_FOG_LUT_INDEX names, which moves on by one.
            0xE8..=0xEF => {
                let index = self.regs[0xE6] as usize & 0x7F;
                self.fog_lut[index] = value & 0xFF_FFFF;
                self.regs[0xE6] = (index as u32 + 1) & 0x7F;
            }
            // Lighting look-up table data goes to the entry GPUREG_LIGHTING_LUT_INDEX names
            // (table in bits 8..=12, entry in bits 0..=7), which then moves on by one.
            0x1C8..=0x1CF => {
                let index = self.regs[0x1C5];
                let (table, entry) = ((index >> 8) as usize & 0x1F, index as usize & 0xFF);
                if table < LUT_COUNT {
                    self.lut_raw[table][entry] = value & 0xFF_FFFF;
                    *self.luts.get_mut().unwrap_or_else(|e| e.into_inner()) = None;
                }
                self.regs[0x1C5] = (index & !0xFF) | ((entry as u32 + 1) & 0xFF);
            }
            0x280..=0x2AF => self.gs.write(id - 0x280, v, value),
            0x2B0..=0x2DF => self.vs.write(id - 0x2B0, v, value),
            0x232 => {
                self.fixed_index = (v & 0xF) as usize;
                self.fixed_words.clear();
                self.immediate_vertex = ([[0.0, 0.0, 0.0, 1.0]; 16], 0);
            }
            0x233..=0x235 => {
                self.fixed_words.push(value);
                if self.fixed_words.len() == 3 {
                    let w = std::mem::take(&mut self.fixed_words);
                    let comps = unpack_f24x4(&w);
                    if self.fixed_index == 0xF {
                        // Immediate mode (3dbrew, GPUREG_FIXEDATTRIB_INDEX): each value is the
                        // next attribute of a vertex, which is submitted once it has as many as
                        // GPUREG_VSH_NUM_ATTR says.
                        let perm =
                            u64::from(self.regs[0x2BB]) | (u64::from(self.regs[0x2BC]) << 32);
                        let (vertex, n) = &mut self.immediate_vertex;
                        vertex[((perm >> (4 * *n)) & 0xF) as usize] = comps;
                        *n += 1;
                        if *n > (self.regs[0x242] & 0xF) as usize {
                            self.immediate.push(*vertex);
                            self.immediate_vertex = ([[0.0, 0.0, 0.0, 1.0]; 16], 0);
                        }
                    } else {
                        if self.fixed_index < 12 {
                            self.fixed[self.fixed_index] = comps;
                        }
                        self.fixed_index += 1;
                    }
                }
            }
            // CMDBUF_JUMP0/1: continue in the command buffer set up in the SIZE/ADDR registers of
            // that channel (addresses and sizes in 8-byte units). This is a jump, not a call: the
            // rest of the current buffer is not run. Titles chain buffers this way (each one ends
            // by reprogramming a channel and jumping on), so the chain can be long.
            0x23C | 0x23D if v & 1 != 0 => {
                let ch = id - 0x23C;
                let size = (self.regs[0x238 + ch] & 0x1F_FFFF) << 3;
                let phys = self.regs[0x23A + ch] << 3;
                if let Some(base) = phys_to_virt(phys) {
                    self.pending_jump = Some((base, size));
                } else {
                    self.stats.skipped += 1;
                }
            }
            0x22E => self.draw(mem, Some(false), Vec::new())?,
            0x22F => self.draw(mem, Some(true), Vec::new())?,
            _ => {}
        }
        Ok(())
    }

    fn load_target(&mut self, mem: &mut AddressSpace) -> bool {
        if self.target.is_some() {
            return true;
        }
        let (width, height) = dim(self.regs[0x11E]);
        let fmt = match (self.regs[0x117] >> 16) & 7 {
            0 => PixelFormat::Rgba8,
            1 => PixelFormat::Rgb8,
            2 => PixelFormat::Rgb5a1,
            3 => PixelFormat::Rgb565,
            4 => PixelFormat::Rgba4,
            _ => return false,
        };
        let mut addr = self.regs[0x11D] << 3;
        if let Some(spec) = crate::debug_env!("KITSUNE_FORCE_COLORBUF") {
            let mut parts = spec.split(':');
            let from = parts
                .next()
                .and_then(|v| u32::from_str_radix(v.trim_start_matches("0x"), 16).ok());
            let to = parts
                .next()
                .and_then(|v| u32::from_str_radix(v.trim_start_matches("0x"), 16).ok());
            if let (Some(f), Some(t2)) = (from, to)
                && addr == f
            {
                eprintln!("forced colorbuf {addr:#x} -> {t2:#x}");
                addr = t2;
            }
        }
        let Some(base) = phys_to_virt(addr) else {
            return false;
        };
        if width == 0 || height == 0 || width % 8 != 0 || height % 8 != 0 {
            return false;
        }
        let bpp = fmt.bytes();
        let target = Target {
            addr,
            width,
            height,
            format: fmt,
        };
        // Memory must hold whatever else was drawn where this buffer is.
        if self.hw_late_elsewhere(addr, target.len(), Some(&target), None)
            && (self.flush(mem).is_err()
                || self.hw_settle(mem, Some((addr, target.len()))).is_err())
        {
            return false;
        }
        // With a backend, the bytes are only needed if its surface does not hold them yet.
        let hash = if self.backend.is_some() {
            match hw::hash_memory(mem, base, width * height * bpp) {
                Some(hash) => hash,
                None => return false,
            }
        } else {
            0
        };
        let known = (width, height, bpp, hash);
        if self.backend.is_some() && self.hw_color_current(addr, known) {
            self.hw_bind_color(addr, known, fmt, None, |_| Vec::new());
            self.target = Some(target);
            return true;
        }
        let mut raw = std::mem::take(&mut self.spare.surface);
        if mem.read_into(base, width * height * bpp, &mut raw).is_err() {
            return false;
        }
        let decode = |raw: &[u8]| {
            let mut pixels = vec![[0u8; 4]; width * height];
            let tiles_per_row = width / 8;
            for ty in 0..height / 8 {
                for tx in 0..tiles_per_row {
                    let base_off = (ty * tiles_per_row + tx) * 64 * bpp;
                    let tile = &raw[base_off..base_off + 64 * bpp];
                    let corner = ty * 8 * width + tx * 8;
                    if fmt == PixelFormat::Rgba8 {
                        // The usual format, without going through the per-pixel format switch.
                        for (s, &(mx, my)) in tile.as_chunks::<4>().0.iter().zip(&MORTON_XY) {
                            pixels[corner + my * width + mx] = [s[3], s[2], s[1], s[0]];
                        }
                    } else {
                        for (s, &(mx, my)) in tile.chunks_exact(bpp).zip(&MORTON_XY) {
                            pixels[corner + my * width + mx] = fmt.read(s);
                        }
                    }
                }
            }
            pixels
        };
        if self.backend.is_some() {
            self.hw_bind_color(addr, known, fmt, Some(&raw), decode);
        } else {
            self.worker.install_color(width, height, decode(&raw));
        }
        self.spare.surface = raw;
        self.target = Some(target);
        true
    }

    fn load_depth(&mut self, mem: &mut AddressSpace) {
        if self.depth.is_some() {
            return;
        }
        let (width, height) = dim(self.regs[0x11E]);
        let (bits, stencil, bytes) = match self.regs[0x116] & 3 {
            0 => (16, false, 2),
            2 => (24, false, 3),
            3 => (24, true, 4),
            _ => return,
        };
        let addr = self.regs[0x11C] << 3;
        let Some(base) = phys_to_virt(addr) else {
            return;
        };
        let target = DepthTarget {
            addr,
            bits,
            stencil,
            width,
            height,
        };
        if self.hw_late_elsewhere(addr, target.len(), None, Some(&target)) {
            // Writing those back unbinds the colour buffer too.
            if self.flush(mem).is_err()
                || self.hw_settle(mem, Some((addr, target.len()))).is_err()
                || !self.load_target(mem)
            {
                return;
            }
        }
        let hash = if self.backend.is_some() {
            match hw::hash_memory(mem, base, width * height * bytes) {
                Some(hash) => hash,
                None => return,
            }
        } else {
            0
        };
        let known = (width, height, bytes, hash);
        if self.backend.is_some() && self.hw_depth_current(addr, known) {
            self.hw_bind_depth(addr, known, None, |_| Vec::new());
            self.depth = Some(target);
            return;
        }
        let mut raw = std::mem::take(&mut self.spare.surface);
        if mem
            .read_into(base, width * height * bytes, &mut raw)
            .is_err()
        {
            return;
        }
        let decode = |raw: &[u8]| {
            let mut depth = vec![0u32; width * height];
            // Tile by tile (8x8 pixels in Morton order), which is how the buffer is laid out.
            let tiles_per_row = width / 8;
            for (t, tile) in raw
                .chunks_exact(64 * bytes)
                .take(tiles_per_row * (height / 8))
                .enumerate()
            {
                let corner = (t / tiles_per_row) * 8 * width + (t % tiles_per_row) * 8;
                for (r, &(mx, my)) in tile.chunks_exact(bytes).zip(&MORTON_XY) {
                    let i = corner + my * width + mx;
                    match bytes {
                        2 => depth[i] = u32::from(u16::from_le_bytes([r[0], r[1]])) << 8,
                        3 => depth[i] = u32::from_le_bytes([r[0], r[1], r[2], 0]),
                        _ => depth[i] = u32::from_le_bytes([r[0], r[1], r[2], r[3]]),
                    }
                }
            }
            depth
        };
        if self.backend.is_some() {
            self.hw_bind_depth(addr, known, Some(&raw), decode);
        } else {
            self.worker.install_depth(decode(&raw));
        }
        self.spare.surface = raw;
        self.depth = Some(target);
    }

    fn texture(&mut self, mem: &mut AddressSpace, unit: usize) -> Option<(Arc<Texture>, Sampler)> {
        let (dim_r, param_r, addr_r, type_r, border_r) = match unit {
            0 => (0x82, 0x83, 0x85, 0x8E, 0x81),
            1 => (0x92, 0x93, 0x95, 0x96, 0x91),
            _ => (0x9A, 0x9B, 0x9D, 0x9E, 0x99),
        };
        let (height, width) = (
            (self.regs[dim_r] & 0x7FF) as usize,
            ((self.regs[dim_r] >> 16) & 0x7FF) as usize,
        );
        let param = self.regs[param_r];
        let format = TextureFormat::from_id(self.regs[type_r] & 0xF)?;
        let phys = (self.regs[addr_r] & 0x0FFF_FFFF) << 3;
        if crate::debug_env!("KITSUNE_TEX_SCAN").is_some()
            && (0x1810_0000..=0x1826_FFFF).contains(&phys)
        {
            eprintln!(
                "forest tex {phys:#010x} {width}x{height} fmt {}",
                self.regs[type_r] & 0xF
            );
        }
        let sampler = Sampler {
            wrap_s: Wrap::from_id((param >> 12) & 7),
            wrap_t: Wrap::from_id((param >> 8) & 7),
            linear: param & 2 != 0,
            border: self.regs[border_r].to_le_bytes(),
        };
        let key = (phys, width, height, self.regs[type_r] & 0xF);
        let base = phys_to_virt(phys)?;
        if width == 0 || height == 0 {
            return None;
        }
        // A texture that overlaps the render targets must see the draws still queued for them.
        let len = format.byte_size(width, height) as u32;
        let overlaps = |addr: u32, bytes: usize| {
            let (a, b) = (phys, phys.wrapping_add(len));
            addr < b && a < addr.wrapping_add(bytes as u32)
        };
        let hit = self
            .target
            .as_ref()
            .is_some_and(|t| overlaps(t.addr, t.width * t.height * t.format.bytes()))
            || self.depth.as_ref().is_some_and(|d| {
                overlaps(
                    d.addr,
                    d.width * d.height * if d.bits == 16 { 2 } else { 4 },
                )
            });
        if hit {
            let _ = self.flush(mem);
            self.target = None;
            self.depth = None;
        }
        // A surface memory is behind can stay so when the backend will sample the surface
        // itself (see `texture_source`): the whole of it as RGBA8, and not the colour buffer
        // this draw goes to.
        let whole = format == TextureFormat::Rgba8;
        let color = self.hw.late_color.get(&phys).filter(|t| {
            whole
                && (t.width, t.height, t.format.bytes()) == (width, height, 4)
                && t.addr != self.regs[0x11D] << 3
        });
        let depth = self
            .hw
            .late_depth
            .get(&phys)
            .filter(|d| whole && (d.width, d.height, d.bytes()) == (width, height, 4));
        if self.hw_late_elsewhere(phys, len as usize, color, depth) {
            let _ = self.hw_settle(mem, Some((phys, len as usize)));
        }
        // Nothing has written memory since this texture was last compared: it is still current.
        if self.texture_checked.get(&key) == Some(&self.texture_epoch)
            && let Some(t) = self.textures.get(&key)
        {
            return Some((t.clone(), sampler));
        }
        let mut data = std::mem::take(&mut self.spare.texture);
        mem.read_into(base, format.byte_size(width, height), &mut data)
            .ok()?;
        self.texture_checked.insert(key, self.texture_epoch);
        // The memory may have changed since the texture was last decoded: reuse the decoded copy
        // only if its source bytes are identical.
        if let Some(t) = self.textures.get(&key)
            && t.data == data
        {
            self.spare.texture = data;
            return Some((t.clone(), sampler));
        }
        let t = Arc::new(Texture::new(format, width, height, data));
        self.textures.insert(key, t.clone());
        Some((t, sampler))
    }

    /// Draws the vertices submitted in immediate mode since the last draw.
    /// From now on, draws into the colour buffer at the virtual address `addr` are left out
    /// (registers still change as the lists say); `None` ends it. Returns how many draws were
    /// left out since the last call. For whoever knows that what is drawn there will not be
    /// seen (the picture for the right eye, see `kitsune_hle::gsp`).
    pub fn leave_out(&mut self, addr: Option<u32>) -> u64 {
        let before = self.left_out.map_or(0, |(_, count)| count);
        self.left_out = addr.map(|addr| (addr, 0));
        before
    }

    /// While `on`, a picture that is begun is left out: the lists are still read, so every
    /// register, uniform and program the game sets is as it would be, but its draws are not
    /// made. For a host that is behind the console's pace. See [`Hurry`].
    pub fn hurry(&mut self, on: bool) {
        self.hurry.armed = on;
        if on {
            self.hurry.spent.clear();
        }
    }

    /// The colour buffer at `addr` is about to be transferred to a screen: whether its picture
    /// was left out, and so is not to be shown.
    pub fn take_hole(&mut self, addr: u32) -> bool {
        self.hurry.started.retain(|&a| a != addr);
        let before = self.hurry.holed.len();
        self.hurry.holed.retain(|&a| a != addr);
        self.hurry.holed.len() != before
    }

    /// The memory from `start` to `end` was filled: a colour buffer there starts a new picture.
    pub fn filled(&mut self, start: u32, end: u32) {
        self.hurry.started.retain(|a| !(start..end).contains(a));
        self.hurry.holed.retain(|a| !(start..end).contains(a));
    }

    fn draw_immediate(&mut self, mem: &mut AddressSpace) -> Result<()> {
        let vertices = std::mem::take(&mut self.immediate);
        self.draw(mem, None, vertices)
    }

    /// Draws from the attribute buffers (`indexed` says whether through the index buffer), or,
    /// with `indexed` absent, the `immediate` vertices in the order given.
    fn draw(
        &mut self,
        mem: &mut AddressSpace,
        indexed: Option<bool>,
        immediate: Vec<[[f32; 4]; 16]>,
    ) -> Result<()> {
        self.stats.draws += 1;
        if let Some((addr, count)) = &mut self.left_out
            && phys_to_virt(self.regs[0x11D] << 3) == Some(*addr)
        {
            *count += 1;
            return Ok(());
        }
        if let Some(addr) = phys_to_virt(self.regs[0x11D] << 3)
            && self.hurry.leaves_out(addr)
        {
            return Ok(());
        }
        // Textures first: reading one may have to write the render targets back (and drop them).
        let units = timed(1, || self.texture_units(mem));
        if !timed(2, || self.load_target(mem)) {
            self.stats.skipped += 1;
            self.note("draw skipped: unusable colour buffer".to_string());
            return Ok(());
        }
        timed(2, || self.load_depth(mem));
        if let Some(addr) = self.target.as_ref().map(|t| t.addr)
            && self.debug_break == Some(DebugBreak::Draw(addr))
        {
            self.debug_dump("draw");
        }
        if crate::debug_env!("KITSUNE_DRAW_TARGETS").is_some()
            && let Some(t) = &self.target
        {
            let (addr, width, height, format) = (t.addr, t.width, t.height, t.format);
            if self.reported_targets.insert(addr) {
                eprintln!("draw target {addr:#010x} {width}x{height} {format:?}");
            }
        }
        let count = self.regs[0x228] as usize;
        if self.trace && count == 0 {
            *self.reg_hits.entry(0x2280).or_default() += 1;
        }
        let first = self.regs[0x22A] as usize;
        let base = (self.regs[0x200] & 0x0FFF_FFFF) << 3;
        let indices: Vec<usize> = if indexed.is_none() {
            Vec::new()
        } else if indexed == Some(true) {
            let cfg = self.regs[0x227];
            let Some(at) = phys_to_virt(base + (cfg & 0x0FFF_FFFF)) else {
                self.stats.skipped += 1;
                return Ok(());
            };
            let wide = cfg >> 31 != 0;
            let Ok(raw) = mem.read_bytes(at, count * if wide { 2 } else { 1 }) else {
                self.stats.skipped += 1;
                return Ok(());
            };
            (0..count)
                .map(|i| {
                    if wide {
                        usize::from(u16::from_le_bytes([raw[2 * i], raw[2 * i + 1]]))
                    } else {
                        usize::from(raw[i])
                    }
                })
                .collect()
        } else {
            (first..first + count).collect()
        };
        let mode = (self.regs[0x25E] >> 8) & 3;
        let geometry = self.regs[0x229] & 3 == 2;
        let mut output_map = [0u32; 7];
        output_map.copy_from_slice(&self.regs[0x50..0x57]);
        // A backend that shades vertices itself takes the large draws (a character's model);
        // the small ones (text, symbols) are placed here, to the pixel.
        let drawn = if indexed.is_none() {
            immediate.len()
        } else {
            indices.len()
        };
        let host = if !geometry && self.hw_shades_vertices(drawn) {
            match self
                .hosted
                .program(&self.vs.shader, self.vs.stamp, &output_map)
            {
                Some(program) if self.hosted.hold == 0 => Some(program),
                Some(_) => {
                    self.hosted.hold -= 1;
                    None
                }
                None => {
                    self.hosted.hold = HOST_HOLD;
                    None
                }
            }
        } else {
            None
        };
        if crate::debug_env!("KITSUNE_HOST_WHY").is_some() {
            let why = if host.is_some() {
                "host"
            } else if geometry {
                "geometry"
            } else if !self.hw_shades_vertices(drawn) {
                "small"
            } else if self.hosted.hold == HOST_HOLD {
                "refused"
            } else {
                "held"
            };
            let tally = self.host_why.entry(why).or_default();
            tally.0 += 1;
            tally.1 += drawn;
            if self.stats.draws.is_multiple_of(5000) {
                eprintln!("host why: {:?}", self.host_why);
                self.host_why.clear();
            }
        }
        // Vertex shader per unique vertex.
        let mut inputs = immediate;
        let mut spare = std::mem::take(&mut self.spare.vertex);
        let mut raw = None;
        let mut probe = Vec::new();
        let order: Vec<usize> = timed(3, || {
            if indexed.is_none() {
                return (0..inputs.len()).collect();
            }
            let (first, last) = indices
                .iter()
                .fold((usize::MAX, 0), |(lo, hi), &ix| (lo.min(ix), hi.max(ix)));
            let fetcher = (first <= last)
                .then(|| self.vertex_fetcher(mem, first, last, &mut spare))
                .flatten();
            // The backend reads the buffers as they are, if it shades this draw and can.
            if host.is_some()
                && let Some(fetcher) = &fetcher
            {
                raw = RawVertices::new(fetcher, &indices);
                if raw.is_some() {
                    probe.extend(indices.iter().take(PROBED).map(|&ix| fetcher.inputs(ix)));
                }
            }
            if raw.is_some() {
                if let Some(fetcher) = fetcher {
                    spare.extend(fetcher.buffers.into_iter().map(|(data, _)| data));
                    spare.truncate(16);
                }
                return Vec::new();
            }
            // Where each vertex index already shaded sits in `inputs` (indices are 16-bit at
            // most, or a consecutive run).
            let mut slots = vec![usize::MAX; if first <= last { last - first + 1 } else { 0 }];
            inputs.reserve(slots.len().min(indices.len()));
            let order: Vec<usize> = indices
                .iter()
                .map(|&ix| {
                    let slot = &mut slots[ix - first];
                    if *slot == usize::MAX {
                        inputs.push(match &fetcher {
                            Some(f) => f.inputs(ix),
                            None => self.vertex_inputs(mem, ix),
                        });
                        *slot = inputs.len() - 1;
                    }
                    *slot
                })
                .collect();
            if let Some(fetcher) = fetcher {
                spare.extend(fetcher.buffers.into_iter().map(|(data, _)| data));
                spare.truncate(16);
            }
            order
        });
        self.spare.vertex = spare;
        if crate::debug_env!("KITSUNE_DRAW_LOG").is_some() {
            let r = &self.regs;
            eprintln!(
                "DRAW {} verts target {:#x} blend {:#x} {:#x} {:#x} alpha {:#x} stencil {:#x} {:#x} depth {:#x} w {:#x} {:#x} {:#x} {:#x} zfmt {} cull {} tev0 {:x} {:x} {:x}",
                drawn,
                r[0x11D] << 3,
                r[0x100],
                r[0x101],
                r[0x102],
                r[0x104],
                r[0x105],
                r[0x106],
                r[0x107],
                r[0x112],
                r[0x113],
                r[0x114],
                r[0x115],
                r[0x116],
                r[0x40],
                r[0xC0],
                r[0xC1],
                r[0xC2]
            );
        }
        if crate::debug_env!("KITSUNE_DRAW_LOG").is_some_and(|v| v == "2") {
            let r = &self.regs;
            let stage = |b: usize| {
                format!(
                    "{:x}/{:x}/{:x}/{:x}/{:x}",
                    r[b],
                    r[b + 1],
                    r[b + 2],
                    r[b + 3],
                    r[b + 4]
                )
            };
            eprintln!(
                "  #{} tex {:x} t0 {:x}@{:x} f{:x} t1 {:x}@{:x} f{:x} t2 {:x}@{:x} f{:x} light {:x} cfg {:x} {:x} n {:x} tev {} | {} | {} | {} | {} | {} upd {:x} buf {:x}",
                self.stats.draws,
                r[0x80],
                r[0x82],
                r[0x85] << 3,
                r[0x8E],
                r[0x92],
                r[0x95] << 3,
                r[0x96],
                r[0x9A],
                r[0x9D] << 3,
                r[0x9E],
                r[0x8F],
                r[0x1C3],
                r[0x1C4],
                r[0x1C2],
                stage(0xC0),
                stage(0xC8),
                stage(0xD0),
                stage(0xD8),
                stage(0xF0),
                stage(0xF8),
                r[0xE0],
                r[0xFD]
            );
            if r[0x80] & 0x2000 != 0 {
                eprintln!(
                    "   attr {:x} {:x} map {:x} {:x} n {:x} fixed {:?} outmap {:x?} lights {:x?} lutin {:x} {:x} {:x}",
                    r[0x201],
                    r[0x202],
                    r[0x2BB],
                    r[0x2BC],
                    r[0x2B9],
                    self.fixed,
                    &r[0x50..0x57],
                    &r[0x140..0x150],
                    r[0x1D0],
                    r[0x1D1],
                    r[0x1D9]
                );
            }
        }
        if self.trace {
            let r = &self.regs;
            let cached_target = self.target.as_ref().map_or(0, |t| t.addr);
            let msg = format!(
                "draw #{} {} verts mode {} gs {} indexed {} target {}x{} fmt {} taddr {:#x} cached {:#x} regs {:#x} {:#x} {:#x} {:#x} {:#x} vp {:#x}/{:#x} off {:#x} scissor {:#x} {:#x} {:#x} cull {} depth {:#x} units {:?} blend {:#x}/{:#x} tex {:#x} {:#x} {:#x}",
                self.stats.draws,
                indices.len(),
                mode,
                geometry,
                indexed == Some(true),
                dim(r[0x11E]).0,
                dim(r[0x11E]).1,
                (r[0x117] >> 16) & 7,
                r[0x11D] << 3,
                cached_target,
                r[0x11E],
                r[0x11C],
                r[0x11D],
                r[0x116],
                r[0x117],
                r[0x41],
                r[0x43],
                r[0x68],
                r[0x65],
                r[0x66],
                r[0x67],
                r[0x40] & 3,
                r[0x107],
                units
                    .iter()
                    .map(|u| u.as_ref().map(|u| (u.0.width, u.0.height, u.0.format)))
                    .collect::<Vec<_>>(),
                r[0x100],
                r[0x101],
                r[0x85] << 3,
                r[0x95] << 3,
                r[0x9D] << 3
            );
            self.note(msg);
        }
        if self.trace {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            self.vs.shader.code[..256].hash(&mut h);
            let key = 0x1_0000_0000u64 | (h.finish() & 0xFFFF_FFFF);
            *self
                .reg_hits
                .entry((key & 0xFFFF_FFFF) as u32 ^ 0x5000_0000)
                .or_default() += 1;
        }
        let (tw, th) = self.target.as_ref().map_or((0, 0), |t| (t.width, t.height));
        let mut job = GeometryJob {
            host,
            raw,
            probe,
            native: self.native.code(&self.vs.shader, self.vs.stamp),
            shader: self.vs.share(),
            inputs: Arc::new(inputs),
            shading: Vec::new(),
            shaded: None,
            order,
            mode,
            output_map,
            geometry: geometry.then(|| GeometryStage {
                shader: self.gs.share(),
                n_attr: ((self.regs[0x289] & 0xF) + 1) as usize,
                vs_outputs: ((self.regs[0x24A] & 0xF) + 1) as usize,
                perm: u64::from(self.regs[0x28B]) | (u64::from(self.regs[0x28C]) << 32),
            }),
            state: self.draw_state(units, tw, th),
        };
        if self.backend.is_some() {
            // A hardware backend gets its draws in order; their vertices are shaded meanwhile.
            if self.depth.is_none() {
                self.hw_unbind_depth();
            }
            let unit_addrs = [0x85, 0x95, 0x9D].map(|r| (self.regs[r] & 0x0FFF_FFFF) << 3);
            timed(6, || self.hw_draw(job, unit_addrs));
            return Ok(());
        }
        if !self.trace {
            // The geometry thread shades, assembles and sets up the triangles while this one
            // carries on with the command list.
            self.worker.draw(Box::new(job));
            return Ok(());
        }
        // Tracing describes the triangles, so it works them out here.
        let tris = job.triangles();
        let active = job.state.program.len();
        self.note(format!("  {active} active combiner stages"));
        if let Some(t) = tris.first() {
            self.note(format!(
                "  v0 color {:?} uv {:?} v2 color {:?}",
                &t[0].attr[..4],
                &t[0].attr[4..6],
                &t[2].attr[..4]
            ));
        }
        let r = &self.regs;
        let tev: Vec<String> = [0xC0usize, 0xC8, 0xD0, 0xD8, 0xF0, 0xF8]
            .iter()
            .map(|&b| {
                format!(
                    "[{:#x} {:#x} {:#x} {:#x} {:#x}]",
                    r[b],
                    r[b + 1],
                    r[b + 2],
                    r[b + 3],
                    r[b + 4]
                )
            })
            .collect();
        self.note(format!(
            "  tev {} upd {:#x} buf {:#x} alphatest {:#x} lighting {:#x} stencil {:#x} {:#x} \
             write {:#x} read {:#x}",
            tev.join(" "),
            r[0xE0],
            r[0xFD],
            r[0x104],
            r[0x8F],
            r[0x105],
            r[0x106],
            r[0x115],
            r[0x114]
        ));
        if self.regs[0x8F] & 1 != 0 {
            let first = tris.first().map(|t| t[0].attr);
            let r = &self.regs;
            let line = format!(
                "  light cfg {:#x} {:#x} abs {:#x} sel {:#x} scale {:#x} ambient {:#x} count {} \
                 perm {:#x} light0 {:x?} quat {:.3?} view {:.3?}",
                r[0x1C3],
                r[0x1C4],
                r[0x1D0],
                r[0x1D1],
                r[0x1D2],
                r[0x1C0],
                (r[0x1C2] & 7) + 1,
                r[0x1D9],
                &r[0x140..0x14C],
                first.map(|a| [a[11], a[12], a[13], a[14]]),
                first.map(|a| [a[15], a[16], a[17]]),
            );
            self.note(line);
        }
        let (prepared, n, tested) = setup_triangles(&job.state, &tris);
        self.stats.triangles += n;
        self.stats.tested += tested;
        self.worker.ready(job.state, prepared);
        let mut lo = [f32::MAX; 2];
        let mut hi = [f32::MIN; 2];
        for t in &tris {
            for v in t {
                if v.pos[3] > 0.0 {
                    for k in 0..2 {
                        let p = v.pos[k] / v.pos[3];
                        lo[k] = lo[k].min(p);
                        hi[k] = hi[k].max(p);
                    }
                }
            }
        }
        self.note(format!(
            "  -> {} tris raster, ndc x {:.2}..{:.2} y {:.2}..{:.2}",
            n, lo[0], hi[0], lo[1], hi[1]
        ));
        Ok(())
    }

    fn texture_units(&mut self, mem: &mut AddressSpace) -> [Option<(Arc<Texture>, Sampler)>; 3] {
        let cfg = self.regs[0x80];
        [0, 1, 2].map(|u| {
            if cfg & (1 << u) != 0 {
                self.texture(mem, u)
            } else {
                None
            }
        })
    }

    /// Fetches the attributes of vertex `index` from the attribute buffers, runs the vertex
    /// shader, and maps its outputs through the output map.
    /// Reads the attribute buffers for vertices `first..=last` in one go. `None` when some of that
    /// memory cannot be read (or the range is implausibly large); the caller then reads vertex by
    /// vertex, which tolerates unreadable attributes one at a time.
    fn vertex_fetcher(
        &self,
        mem: &AddressSpace,
        first: usize,
        last: usize,
        spare: &mut Vec<Vec<u8>>,
    ) -> Option<VertexFetcher> {
        let base = (self.regs[0x200] & 0x0FFF_FFFF) << 3;
        let formats = u64::from(self.regs[0x201]) | (u64::from(self.regs[0x202]) << 32);
        let fixed_mask = (self.regs[0x202] >> 16) & 0xFFF;
        let perm = u64::from(self.regs[0x2BB]) | (u64::from(self.regs[0x2BC]) << 32);
        let register = |id: usize| ((perm >> (4 * id)) & 0xF) as usize;
        let fixed = (0..12usize)
            .filter(|a| fixed_mask & (1 << a) != 0)
            .map(|a| (register(a), self.fixed[a]))
            .collect();
        let mut attributes = Vec::new();
        let mut buffers = Vec::new();
        for b in 0..12usize {
            let off = self.regs[0x203 + 3 * b];
            let c1 = self.regs[0x204 + 3 * b];
            let c2 = self.regs[0x205 + 3 * b];
            let n = (c2 >> 28) as usize;
            let stride = ((c2 >> 16) & 0xFF) as usize;
            if n == 0 {
                continue;
            }
            let comps = u64::from(c1) | (u64::from(c2 & 0xFFFF) << 32);
            let (mut at, mut used) = (0usize, 0usize);
            for k in 0..n {
                let id = ((comps >> (4 * k)) & 0xF) as usize;
                if id >= 12 {
                    at += 4 * (id - 11);
                    continue;
                }
                let f = (formats >> (4 * id)) & 0xF;
                let (ty, count) = ((f & 3) as u32, (f >> 2 & 3) as usize + 1);
                let size = [1usize, 1, 2, 4][ty as usize];
                if fixed_mask & (1 << id) == 0 {
                    attributes.push(BufferAttribute {
                        buffer: buffers.len(),
                        offset: at,
                        ty,
                        count,
                        register: register(id),
                    });
                    used = used.max(at + size * count);
                }
                at += size * count;
            }
            let len = (last - first) * stride + used;
            if len > 16 << 20 {
                return None;
            }
            let start = base.wrapping_add(off).wrapping_add((first * stride) as u32);
            let mut data = spare.pop().unwrap_or_default();
            mem.read_into(phys_to_virt(start)?, len, &mut data).ok()?;
            buffers.push((data, stride));
        }
        Some(VertexFetcher {
            fixed,
            attributes,
            buffers,
            first,
        })
    }

    fn vertex_inputs(&self, mem: &AddressSpace, index: usize) -> [[f32; 4]; 16] {
        let base = (self.regs[0x200] & 0x0FFF_FFFF) << 3;
        let fmt_low = u64::from(self.regs[0x201]);
        let fmt_high = u64::from(self.regs[0x202]);
        let formats = fmt_low | (fmt_high << 32);
        let fixed_mask = (self.regs[0x202] >> 16) & 0xFFF;
        let perm = u64::from(self.regs[0x2BB]) | (u64::from(self.regs[0x2BC]) << 32);
        let mut regs = Registers::default();
        // Fixed attributes first, then buffer-sourced ones overwrite.
        for a in 0..12usize {
            if fixed_mask & (1 << a) != 0 {
                let reg = ((perm >> (4 * a)) & 0xF) as usize;
                regs.input[reg] = self.fixed[a];
            }
        }
        for b in 0..12usize {
            let off = self.regs[0x203 + 3 * b];
            let c1 = self.regs[0x204 + 3 * b];
            let c2 = self.regs[0x205 + 3 * b];
            let n = (c2 >> 28) as usize;
            let stride = ((c2 >> 16) & 0xFF) as usize;
            if n == 0 {
                continue;
            }
            let comps = u64::from(c1) | (u64::from(c2 & 0xFFFF) << 32);
            let mut at = base + off + (index * stride) as u32;
            for k in 0..n {
                let id = ((comps >> (4 * k)) & 0xF) as usize;
                if id >= 12 {
                    at += 4 * (id as u32 - 11);
                    continue;
                }
                let f = (formats >> (4 * id)) & 0xF;
                let (ty, cnt) = ((f & 3) as u32, (f >> 2 & 3) as usize + 1);
                let size = [1usize, 1, 2, 4][ty as usize];
                let mut value = [0.0, 0.0, 0.0, 1.0];
                if let Some(va) = phys_to_virt(at)
                    && let Ok(raw) = mem.read_bytes(va, size * cnt)
                {
                    for (c, v) in value.iter_mut().enumerate().take(cnt) {
                        let r = &raw[c * size..(c + 1) * size];
                        *v = match ty {
                            0 => f32::from(r[0] as i8),
                            1 => f32::from(r[0]),
                            2 => f32::from(i16::from_le_bytes([r[0], r[1]])),
                            _ => f32::from_bits(u32::from_le_bytes([r[0], r[1], r[2], r[3]])),
                        };
                    }
                }
                if fixed_mask & (1 << id) == 0 {
                    let reg = ((perm >> (4 * id)) & 0xF) as usize;
                    regs.input[reg] = value;
                }
                at += (size * cnt) as u32;
            }
        }
        regs.input
    }

    fn draw_state(
        &self,
        units: [Option<(Arc<Texture>, Sampler)>; 3],
        tw: usize,
        th: usize,
    ) -> DrawState {
        let r = &self.regs;
        let mut stages = [Stage::default(); 6];
        for (i, st) in stages.iter_mut().enumerate() {
            let b = if i < 4 {
                0xC0 + 8 * i
            } else {
                0xF0 + 8 * (i - 4)
            };
            *st = Stage {
                source: r[b],
                operand: r[b + 1],
                combiner: r[b + 2],
                constant: unpack_color(r[b + 3]),
                identity: i > 0
                    && r[0xE0] & ((1 << (7 + i)) | (1 << (11 + i))) == 0
                    && r[b] & 0x000F_000F == 0x000F_000F
                    && r[b + 1] & 0x0077_000F == 0
                    && r[b + 2] & 0x000F_000F == 0
                    && r[b + 4] & 0x0003_0003 == 0,
                n_rgb: inputs_of(r[b + 2] & 0xF),
                n_alpha: inputs_of((r[b + 2] >> 16) & 0xF),
                rgb_scale: [1.0, 2.0, 4.0, 1.0][(r[b + 4] & 3) as usize],
                alpha_scale: [1.0, 2.0, 4.0, 1.0][((r[b + 4] >> 16) & 3) as usize],
            };
        }
        let mut uses_tex = [false; 3];
        for st in stages.iter().filter(|st| !st.identity) {
            let (rgb_read, alpha_read) = st.inputs_read();
            for k in (0..rgb_read).chain(3..3 + alpha_read) {
                let sh = if k < 3 { 4 * k } else { 16 + 4 * (k - 3) };
                let id = (st.source >> sh) & 0xF;
                if (3..=5).contains(&id) {
                    uses_tex[(id - 3) as usize] = true;
                }
                if id == 15 {
                    uses_tex[0] = true;
                }
            }
        }
        let mut scissor = (0, 0, tw as i32, th as i32);
        if r[0x65] & 3 == 3 {
            let (pos, end) = (r[0x66], r[0x67]);
            scissor = (
                (pos & 0x3FF) as i32,
                ((pos >> 16) & 0x3FF) as i32,
                ((end & 0x3FF) + 1) as i32,
                (((end >> 16) & 0x3FF) + 1) as i32,
            );
        }
        let vp = r[0x68];
        let lighting = self.lighting();
        let program = compile_stages(&stages, r[0xE0], lighting.is_some());
        let uses_light = lighting.is_some() && program.iter().any(|c| c.reads(8) || c.reads(9));
        let combines_tex = uses_tex;
        if let Some(unit) = lighting
            .as_ref()
            .and_then(Lighting::bump_unit)
            .filter(|_| uses_light)
        {
            uses_tex[unit] = true;
        }
        DrawState {
            uses_light,
            program,
            lighting,
            buffer_color: unpack_color(r[0xFD]),
            tex2_uses_tc1: r[0x80] & (1 << 13) != 0,
            tex0_projected: (r[0x83] >> 28) & 7 == 3,
            uses_tex,
            combines_tex,
            alpha_test: r[0x104],
            depth_ctl: r[0x107],
            depth_write: r[0x115] & 2 != 0,
            stencil: Stencil::from_regs(&r[..]),
            // With blending off the colour goes through a logic operation (GPUREG_LOGIC_OP).
            // "No operation" (6) leaves the colour buffer as it is: Super Mario 3D Land
            // draws its shadow volumes so, for the stencil alone.
            logic: if (r[0x100] >> 8) & 1 != 0 {
                LOGIC_COPY
            } else {
                (r[0x102] & 0xF) as u8
            },
            color_write: r[0x113] & 0xF != 0 && ((r[0x100] >> 8) & 1 != 0 || r[0x102] & 0xF != 6),
            // Adding the source times one to the destination times zero is the source itself:
            // such a "blend" needs neither the destination pixel nor the arithmetic.
            blend: (r[0x100] >> 8) & 1 != 0 && r[0x101] & 0xFFFF_0707 != 0x0101_0000,
            blend_func: r[0x101],
            blend_color: unpack_color(r[0x103]),
            half_w: f24_to_f32(r[0x41] & 0xFF_FFFF),
            half_h: f24_to_f32(r[0x43] & 0xFF_FFFF),
            vp_x: (((vp & 0x3FF) as i32) << 22 >> 22) as f32,
            vp_y: ((((vp >> 16) & 0x3FF) as i32) << 22 >> 22) as f32,
            transform: r[0x4C] & 1 != 0,
            scale: f24_to_f32(r[0x4D] & 0xFF_FFFF),
            offset: f24_to_f32(r[0x4E] & 0xFF_FFFF),
            w_buffer: r[0x6D] & 1 == 0,
            cull: r[0x40] & 3,
            scissor,
            tw: tw as i32,
            th: th as i32,
            units,
            fog_mode: r[0xE0] & 7,
            fog_lut: (r[0xE0] & 7 == 5).then(|| Arc::new(decode_fog_lut(&self.fog_lut))),
            fog_zflip: r[0xE0] & (1 << 16) != 0,
            fog_color: [
                (r[0xE1] & 0xFF) as f32 / 255.0,
                ((r[0xE1] >> 8) & 0xFF) as f32 / 255.0,
                ((r[0xE1] >> 16) & 0xFF) as f32 / 255.0,
            ],
            fog_slope: (r[0xE2] as u16 as i16) as f32 / 2048.0,
            fog_offset: (r[0xE3] as u16 as i16) as f32 / 2048.0,
        }
    }
}

/// Maps shader output registers through the output map (which semantic each output register
/// component carries) into a vertex.
/// Where the output map sends each component of the output registers, worked out once for
/// a draw: the same for every one of its vertices.
struct OutputPlan {
    /// (component of the output registers, counted across them; place in the vertex: 0 to 3
    /// its position, the attributes from 4 on), in the order the map gives them: a later one
    /// to the same place wins.
    moves: [(u8, u8); 28],
    len: usize,
}

impl OutputPlan {
    fn new(map: &[u32; 7]) -> Self {
        let mut plan = Self {
            moves: [(0, 0); 28],
            len: 0,
        };
        for (o, word) in map.iter().enumerate() {
            for c in 0..4 {
                let sem = (word >> (8 * c)) & 0x1F;
                let to = match sem {
                    0..=3 => sem,
                    8..=11 => 4 + (sem - 8),
                    0xC => 4 + 4,
                    0xD => 4 + 5,
                    0x10 => 4 + 6,
                    0xE => 4 + 7,
                    0xF => 4 + 8,
                    0x16 => 4 + 9,
                    0x17 => 4 + 10,
                    4..=7 => 4 + (sem + 7),
                    0x12..=0x14 => 4 + (sem - 3),
                    _ => continue,
                };
                plan.moves[plan.len] = ((4 * o + c) as u8, to as u8);
                plan.len += 1;
            }
        }
        plan
    }

    /// The vertex the output registers `out` describe.
    fn decode(&self, out: &VertexRegs) -> Vertex {
        let mut v = Vertex::default();
        v.attr[0..4].copy_from_slice(&[1.0; 4]);
        let out = out.as_flattened();
        for &(from, to) in &self.moves[..self.len] {
            let value = out[from as usize];
            match to {
                0..=3 => v.pos[to as usize] = value,
                _ => v.attr[to as usize - 4] = value,
            }
        }
        v
    }
}

thread_local! {
    /// Allocations a thread that assembles draws keeps from one draw to the next: the
    /// vertex shader's outputs, the vertices they describe and the triangles of those.
    static SPARE_SHADED: std::cell::RefCell<Vec<VertexRegs>> =
        const { std::cell::RefCell::new(Vec::new()) };
    static SPARE_UNIQUE: std::cell::RefCell<Vec<Vertex>> =
        const { std::cell::RefCell::new(Vec::new()) };
    static SPARE_TRIANGLES: std::cell::RefCell<Vec<[Vertex; 3]>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// Gives the triangles [`GeometryJob::triangles`] returned back to be used for a later draw.
fn recycle_triangles(tris: Vec<[Vertex; 3]>) {
    SPARE_TRIANGLES.set(tris);
}

/// The geometry shader stage of a draw: its program and how vertex shader outputs feed it.
struct GeometryStage {
    shader: Arc<Shader>,
    /// Attributes one invocation reads.
    n_attr: usize,
    /// Output registers each vertex shader run contributes.
    vs_outputs: usize,
    /// Which input register each attribute goes to (4 bits each).
    perm: u64,
}

impl GeometryStage {
    /// Runs the geometry shader over groups of vertex shader outputs, returning the triangles it
    /// emits. Each invocation takes as many consecutive vertices as the input buffer config
    /// implies (attributes in the input buffer divided by vertex shader outputs per vertex).
    fn run(&self, raw: &[VertexRegs], map: &[u32; 7]) -> Vec<[Vertex; 3]> {
        let plan = OutputPlan::new(map);
        let per_call = (self.n_attr / self.vs_outputs.max(1)).max(1);
        let mut tris = Vec::new();
        let mut runner = Runner::new(&self.shader);
        for group in raw.chunks(per_call) {
            if group.len() < per_call {
                break;
            }
            let mut regs = Registers::default();
            for k in 0..self.n_attr {
                let (vtx, out) = (k / self.vs_outputs, k % self.vs_outputs);
                let dst = ((self.perm >> (4 * k)) & 0xF) as usize;
                regs.input[dst] = group[vtx][out];
            }
            runner.run(&mut regs);
            for t in &regs.emitted {
                tris.push([plan.decode(&t[0]), plan.decode(&t[1]), plan.decode(&t[2])]);
            }
        }
        tris
    }
}

/// How many of a draw's first vertices are shaded here when the backend shades the draw: enough
/// for the two triangles of a quad however they are given.
const PROBED: usize = 6;

/// Everything needed to turn one draw call into triangles for the rasteriser, captured when the
/// command list issued it so that the work can happen on another thread.
struct GeometryJob {
    shader: Arc<Shader>,
    /// The vertex program as host code, if it has any.
    native: Option<Arc<Native>>,
    /// The vertex program as GLSL, when the backend is to shade this draw's vertices.
    host: Option<Arc<vertex_glsl::VertexProgram>>,
    /// The vertex buffers as they are, when the backend reads them itself: `inputs` and
    /// `order` are then empty.
    raw: Option<RawVertices>,
    /// With `raw`: the input registers of the draw's first vertices, in order ([`PROBED`]
    /// of them at most), to see here how the draw lies on the target.
    probe: Vec<VertexRegs>,
    /// Shader input registers of each distinct vertex.
    inputs: Arc<Vec<VertexRegs>>,
    /// Parts of `inputs` being shaded elsewhere, in order and covering all of it (or empty):
    /// each range of vertices and where its outputs arrive.
    shading: Vec<(
        std::ops::Range<usize>,
        std::sync::mpsc::Receiver<Vec<VertexRegs>>,
    )>,
    /// The outputs of the vertex shader for `inputs`, once the parts have been gathered.
    shaded: Option<Vec<VertexRegs>>,
    /// For each vertex of the draw, in order, its position in `inputs`.
    order: Vec<usize>,
    /// Primitive mode: 0 triangles, 1 strip, 2 fan.
    mode: u32,
    /// GPUREG_SH_OUTMAP_O0..O6.
    output_map: [u32; 7],
    geometry: Option<GeometryStage>,
    state: DrawState,
}

impl GeometryJob {
    /// Collects the parts being shaded elsewhere, if there are any; `wait` returns a part's
    /// outputs once they are there, or `None` if they will never come.
    fn gather(
        &mut self,
        mut wait: impl FnMut(&std::sync::mpsc::Receiver<Vec<VertexRegs>>) -> Option<Vec<VertexRegs>>,
    ) {
        if self.shading.is_empty() {
            return;
        }
        let mut shaded = Vec::with_capacity(self.inputs.len());
        for (range, part) in self.shading.drain(..) {
            match wait(&part) {
                Some(part) => shaded.extend(part),
                // Whoever had this part is gone: do it here.
                None => shaded.extend(shade_vertices(
                    &self.shader,
                    self.native.as_deref(),
                    &self.inputs[range],
                )),
            }
        }
        self.shaded = Some(shaded);
    }

    /// The first triangles of a draw the backend shades, shaded here: what [`Self::triangles`]
    /// would give for the draw's first [`PROBED`] vertices.
    fn first_triangles(&self) -> Vec<[Vertex; 3]> {
        let inputs: Vec<VertexRegs> = if self.raw.is_some() {
            self.probe.clone()
        } else {
            let first = self.order.iter().take(PROBED);
            first.map(|&slot| self.inputs[slot]).collect()
        };
        let shaded = shade_vertices(&self.shader, self.native.as_deref(), &inputs);
        let plan = OutputPlan::new(&self.output_map);
        let v: Vec<Vertex> = shaded.iter().map(|r| plan.decode(r)).collect();
        let mut tris = SPARE_TRIANGLES.take();
        tris.clear();
        match self.mode {
            1 => tris.extend((2..v.len()).map(|i| [v[i - 2 + i % 2], v[i - 1 - i % 2], v[i]])),
            2 => tris.extend((2..v.len()).map(|i| [v[0], v[i - 1], v[i]])),
            _ => tris.extend(v.as_chunks::<3>().0),
        }
        tris
    }

    /// Shades the vertices and assembles the draw's triangles.
    fn triangles(&mut self) -> Vec<[Vertex; 3]> {
        self.gather(|part| part.recv().ok());
        let inputs = std::mem::take(&mut self.inputs);
        let shaded = match self.shaded.take() {
            Some(shaded) => shaded,
            None => timed(4, || {
                shade_vertices(&self.shader, self.native.as_deref(), &inputs)
            }),
        };
        timed(5, || {
            if let Some(stage) = &self.geometry {
                let raws: Vec<VertexRegs> = self.order.iter().map(|&slot| shaded[slot]).collect();
                return stage.run(&raws, &self.output_map);
            }
            let plan = OutputPlan::new(&self.output_map);
            let mut unique = SPARE_UNIQUE.take();
            unique.clear();
            unique.extend(shaded.iter().map(|r| plan.decode(r)));
            SPARE_SHADED.set(shaded);
            let vertex = |i: usize| unique[self.order[i]];
            let n = self.order.len();
            let mut tris = SPARE_TRIANGLES.take();
            tris.clear();
            tris.reserve(n);
            match self.mode {
                1 => {
                    for i in 2..n {
                        tris.push(if i % 2 == 0 {
                            [vertex(i - 2), vertex(i - 1), vertex(i)]
                        } else {
                            [vertex(i - 1), vertex(i - 2), vertex(i)]
                        });
                    }
                }
                2 => {
                    for i in 2..n {
                        tris.push([vertex(0), vertex(i - 1), vertex(i)]);
                    }
                }
                _ => {
                    for i in (2..n).step_by(3) {
                        tris.push([vertex(i - 2), vertex(i - 1), vertex(i)]);
                    }
                }
            }
            SPARE_UNIQUE.set(unique);
            tris
        })
    }
}

/// Clips the triangles and turns what is left into screen-space setup data. Also returns how many
/// triangles reached the rasteriser's setup and the pixels in their bounding boxes.
fn setup_triangles(st: &DrawState, tris: &[[Vertex; 3]]) -> (Vec<Prepared>, u64, u64) {
    let mut out = Vec::with_capacity(tris.len());
    let (mut triangles, mut tested) = (0u64, 0u64);
    let mut push = |tri: &[Vertex; 3]| {
        triangles += 1;
        if let Some(p) = prepare(st, tri) {
            tested += p.pixels();
            out.push(p);
        }
    };
    for tri in tris {
        // Clip against the near (z <= 0) and far (z >= -w) planes in homogeneous space. Most
        // triangles are entirely between them and need no clipping.
        if tri
            .iter()
            .all(|v| v.pos[2] <= 0.0 && v.pos[2] + v.pos[3] >= 0.0)
        {
            push(tri);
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
            push(&[poly[0], poly[i], poly[i + 1]]);
        }
    }
    drop(push);
    (out, triangles, tested)
}

/// What the thread running command lists sends to the geometry thread.
enum GeometryMsg {
    /// A draw to shade, assemble, set up and queue for the rasteriser.
    Draw(Box<GeometryJob>),
    /// A draw whose triangles are already set up.
    Ready(Box<Job>),
    /// Hand everything queued so far to the rasteriser, then report the triangles set up and
    /// the pixels in their bounding boxes since the last report.
    Sync(std::sync::mpsc::Sender<(u64, u64)>),
}

/// A draw's triangles ready for the rasteriser, with the triangles set up and the pixels in their
/// bounding boxes.
type SetUp = (Job, u64, u64);
/// A draw for a geometry worker, and where its result goes.
type GeometryTask = (Box<GeometryJob>, std::sync::mpsc::Sender<SetUp>);

/// A draw on its way to the rasteriser.
enum InFlight {
    Done(Box<Job>),
    /// Being worked out by a geometry worker.
    Working(std::sync::mpsc::Receiver<SetUp>),
}

/// Shades, assembles and sets up whole draws, several at a time.
fn geometry_worker(tasks: &Mutex<std::sync::mpsc::Receiver<GeometryTask>>) {
    loop {
        let task = match tasks.lock() {
            Ok(rx) => rx.recv(),
            Err(_) => return,
        };
        let Ok((mut job, reply)) = task else {
            return;
        };
        let tris = job.triangles();
        let (prepared, triangles, tested) = timed(6, || setup_triangles(&job.state, &tris));
        let _ = reply.send(((job.state, prepared), triangles, tested));
    }
}

/// Takes draws in the order they were issued, has the geometry workers turn them into triangles
/// and feeds the rasteriser in that same order, so the thread running the command list does not
/// wait for vertex shading.
fn geometry_main(jobs: &std::sync::mpsc::Receiver<GeometryMsg>, shared: &PoolShared) {
    let n = std::thread::available_parallelism()
        .map_or(1, |n| n.get())
        .saturating_sub(1)
        .clamp(1, 6);
    let (tasks, queue) = std::sync::mpsc::channel::<GeometryTask>();
    let queue = Arc::new(Mutex::new(queue));
    for _ in 0..n {
        let queue = queue.clone();
        std::thread::spawn(move || geometry_worker(&queue));
    }
    // Draws issued and not yet handed over, oldest first.
    let mut in_flight: VecDeque<InFlight> = VecDeque::new();
    // Draws not yet handed to the rasteriser (small draws go in groups) and their area.
    let mut pending: Vec<Arc<Job>> = Vec::new();
    let mut pending_area = 0u64;
    let mut counts = (0u64, 0u64);
    let submit = |pending: &mut Vec<Arc<Job>>, area: &mut u64| {
        *area = 0;
        if pending.is_empty() {
            return;
        }
        let batch = Arc::new(std::mem::take(pending));
        let mut state = shared.lock();
        state.trim();
        state.batches.push_back(batch);
        drop(state);
        shared.work.notify_all();
    };
    loop {
        // Hand over the draws at the head of the line that are ready; with `wait`, all of them.
        let mut advance = |in_flight: &mut VecDeque<InFlight>, wait: bool| {
            while let Some(front) = in_flight.pop_front() {
                let job = match front {
                    InFlight::Done(job) => *job,
                    InFlight::Working(result) => {
                        let got = if wait {
                            result.recv().ok()
                        } else {
                            match result.try_recv() {
                                Ok(got) => Some(got),
                                Err(std::sync::mpsc::TryRecvError::Empty) => {
                                    in_flight.push_front(InFlight::Working(result));
                                    return;
                                }
                                Err(std::sync::mpsc::TryRecvError::Disconnected) => None,
                            }
                        };
                        // A draw whose worker died is dropped.
                        let Some((job, triangles, tested)) = got else {
                            continue;
                        };
                        counts.0 += triangles;
                        counts.1 += tested;
                        job
                    }
                };
                pending_area += job.1.iter().map(Prepared::pixels).sum::<u64>();
                pending.push(Arc::new(job));
                if pending_area >= 20_000 || pending.len() >= 128 {
                    submit(&mut pending, &mut pending_area);
                }
            }
        };
        advance(&mut in_flight, false);
        let msg = if in_flight.is_empty() {
            match jobs.recv() {
                Ok(msg) => msg,
                Err(_) => return,
            }
        } else {
            match jobs.recv_timeout(std::time::Duration::from_micros(50)) {
                Ok(msg) => msg,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
            }
        };
        match msg {
            GeometryMsg::Draw(job) => {
                let (reply, result) = std::sync::mpsc::channel();
                if tasks.send((job, reply)).is_ok() {
                    in_flight.push_back(InFlight::Working(result));
                }
            }
            GeometryMsg::Ready(job) => in_flight.push_back(InFlight::Done(job)),
            GeometryMsg::Sync(reply) => {
                advance(&mut in_flight, true);
                submit(&mut pending, &mut pending_area);
                let _ = reply.send(std::mem::take(&mut counts));
            }
        }
    }
}

/// Subpixel positions per pixel (four fraction bits).
const SUBPIXEL: i64 = 16;
/// Largest subpixel coordinate kept, so edge functions stay far inside an `i64`.
const MAX_FIXED: f32 = (1u64 << 28) as f32;

/// Screen-space setup data for one triangle.
struct Prepared {
    s: [[f32; 3]; 3],
    /// Attributes divided by clip-space w, for perspective-correct interpolation.
    aow: [[f32; NATTR]; 3],
    inv_w: [f32; 3],
    /// All three vertices have the same w: attributes are linear in screen space.
    affine: bool,
    /// Raw vertex attributes, and their differences from the third vertex's.
    attr: [[f32; NATTR]; 3],
    da: [[f32; NATTR]; 2],
    inv_area: f32,
    edges: [[f32; 3]; 2],
    /// Integer edge functions `[a, b, c]` over positions in subpixels, one per vertex (the edge
    /// opposite to it): a pixel is covered when all three are non-negative at its centre.
    cover: [[i64; 3]; 3],
    /// One over twice the triangle's area in subpixels: turns an edge function into a weight.
    inv_area2: f32,
    /// Inclusive window-space bounds (y counts from the bottom).
    min_x: i32,
    max_x: i32,
    min_y: i32,
    max_y: i32,
}

impl Prepared {
    fn pixels(&self) -> u64 {
        ((self.max_x - self.min_x + 1) as u64) * ((self.max_y - self.min_y + 1) as u64)
    }
}

/// A horizontal slice of the render target, rendered independently of the other slices.
struct Band<'a> {
    first_row: usize,
    width: usize,
    pixels: &'a mut [[u8; 4]],
    depth: Option<&'a mut [u32]>,
    fragments: u64,
    color_dirty: bool,
    depth_dirty: bool,
}

fn prepare(st: &DrawState, tri: &[Vertex; 3]) -> Option<Prepared> {
    let mut s = [[0.0f32; 3]; 3];
    let mut inv_w = [0.0f32; 3];
    for (i, v) in tri.iter().enumerate() {
        let w = v.pos[3];
        if w <= 0.0 {
            return None;
        }
        inv_w[i] = 1.0 / w;
        let (nx, ny, nz) = (v.pos[0] / w, v.pos[1] / w, v.pos[2] / w);
        let mut depth = if st.transform {
            st.scale * nz + st.offset
        } else {
            -nz
        };
        if st.w_buffer {
            depth *= w;
        }
        s[i] = [
            st.vp_x + st.half_w * (nx + 1.0),
            st.vp_y + st.half_h * (ny + 1.0),
            depth,
        ];
    }
    // Positions snap to sixteenths of a pixel, and coverage is decided on those with integer
    // edge functions, so two triangles sharing an edge agree exactly on the pixels along it.
    let mut fixed = [[0i64; 2]; 3];
    for (f, p) in fixed.iter_mut().zip(&mut s) {
        for k in 0..2 {
            f[k] = (p[k] * SUBPIXEL as f32)
                .round()
                .clamp(-MAX_FIXED, MAX_FIXED) as i64;
            p[k] = f[k] as f32 / SUBPIXEL as f32;
        }
    }
    let [f0, f1, f2] = fixed;
    let area2 = (f1[0] - f0[0]) * (f2[1] - f0[1]) - (f2[0] - f0[0]) * (f1[1] - f0[1]);
    if area2 == 0 {
        return None;
    }
    let area = area2 as f32 / (SUBPIXEL * SUBPIXEL) as f32;
    let sign = area2.signum();
    let cover = [(f1, f2), (f2, f0), (f0, f1)].map(|(a, b)| {
        let (ea, eb) = (sign * (a[1] - b[1]), sign * (b[0] - a[0]));
        // A pixel centre exactly on an edge: when blending (or under a logic operation that
        // reads the colour there), it must be drawn by only one of
        // the two triangles the edge separates, or it is blended twice (a line of darker dots
        // along the diagonal of a translucent quad). Their edge functions there are opposite,
        // so the signs of the coefficients pick exactly one. Opaque triangles keep the edge
        // on both sides: drawing it twice changes nothing, and meshes whose pieces do not
        // meet at shared vertices show no cracks.
        let mixes = st.blend || !matches!(st.logic, 0 | 3..=5);
        let owned = !mixes || ea > 0 || (ea == 0 && eb > 0);
        [
            ea,
            eb,
            sign * (a[0] * b[1] - b[0] * a[1]) - i64::from(!owned),
        ]
    });
    match st.cull {
        1 if area > 0.0 => return None,
        2 if area < 0.0 => return None,
        _ => {}
    }
    let fold = |f: fn(f32, f32) -> f32, init: f32, k: usize| s.iter().map(|p| p[k]).fold(init, f);
    let (sx0, sy0, sx1, sy1) = st.scissor;
    let min_x = (fold(f32::min, f32::MAX, 0).floor() as i32).max(0).max(sx0);
    let max_x = (fold(f32::max, f32::MIN, 0).ceil() as i32)
        .min(st.tw - 1)
        .min(sx1 - 1);
    let min_y = (fold(f32::min, f32::MAX, 1).floor() as i32).max(0).max(sy0);
    let max_y = (fold(f32::max, f32::MIN, 1).ceil() as i32)
        .min(st.th - 1)
        .min(sy1 - 1);
    if min_x > max_x || min_y > max_y {
        return None;
    }
    let mut attrs = [tri[0].attr, tri[1].attr, tri[2].attr];
    if st.lighting.is_some() {
        // A quaternion and its negative are the same rotation: bring the three to the same
        // side so interpolating between them does not pass through zero.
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
    let mut aow = [[0.0f32; NATTR]; 3];
    for (i, v) in attrs.iter().enumerate() {
        for k in 0..NATTR {
            aow[i][k] = v[k] * inv_w[i];
        }
    }
    // Barycentric weights are linear in the pixel position: w = (a * x + b * y + c) / area.
    let edges = [
        [
            s[1][1] - s[2][1],
            s[2][0] - s[1][0],
            s[1][0] * s[2][1] - s[2][0] * s[1][1],
        ],
        [
            s[2][1] - s[0][1],
            s[0][0] - s[2][0],
            s[2][0] * s[0][1] - s[0][0] * s[2][1],
        ],
    ];
    let affine = (inv_w[0] - inv_w[1]).abs() <= inv_w[0] * 1e-6
        && (inv_w[0] - inv_w[2]).abs() <= inv_w[0] * 1e-6;
    let mut raw = [[0.0f32; NATTR]; 3];
    let mut da = [[0.0f32; NATTR]; 2];
    for k in 0..NATTR {
        for (i, v) in attrs.iter().enumerate() {
            raw[i][k] = v[k];
        }
        da[0][k] = raw[0][k] - raw[2][k];
        da[1][k] = raw[1][k] - raw[2][k];
    }
    Some(Prepared {
        s,
        aow,
        inv_w,
        affine,
        attr: raw,
        da,
        inv_area: 1.0 / area,
        edges,
        cover,
        inv_area2: 1.0 / area2.abs() as f32,
        min_x,
        max_x,
        min_y,
        max_y,
    })
}

/// Fragments gathered before the pipeline runs on them.
const BATCH: usize = 64;

/// A batch of fragments of one triangle, and the working storage of the pipeline that shades
/// them. Running each step over the whole batch (sample, then each combiner stage, then the
/// tests and the write) decides what the step does once per batch instead of once per pixel.
struct FragBatch {
    n: usize,
    /// Pixel index inside the band, 24-bit depth and interpolated depth of each fragment.
    index: [u32; BATCH],
    d24: [u32; BATCH],
    depth: [f32; BATCH],
    /// Texture coordinates of each fragment for the three units.
    uv: [[[f32; 2]; BATCH]; 3],
    /// Combiner inputs by slot (see [`CStage`]): 0 primary colour, 1-3 textures, 4 zero,
    /// 5 buffer, 6 stage constant, 7 previous stage (the pipeline's result at the end),
    /// 8 and 9 the primary and secondary colours of fragment lighting.
    slots: [[[f32; 4]; BATCH]; 10],
    /// What the combiner buffer becomes after the next stage (see [`texenv`]).
    next: [[f32; 4]; BATCH],
    /// Normal quaternion and view vector of each fragment, for lighting.
    quat: [[f32; 4]; BATCH],
    view: [[f32; 3]; BATCH],
    /// The three inputs of the stage being evaluated, and scratch for a separate alpha function.
    inp: [[[f32; 4]; BATCH]; 3],
    tmp: [[f32; 4]; BATCH],
}

impl FragBatch {
    fn new() -> Box<Self> {
        Box::new(Self {
            n: 0,
            index: [0; BATCH],
            d24: [0; BATCH],
            depth: [0.0; BATCH],
            uv: [[[0.0; 2]; BATCH]; 3],
            slots: [[[0.0; 4]; BATCH]; 10],
            next: [[0.0; 4]; BATCH],
            quat: [[0.0; 4]; BATCH],
            view: [[0.0; 3]; BATCH],
            inp: [[[0.0; 4]; BATCH]; 3],
            tmp: [[0.0; 4]; BATCH],
        })
    }
}

thread_local! {
    /// Each rendering thread keeps one batch, so bands do not pay for setting one up.
    static FRAGMENTS: std::cell::RefCell<Box<FragBatch>> = std::cell::RefCell::new(FragBatch::new());
}

/// Rasterises every prepared triangle into the rows of one band.
fn render_band(st: &DrawState, prepared: &[Prepared], band: &mut Band<'_>) {
    FRAGMENTS.with_borrow_mut(|fb| raster_band(st, prepared, band, fb));
}

fn raster_band(st: &DrawState, prepared: &[Prepared], band: &mut Band<'_>, fb: &mut FragBatch) {
    let rows = band.pixels.len() / band.width;
    let (first, last) = (band.first_row as i32, (band.first_row + rows) as i32 - 1);
    for p in prepared {
        // Window y counts from the bottom; memory row 0 is the top of the render target, so a
        // viewport that is shorter than the target ends up in its last rows.
        let (row_lo, row_hi) = (st.th - 1 - p.max_y, st.th - 1 - p.min_y);
        let (r0, r1) = (row_lo.max(first), row_hi.min(last));
        if r0 > r1 {
            continue;
        }
        let [[a0, b0, c0], [a1, b1, c1]] = p.edges;
        let (d0, d1) = (a0 * p.inv_area, a1 * p.inv_area);
        for row in r0..=r1 {
            let y = st.th - 1 - row;
            let py = y as f32 + 0.5;
            let px0 = p.min_x as f32 + 0.5;
            let w0_start = (c0 + a0 * px0 + b0 * py) * p.inv_area;
            let w1_start = (c1 + a1 * px0 + b1 * py) * p.inv_area;
            // Weights change linearly along the row (w2 = 1 - w0 - w1): find the span of x
            // where all three are non-negative instead of testing every pixel of the box.
            let d2 = -(d0 + d1);
            let w2_start = 1.0 - w0_start - w1_start;
            let (mut lo, mut hi) = (0i32, p.max_x - p.min_x);
            for (w, d) in [(w0_start, d0), (w1_start, d1), (w2_start, d2)] {
                if d > 0.0 {
                    // Increasing: non-negative from ceil(-w / d).
                    lo = lo.max((-w / d).ceil() as i32);
                } else if d < 0.0 {
                    // Decreasing: non-negative up to floor(w / -d).
                    hi = hi.min((w / -d).floor() as i32);
                } else if w < 0.0 {
                    lo = 1;
                    hi = 0;
                }
            }
            if lo > hi {
                continue;
            }
            // One pixel of slack on each side absorbs rounding; the per-pixel test stays.
            let (first_x, last_x) = (p.min_x + (lo - 1).max(0), (p.min_x + hi + 1).min(p.max_x));
            let (cx, cy) = (
                SUBPIXEL * i64::from(first_x) + SUBPIXEL / 2,
                SUBPIXEL * i64::from(y) + SUBPIXEL / 2,
            );
            let mut e = p.cover.map(|[a, b, c]| a * cx + b * cy + c);
            let step = p.cover.map(|[a, ..]| a * SUBPIXEL);
            let skip = (first_x - p.min_x) as f32;
            let (w0, w1) = (w0_start + d0 * skip, w1_start + d1 * skip);
            // Affine triangles step their attributes with one addition per pixel.
            let mut cur = [0.0f32; NATTR];
            let mut gx = [0.0f32; NATTR];
            // All attributes are interpolated, needed or not: nothing reads the others, and
            // fixed lanes compute the lot in less time than picking the needed ones takes.
            if p.affine {
                for k in 0..NATTR {
                    cur[k] = p.attr[2][k] + p.da[0][k] * w0 + p.da[1][k] * w1;
                    gx[k] = p.da[0][k] * d0 + p.da[1][k] * d1;
                }
            }
            let dm = st.depth_ctl;
            let depth_enabled = dm & 1 != 0;
            let row_base = (row as usize - band.first_row) * band.width;
            for x in first_x..=last_x {
                if e[0] >= 0 && e[1] >= 0 && e[2] >= 0 {
                    let w0 = e[0] as f32 * p.inv_area2;
                    let w1 = e[1] as f32 * p.inv_area2;
                    let w2 = 1.0 - w0 - w1;
                    let depth = if depth_enabled {
                        w0 * p.s[0][2] + w1 * p.s[1][2] + w2 * p.s[2][2]
                    } else {
                        0.0
                    };
                    // A fragment the depth test rejects is discarded whatever its colour, so
                    // test before anything else: hidden surfaces then cost one comparison.
                    let index = row_base + x as usize;
                    let d24 = (clamp01(depth) * 16_777_215.0) as u32;
                    // (With a stencil test the rejected fragment still updates the stencil,
                    // so the depth test waits for it.)
                    let hidden = depth_enabled
                        && st.stencil.is_none()
                        && band
                            .depth
                            .as_deref()
                            .is_some_and(|d| !compare((dm >> 4) & 7, d24, d[index] & DEPTH_BITS));
                    if !hidden {
                        let mut attr = cur;
                        if !p.affine {
                            // Perspective-correct attributes.
                            let den = w0 * p.inv_w[0] + w1 * p.inv_w[1] + w2 * p.inv_w[2];
                            let inv = 1.0 / den;
                            for k in 0..NATTR {
                                attr[k] =
                                    (w0 * p.aow[0][k] + w1 * p.aow[1][k] + w2 * p.aow[2][k]) * inv;
                            }
                        }
                        let j = fb.n;
                        fb.index[j] = index as u32;
                        fb.d24[j] = d24;
                        fb.depth[j] = depth;
                        fb.slots[0][j] = [
                            clamp01(attr[0]),
                            clamp01(attr[1]),
                            clamp01(attr[2]),
                            clamp01(attr[3]),
                        ];
                        fb.uv[0][j] = unit0_coords(&attr, st.tex0_projected);
                        fb.uv[1][j] = [attr[7], attr[8]];
                        fb.uv[2][j] = if st.tex2_uses_tc1 {
                            [attr[7], attr[8]]
                        } else {
                            [attr[9], attr[10]]
                        };
                        fb.quat[j] = [attr[11], attr[12], attr[13], attr[14]];
                        fb.view[j] = [attr[15], attr[16], attr[17]];
                        fb.n = j + 1;
                        if fb.n == BATCH {
                            shade(st, band, fb);
                        }
                    }
                }
                if p.affine {
                    for k in 0..NATTR {
                        cur[k] += gx[k];
                    }
                }
                for i in 0..3 {
                    e[i] += step[i];
                }
            }
        }
        // No pixel is covered twice by one triangle, so its fragments can wait for each other;
        // the next triangle may cover the same pixels and must see these written.
        shade(st, band, fb);
    }
}

fn unpack_f24x4(w: &[u32]) -> [f32; 4] {
    // Three words hold four 24-bit floats, most significant first: w, z, y, x.
    let (a, b, c) = (w[0], w[1], w[2]);
    let wv = a >> 8;
    let z = ((a & 0xFF) << 16) | (b >> 16);
    let y = ((b & 0xFFFF) << 8) | (c >> 24);
    let x = c & 0xFF_FFFF;
    [f24_to_f32(x), f24_to_f32(y), f24_to_f32(z), f24_to_f32(wv)]
}

/// Clips a polygon against one homogeneous plane: 0 = near (z <= 0), 1 = far (z >= -w).
fn clip(poly: &[Vertex], plane: usize) -> Vec<Vertex> {
    let dist = |v: &Vertex| {
        if plane == 0 {
            -v.pos[2]
        } else {
            v.pos[2] + v.pos[3]
        }
    };
    let mut out = Vec::with_capacity(poly.len() + 1);
    for i in 0..poly.len() {
        let (a, b) = (poly[i], poly[(i + 1) % poly.len()]);
        let (da, db) = (dist(&a), dist(&b));
        if da >= 0.0 {
            out.push(a);
        }
        if (da >= 0.0) != (db >= 0.0) {
            let t = da / (da - db);
            let mut v = Vertex::default();
            for k in 0..4 {
                v.pos[k] = a.pos[k] + (b.pos[k] - a.pos[k]) * t;
            }
            for k in 0..NATTR {
                v.attr[k] = a.attr[k] + (b.attr[k] - a.attr[k]) * t;
            }
            out.push(v);
        }
    }
    out
}

fn compare(func: u32, a: u32, b: u32) -> bool {
    match func {
        0 => false,
        1 => true,
        2 => a == b,
        3 => a != b,
        4 => a < b,
        5 => a <= b,
        6 => a > b,
        _ => a >= b,
    }
}

fn clamp01(v: f32) -> f32 {
    v.clamp(0.0, 1.0)
}

fn unpack_color(c: u32) -> [f32; 4] {
    [
        (c & 0xFF) as f32 / 255.0,
        ((c >> 8) & 0xFF) as f32 / 255.0,
        ((c >> 16) & 0xFF) as f32 / 255.0,
        (c >> 24) as f32 / 255.0,
    ]
}

/// How many inputs a combiner function reads (dot3 uses two).
fn inputs_of(func: u32) -> usize {
    match func {
        0 => 1,
        4 | 8 | 9 => 3,
        _ => 2,
    }
}

impl Stage {
    /// How many of the stage's inputs its colour function reads, and its alpha function: a
    /// dot product over the four components gives the alpha too.
    fn inputs_read(&self) -> (usize, usize) {
        let alpha = if self.combiner & 0xF == 7 {
            0
        } else {
            self.n_alpha
        };
        (self.n_rgb, alpha)
    }
}

/// One texture combiner stage, as read from its registers.
#[derive(Clone, Copy, Default)]
struct Stage {
    source: u32,
    operand: u32,
    combiner: u32,
    constant: [f32; 4],
    /// The stage passes the previous result through unchanged and can be skipped.
    identity: bool,
    /// How many of the three colour / alpha inputs the combiner functions read.
    n_rgb: usize,
    n_alpha: usize,
    rgb_scale: f32,
    alpha_scale: f32,
}

/// Everything the fragment pipeline needs for one draw call, read from the registers once.
struct DrawState {
    /// The active combiner stages, in order.
    program: Vec<CStage>,
    /// Fragment lighting, when enabled, and whether any stage reads its colours.
    lighting: Option<Lighting>,
    uses_light: bool,
    buffer_color: [f32; 4],
    tex2_uses_tc1: bool,
    /// Texture unit 0 is a projected texture: its coordinates are divided by their `w`.
    tex0_projected: bool,
    /// The units whose texel a combiner stage reads or, with lighting, the bump map is.
    uses_tex: [bool; 3],
    /// The units whose texel a combiner stage reads.
    combines_tex: [bool; 3],
    alpha_test: u32,
    depth_ctl: u32,
    depth_write: bool,
    stencil: Option<Stencil>,
    color_write: bool,
    /// The logic operation between the colour drawn and the one there ([`logic_op`]); "copy"
    /// when the draw blends instead.
    logic: u8,
    blend: bool,
    blend_func: u32,
    blend_color: [f32; 4],
    half_w: f32,
    half_h: f32,
    vp_x: f32,
    vp_y: f32,
    transform: bool,
    scale: f32,
    offset: f32,
    w_buffer: bool,
    cull: u32,
    scissor: (i32, i32, i32, i32),
    tw: i32,
    th: i32,
    units: [Option<(Arc<Texture>, Sampler)>; 3],
    /// Fog mode (GPUREG_TEXENV_UPDATE_BUFFER bits 0..=2): 0 disabled, 1 linear, 5 by table.
    fog_mode: u32,
    /// The fog table of mode 5: `[value, difference to the next entry]`.
    fog_lut: Option<Arc<[[f32; 2]; 128]>>,
    /// Whether the fog depth is flipped (bit 16 of the same register).
    fog_zflip: bool,
    /// Linear fog RGB colour (GPUREG_FOG_COLOR), in 0..=1.
    fog_color: [f32; 3],
    /// Linear fog slope and offset (GPUREG_FOG_LINEAR_SLOPE/OFFSET, fixed1.4.11).
    fog_slope: f32,
    fog_offset: f32,
}

/// Decodes the fog table: each entry holds an unsigned 11-bit value (bits 13..=23, in units of
/// 1/2048) and the signed 13-bit difference to the next entry (bits 0..=12, same units).
fn decode_fog_lut(raw: &[u32; 128]) -> [[f32; 2]; 128] {
    raw.map(|word| {
        let value = ((word >> 13) & 0x7FF) as f32 / 2048.0;
        let diff = (((word & 0x1FFF) as i32) << 19 >> 19) as f32 / 2048.0;
        [value, diff]
    })
}

/// Fog factor from the table: `depth` (flipped when the Z flip bit is set) spans the 128 entries,
/// interpolated with each entry's difference. How depth maps to an entry is not spelled out in
/// the documentation used; this takes it linearly over 0..=1, as linear fog takes its depth.
fn fog_table_factor(lut: &[[f32; 2]; 128], depth: f32, zflip: bool) -> f32 {
    let depth = clamp01(depth);
    let pos = (if zflip { 1.0 - depth } else { depth }) * 128.0;
    let index = (pos as usize).min(127);
    let [value, diff] = lut[index];
    (value + diff * (pos - index as f32)).clamp(0.0, 1.0)
}

/// Linear fog factor: `clamp(slope * depth + offset, 0, 1)`, with the depth map output used as
/// `1 - depth` when the Z flip bit is set (3dbrew, GPUREG_FOG_LINEAR_SLOPE).
fn fog_factor(slope: f32, offset: f32, depth: f32, zflip: bool) -> f32 {
    let depth = clamp01(depth);
    let d = if zflip { 1.0 - depth } else { depth };
    (slope * d + offset).clamp(0.0, 1.0)
}

/// Runs the fragment pipeline on the gathered batch (whose depth test already passed) and
/// empties it.
fn shade(st: &DrawState, band: &mut Band<'_>, fb: &mut FragBatch) {
    const ZERO: [f32; 4] = [0.0; 4];
    let n = fb.n;
    if n == 0 {
        return;
    }
    fb.n = 0;
    for u in 0..3 {
        let out = &mut fb.slots[u + 1][..n];
        match &st.units[u] {
            Some((t, s)) if st.uses_tex[u] => {
                for (o, uv) in out.iter_mut().zip(&fb.uv[u][..n]) {
                    *o = t.sample(s, uv[0], uv[1]);
                }
            }
            // No stage reads a unit that is not in use.
            _ if !st.uses_tex[u] => {}
            _ => out.fill(ZERO),
        }
    }
    if let Some(lighting) = st.lighting.as_ref().filter(|_| st.uses_light) {
        let bump = lighting.bump_unit();
        for j in 0..n {
            let texel = bump.map(|unit| fb.slots[unit + 1][j]);
            let (primary, secondary) = lighting.shade(fb.quat[j], fb.view[j], texel);
            fb.slots[8][j] = primary;
            fb.slots[9][j] = secondary;
        }
    }
    texenv(st, fb, n);
    let colors = &mut fb.slots[7][..n];
    // Linear fog: RGB = f*color + (1-f)*fog_color, alpha unchanged (1 = clear, 0 = full fog).
    if st.fog_mode == 1 {
        for (color, &depth) in colors.iter_mut().zip(&fb.depth[..n]) {
            let f = fog_factor(st.fog_slope, st.fog_offset, depth, st.fog_zflip);
            for i in 0..3 {
                color[i] = f * color[i] + (1.0 - f) * st.fog_color[i];
            }
        }
    }
    if let Some(lut) = &st.fog_lut {
        for (color, &depth) in colors.iter_mut().zip(&fb.depth[..n]) {
            let f = fog_table_factor(lut, depth, st.fog_zflip);
            for i in 0..3 {
                color[i] = f * color[i] + (1.0 - f) * st.fog_color[i];
            }
        }
    }
    let (at, dm) = (st.alpha_test, st.depth_ctl);
    let depth_write = dm & 1 != 0 && dm & (1 << 12) != 0 && st.depth_write;
    let mask = (dm >> 8) & 0xF;
    for j in 0..n {
        let color = colors[j];
        let index = fb.index[j] as usize;
        // Alpha test.
        let a8 = (clamp01(color[3]) * 255.0 + 0.5) as u32;
        if at & 1 != 0 && !compare((at >> 4) & 7, a8, (at >> 8) & 0xFF) {
            continue;
        }
        if let (Some(stencil), Some(d)) = (&st.stencil, band.depth.as_deref_mut()) {
            let stored = d[index];
            let value = stored >> 24;
            let stencil_pass = compare(
                stencil.func,
                stencil.reference & stencil.mask,
                value & stencil.mask,
            );
            let depth_pass = stencil_pass
                && (dm & 1 == 0 || compare((dm >> 4) & 7, fb.d24[j], stored & DEPTH_BITS));
            let op = stencil.ops[usize::from(stencil_pass) + usize::from(depth_pass)];
            let new = stencil_op(op, value, stencil.reference);
            let new = (value & !stencil.write_mask) | (new & stencil.write_mask);
            if new != value {
                d[index] = (stored & DEPTH_BITS) | (new << 24);
                band.depth_dirty = true;
            }
            if !depth_pass {
                continue;
            }
        }
        if depth_write && let Some(d) = band.depth.as_deref_mut() {
            d[index] = (d[index] & !DEPTH_BITS) | fb.d24[j];
            band.depth_dirty = true;
        }
        // Colour write with blending.
        if !st.color_write {
            continue;
        }
        let src = color.map(clamp01);
        // The pixel is read and written back whole: one store per pixel beats four byte stores.
        let old = band.pixels[index];
        let out = if st.blend {
            blend(st, src, old.map(|c| f32::from(c) / 255.0))
        } else {
            src
        };
        let mut px = old;
        for c in 0..4 {
            if mask & (1 << c) != 0 {
                px[c] = (clamp01(out[c]) * 255.0 + 0.5) as u8;
                if st.logic != LOGIC_COPY {
                    px[c] = logic_op(st.logic, px[c], old[c]);
                }
            }
        }
        band.pixels[index] = px;
        band.color_dirty = true;
        band.fragments += 1;
    }
}

/// The logic operation that writes the colour drawn as it is.
const LOGIC_COPY: u8 = 3;

/// A logic operation (GPUREG_LOGIC_OP, numbered as 3dbrew lists them) between the bits of
/// the colour drawn, `s`, and of the one there, `d`.
fn logic_op(op: u8, s: u8, d: u8) -> u8 {
    match op & 0xF {
        0 => 0,
        1 => s & d,
        2 => s & !d,
        3 => s,
        4 => 0xFF,
        5 => !s,
        6 => d,
        7 => !d,
        8 => !(s & d),
        9 => s | d,
        10 => !(s | d),
        11 => s ^ d,
        12 => !(s ^ d),
        13 => !s & d,
        14 => s | !d,
        _ => !s | d,
    }
}

/// The depth part of a depth buffer word; the stencil byte is above it.
const DEPTH_BITS: u32 = 0xFF_FFFF;

/// The stencil test of a draw (GPUREG_STENCIL_TEST and GPUREG_STENCIL_OP).
#[derive(Clone, Copy, Debug, PartialEq)]
struct Stencil {
    /// Comparison of the reference with the stored value, both under `mask`.
    func: u32,
    reference: u32,
    mask: u32,
    /// Bits of the stored value the operations may change.
    write_mask: u32,
    /// Operations when the stencil test fails, when it passes and the depth test fails, and
    /// when both pass.
    ops: [u32; 3],
}

impl Stencil {
    /// Reads the stencil test from the registers, or `None` when it is disabled or the depth
    /// buffer format has no stencil.
    fn from_regs(r: &[u32]) -> Option<Self> {
        let (test, op) = (r[0x105], r[0x106]);
        (test & 1 != 0 && r[0x116] & 3 == 3).then_some(Self {
            func: (test >> 4) & 7,
            reference: (test >> 16) & 0xFF,
            mask: test >> 24,
            // Writes also need GPUREG_DEPTHBUFFER_WRITE to allow stencil writes.
            write_mask: if r[0x115] & 1 != 0 {
                (test >> 8) & 0xFF
            } else {
                0
            },
            ops: [op & 7, (op >> 4) & 7, (op >> 8) & 7],
        })
    }
}

/// Applies a stencil operation to the stored `value`.
fn stencil_op(op: u32, value: u32, reference: u32) -> u32 {
    match op {
        1 => 0,
        2 => reference,
        3 => (value + 1).min(0xFF),
        4 => value.saturating_sub(1),
        5 => !value & 0xFF,
        6 => (value + 1) & 0xFF,
        7 => value.wrapping_sub(1) & 0xFF,
        _ => value,
    }
}

/// The coordinates texture unit 0 samples at. A projected texture (type 3 in its parameter
/// register) divides `u` and `v` by the third coordinate, as a slide projector would.
fn unit0_coords(attr: &[f32; NATTR], projected: bool) -> [f32; 2] {
    if projected && attr[6] != 0.0 {
        [attr[4] / attr[6], attr[5] / attr[6]]
    } else {
        [attr[4], attr[5]]
    }
}

fn blend(st: &DrawState, src: [f32; 4], dst: [f32; 4]) -> [f32; 4] {
    let func = st.blend_func;
    let bc = st.blend_color;
    let factor = |f: u32, rgb: bool| -> [f32; 3] {
        // Spelled out: `[v; 3]` compiles to a call to the platform's pattern fill, per fragment.
        let a = |v: f32| [v, v, v];
        match f {
            0 => a(0.0),
            1 => a(1.0),
            2 => [src[0], src[1], src[2]],
            3 => [1.0 - src[0], 1.0 - src[1], 1.0 - src[2]],
            4 => [dst[0], dst[1], dst[2]],
            5 => [1.0 - dst[0], 1.0 - dst[1], 1.0 - dst[2]],
            6 => a(src[3]),
            7 => a(1.0 - src[3]),
            8 => a(dst[3]),
            9 => a(1.0 - dst[3]),
            10 => [bc[0], bc[1], bc[2]],
            11 => [1.0 - bc[0], 1.0 - bc[1], 1.0 - bc[2]],
            12 => a(bc[3]),
            13 => a(1.0 - bc[3]),
            14 => a(if rgb { src[3].min(1.0 - dst[3]) } else { 1.0 }),
            _ => a(1.0),
        }
    };
    let eq = |e: u32, s: f32, d: f32, sf: f32, df: f32| match e {
        1 => s * sf - d * df,
        2 => d * df - s * sf,
        3 => s.min(d),
        4 => s.max(d),
        _ => s * sf + d * df,
    };
    let (re, ae) = (func & 7, (func >> 8) & 7);
    let (rs, rd) = (
        factor((func >> 16) & 0xF, true),
        factor((func >> 20) & 0xF, true),
    );
    let (as_, ad) = (
        factor((func >> 24) & 0xF, false),
        factor((func >> 28) & 0xF, false),
    );
    [
        eq(re, src[0], dst[0], rs[0], rd[0]),
        eq(re, src[1], dst[1], rs[1], rd[1]),
        eq(re, src[2], dst[2], rs[2], rd[2]),
        eq(ae, src[3], dst[3], as_[0], ad[0]),
    ]
}

/// A combiner stage compiled for fast evaluation: sources are slot numbers and operands are
/// channel selections. Colour and alpha travel together as one 4-lane vector `[r, g, b, a]`.
///
/// Slots: 0 primary colour, 1-3 textures 0-2, 4 zero, 5 previous buffer, 6 the stage constant,
/// 7 the previous stage's result.
#[derive(Clone, Copy)]
struct CStage {
    /// Where the colour lanes of each of the three inputs come from, and which channels.
    rgb_slot: [u8; 3],
    rgb_sel: [[u8; 3]; 3],
    /// Where the alpha lane of each input comes from, and which channel.
    a_slot: [u8; 3],
    a_sel: [u8; 3],
    /// Per input and lane: `value = x * sign + offset` (1 - x when the operand is inverted).
    sign: [[f32; 4]; 3],
    offset: [[f32; 4]; 3],
    /// Number of inputs the combiner functions read.
    n_in: usize,
    f_rgb: u8,
    f_alpha: u8,
    constant: [f32; 4],
    /// Per-lane output scale (`[rgb, rgb, rgb, alpha]`).
    scale: [f32; 4],
    /// Whether the result can leave 0..=1 and must be clamped.
    clamp: bool,
    /// After this stage, the colour / alpha is copied to the buffer used by later stages.
    buffer_rgb: bool,
    buffer_alpha: bool,
}

impl CStage {
    /// Whether any input the stage's functions read comes from `slot`.
    fn reads(&self, slot: u8) -> bool {
        self.rgb_slot[..self.n_in].contains(&slot) || self.a_slot[..self.n_in].contains(&slot)
    }
}

fn slot_of(id: u32, stage: usize, lit: bool) -> u8 {
    match id {
        // The fragment lighting colours; with lighting off the primary one reads as the
        // vertex colour, as before lighting was implemented.
        1 if lit => 8,
        2 if lit => 9,
        0 | 1 => 0,
        3 => 1,
        4 => 2,
        5 => 3,
        13 => 5,
        14 => 6,
        15 if stage == 0 => 1,
        15 => 7,
        _ => 4,
    }
}

/// Channel selection and inversion of an RGB operand code.
fn rgb_select(op: u32) -> ([u8; 3], bool) {
    match op {
        1 => ([0, 1, 2], true),
        2 => ([3; 3], false),
        3 => ([3; 3], true),
        4 => ([0; 3], false),
        5 => ([0; 3], true),
        8 => ([1; 3], false),
        9 => ([1; 3], true),
        12 => ([2; 3], false),
        13 => ([2; 3], true),
        _ => ([0, 1, 2], false),
    }
}

/// Channel selection and inversion of an alpha operand code.
fn alpha_select(op: u32) -> (u8, bool) {
    match op {
        1 => (3, true),
        2 => (0, false),
        3 => (0, true),
        4 => (1, false),
        5 => (1, true),
        6 => (2, false),
        7 => (2, true),
        _ => (3, false),
    }
}

fn compile_stages(stages: &[Stage; 6], update: u32, lit: bool) -> Vec<CStage> {
    let mut out = Vec::new();
    for (i, st) in stages.iter().enumerate() {
        if st.identity {
            continue;
        }
        let mut c = CStage {
            rgb_slot: [4; 3],
            rgb_sel: [[0; 3]; 3],
            a_slot: [4; 3],
            a_sel: [3; 3],
            sign: [[1.0; 4]; 3],
            offset: [[0.0; 4]; 3],
            n_in: st.n_rgb.max(st.n_alpha),
            f_rgb: (st.combiner & 0xF) as u8,
            f_alpha: ((st.combiner >> 16) & 0xF) as u8,
            constant: st.constant,
            scale: [st.rgb_scale, st.rgb_scale, st.rgb_scale, st.alpha_scale],
            clamp: true,
            buffer_rgb: false,
            buffer_alpha: false,
        };
        // An input its function does not read stays as it starts, whatever the registers
        // say: two stages that differ only there are the same stage (and the same program).
        let (rgb_read, alpha_read) = st.inputs_read();
        for k in 0..3 {
            let (mut inv, mut ainv) = (false, false);
            if k < rgb_read {
                c.rgb_slot[k] = slot_of((st.source >> (4 * k)) & 0xF, i, lit);
                (c.rgb_sel[k], inv) = rgb_select((st.operand >> (4 * k)) & 0xF);
            }
            if k < alpha_read {
                c.a_slot[k] = slot_of((st.source >> (16 + 4 * k)) & 0xF, i, lit);
                (c.a_sel[k], ainv) = alpha_select((st.operand >> (12 + 4 * k)) & 7);
            }
            for lane in 0..4 {
                let inverted = if lane < 3 { inv } else { ainv };
                c.sign[k][lane] = if inverted { -1.0 } else { 1.0 };
                c.offset[k][lane] = if inverted { 1.0 } else { 0.0 };
            }
        }
        // Replace and modulate keep results inside 0..=1 when the inputs are and nothing scales.
        c.clamp = !(matches!(c.f_rgb, 0 | 1)
            && matches!(c.f_alpha, 0 | 1)
            && st.rgb_scale == 1.0
            && st.alpha_scale == 1.0);
        let next = i + 1;
        if (1..=4).contains(&next) {
            c.buffer_rgb = update & (1 << (7 + next)) != 0;
            c.buffer_alpha = update & (1 << (11 + next)) != 0;
        }
        out.push(c);
    }
    out
}

/// The texture combiner stages, over the first `n` fragments of the batch: reads slots 0-3 and
/// leaves the result in slot 7.
fn texenv(st: &DrawState, fb: &mut FragBatch, n: usize) {
    const ZERO: [f32; 4] = [0.0; 4];
    let FragBatch {
        slots,
        inp,
        tmp,
        next,
        ..
    } = fb;
    // The "previous" slot starts out constant; filling it is skipped when the first stage
    // does not read it. The buffer starts as its register says, and takes a stage's result
    // one stage late: what a stage leaves for it is seen from the stage after the next (the
    // stage right after reads that result as "previous" anyway). `next` holds what the buffer
    // becomes once the following stage is over.
    let buffered = st
        .program
        .iter()
        .any(|cfg| cfg.buffer_rgb || cfg.buffer_alpha || cfg.reads(5));
    if buffered {
        slots[5][..n].fill(st.buffer_color);
        next[..n].fill(st.buffer_color);
    }
    if st.program.first().is_none_or(|first| first.reads(7)) {
        slots[7][..n].fill(ZERO);
    }
    for cfg in &st.program {
        let n_in = cfg.n_in;
        if cfg.reads(6) {
            slots[6][..n].fill(cfg.constant);
        }
        for i in 0..n_in {
            let c = &slots[cfg.rgb_slot[i] as usize][..n];
            let a = &slots[cfg.a_slot[i] as usize][..n];
            let (sel, asel) = (cfg.rgb_sel[i].map(usize::from), cfg.a_sel[i] as usize);
            let (sg, of) = (cfg.sign[i], cfg.offset[i]);
            let dst = &mut inp[i][..n];
            if sel == [0, 1, 2] {
                // The usual operand: the colour as it is. Fixed lanes let this run four wide.
                for ((v, c), a) in dst.iter_mut().zip(c).zip(a) {
                    *v = [
                        c[0] * sg[0] + of[0],
                        c[1] * sg[1] + of[1],
                        c[2] * sg[2] + of[2],
                        a[asel] * sg[3] + of[3],
                    ];
                }
            } else {
                for ((v, c), a) in dst.iter_mut().zip(c).zip(a) {
                    *v = [
                        c[sel[0]] * sg[0] + of[0],
                        c[sel[1]] * sg[1] + of[1],
                        c[sel[2]] * sg[2] + of[2],
                        a[asel] * sg[3] + of[3],
                    ];
                }
            }
        }
        // The inputs are copies, so the result can go straight into the "previous" slot.
        let [a, b, c] = &*inp;
        let (a, b, c) = (&a[..n], &b[..n], &c[..n]);
        let out = &mut slots[7][..n];
        if cfg.f_rgb == cfg.f_alpha && cfg.f_rgb < 6 {
            combine(cfg.f_rgb, a, b, c, out);
        } else {
            if (6..=7).contains(&cfg.f_rgb) {
                for ((o, a), b) in out.iter_mut().zip(a).zip(b) {
                    let d = clamp01(
                        4.0 * ((a[0] - 0.5) * (b[0] - 0.5)
                            + (a[1] - 0.5) * (b[1] - 0.5)
                            + (a[2] - 0.5) * (b[2] - 0.5)),
                    );
                    *o = [d, d, d, d];
                }
            } else {
                combine(cfg.f_rgb, a, b, c, out);
            }
            // Function 7 (dot3 RGBA) already put the dot product in the alpha lane.
            if cfg.f_rgb != 7 {
                let alpha = &mut tmp[..n];
                combine(cfg.f_alpha, a, b, c, alpha);
                for (o, alpha) in out.iter_mut().zip(alpha.iter()) {
                    o[3] = alpha[3];
                }
            }
        }
        if cfg.clamp {
            for o in out.iter_mut() {
                for lane in 0..4 {
                    o[lane] = clamp01(clamp01(o[lane]) * cfg.scale[lane]);
                }
            }
        }
        if buffered {
            let [_, _, _, _, _, buffer, _, previous, ..] = slots;
            buffer[..n].copy_from_slice(&next[..n]);
            if cfg.buffer_rgb || cfg.buffer_alpha {
                for (kept, o) in next[..n].iter_mut().zip(&previous[..n]) {
                    if cfg.buffer_rgb {
                        kept[..3].copy_from_slice(&o[..3]);
                    }
                    if cfg.buffer_alpha {
                        kept[3] = o[3];
                    }
                }
            }
        }
    }
}

/// One combiner function applied to every fragment of a batch, all four lanes at once.
fn combine(func: u8, a: &[[f32; 4]], b: &[[f32; 4]], c: &[[f32; 4]], out: &mut [[f32; 4]]) {
    let abc = out.iter_mut().zip(a).zip(b).zip(c);
    match func {
        1 => abc.for_each(|(((o, a), b), _)| *o = std::array::from_fn(|i| a[i] * b[i])),
        2 => abc.for_each(|(((o, a), b), _)| *o = std::array::from_fn(|i| a[i] + b[i])),
        3 => abc.for_each(|(((o, a), b), _)| *o = std::array::from_fn(|i| a[i] + b[i] - 0.5)),
        4 => abc.for_each(|(((o, a), b), c)| {
            *o = std::array::from_fn(|i| a[i] * c[i] + b[i] * (1.0 - c[i]));
        }),
        5 => abc.for_each(|(((o, a), b), _)| *o = std::array::from_fn(|i| a[i] - b[i])),
        8 => abc.for_each(|(((o, a), b), c)| *o = std::array::from_fn(|i| a[i] * b[i] + c[i])),
        // The sum saturates before it is multiplied: (0.8 + 0.8) × 0.5 is 0.5, not 0.8.
        9 => abc.for_each(|(((o, a), b), c)| {
            *o = std::array::from_fn(|i| (a[i] + b[i]).min(1.0) * c[i]);
        }),
        _ => out.copy_from_slice(a),
    }
}

#[cfg(test)]
mod bench {
    use super::*;
    use crate::texture::TextureFormat;

    /// Renders a full-screen textured quad many times and reports ns per fragment.
    /// Run with `cargo test --release -p kitsune-gpu bench_fragments -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn bench_fragments() {
        for (name, stages, blend, linear, textured) in [
            ("1 stage modulate, no blend", 1, false, true, true),
            ("1 stage modulate, nearest", 1, false, false, true),
            ("1 stage, primary only (no texture)", 1, false, true, false),
            ("1 stage modulate, alpha blend", 1, true, true, true),
            ("4 stages, alpha blend", 4, true, true, true),
        ] {
            let mut p = Pica::new();
            let (w, h) = (256usize, 512usize);
            // Registers: viewport 240x320, one texture, texenv stages.
            p.regs[0x41] = 0x45e000; // half width 120
            p.regs[0x43] = 0x464000; // half height 160
            p.regs[0x80] = 1;
            p.regs[0x113] = 0xF;
            p.regs[0x107] = 0x1F00;
            if blend {
                p.regs[0x100] = 0x0100 | 0xE40000;
                p.regs[0x101] = 0x7676_0000;
            }
            for i in 0..stages {
                let b = if i < 4 {
                    0xC0 + 8 * i
                } else {
                    0xF0 + 8 * (i - 4)
                };
                p.regs[b] = if !textured {
                    0
                } else if i == 0 {
                    0x0003_0003 | 0x30
                } else {
                    0x000F_000F | 0x00F0_00F0 | 0x30
                };
                p.regs[b + 1] = 0;
                p.regs[b + 2] = 0x0001_0001; // modulate
            }
            for i in stages..6 {
                let b = if i < 4 {
                    0xC0 + 8 * i
                } else {
                    0xF0 + 8 * (i - 4)
                };
                p.regs[b] = 0x00FF_00FF;
            }
            let mut data = vec![0u8; 256 * 256 * 4];
            for (i, b) in data.iter_mut().enumerate() {
                *b = (i * 7) as u8;
            }
            let tex = Arc::new(Texture::new(TextureFormat::Rgba8, 256, 256, data));
            let sampler = Sampler {
                wrap_s: Wrap::Repeat,
                wrap_t: Wrap::Repeat,
                linear,
                border: [0; 4],
            };
            let st = p.draw_state([Some((tex, sampler)), None, None], w, h);
            let corner = |x: f32, y: f32, u: f32, v: f32| Vertex {
                pos: [x, y, -0.5, 1.0],
                attr: {
                    let mut attr = [0.0; NATTR];
                    attr[..6].copy_from_slice(&[1.0, 1.0, 1.0, 1.0, u, v]);
                    attr
                },
            };
            let quad = [
                [
                    corner(-1.0, -1.0, 0.0, 0.0),
                    corner(1.0, -1.0, 1.0, 0.0),
                    corner(1.0, 1.0, 1.0, 1.0),
                ],
                [
                    corner(-1.0, -1.0, 0.0, 0.0),
                    corner(1.0, 1.0, 1.0, 1.0),
                    corner(-1.0, 1.0, 0.0, 1.0),
                ],
            ];
            let mut prepared = Vec::new();
            for t in &quad {
                prepared.extend(prepare(&st, t));
            }
            let mut pixels = vec![[0u8; 4]; w * h];
            let mut frags = 0u64;
            let t0 = std::time::Instant::now();
            // BENCH_ITERS lengthens the run enough for a sampling profiler.
            let iterations = std::env::var("BENCH_ITERS")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(60);
            for _ in 0..iterations {
                let mut band = Band {
                    first_row: 0,
                    width: w,
                    pixels: &mut pixels,
                    depth: None,
                    fragments: 0,
                    color_dirty: false,
                    depth_dirty: false,
                };
                render_band(&st, &prepared, &mut band);
                frags += band.fragments;
            }
            let ns = t0.elapsed().as_nanos() as f64;
            eprintln!(
                "{name}: {:.1} ns/fragment ({frags} fragments)",
                ns / frags as f64
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vertex_buffers_are_handed_over_whole_when_their_numbers_are_aligned() {
        let attribute = |buffer, offset, ty| BufferAttribute {
            buffer,
            offset,
            ty,
            count: 2,
            register: buffer,
        };
        let fetcher = |second: BufferAttribute, stride| VertexFetcher {
            fixed: vec![(5, [1.0, 2.0, 3.0, 4.0])],
            attributes: vec![attribute(0, 0, 3), second],
            buffers: vec![(vec![7; 18], 6), (vec![9; 8], stride)],
            first: 10,
        };
        // Floats every six bytes are not aligned, whatever the second buffer holds.
        assert!(RawVertices::new(&fetcher(attribute(1, 0, 2), 4), &[10, 12, 11]).is_none());
        let aligned = |second, stride| {
            let mut f = fetcher(second, stride);
            f.buffers[0] = (vec![7; 18], 8);
            f
        };
        // Nor 16-bit numbers at an odd place.
        assert!(RawVertices::new(&aligned(attribute(1, 1, 2), 4), &[10]).is_none());
        let raw = RawVertices::new(&aligned(attribute(1, 2, 2), 4), &[10, 12, 11])
            .expect("aligned numbers");
        // The second buffer starts on the next multiple of four after the first.
        assert_eq!(raw.bytes.len(), 28);
        assert_eq!(raw.bytes[17..21], [7, 0, 0, 9]);
        let second = &raw.attributes[1];
        assert_eq!((second.buffer, second.offset), (4, 22));
        assert_eq!(raw.indices, [0, 2, 1]);
        assert_eq!(raw.fixed, [(5, [1.0, 2.0, 3.0, 4.0])]);
    }

    #[test]
    fn a_program_keeps_its_stamp_until_it_changes() {
        let mut unit = ShaderUnit::default();
        let other = ShaderUnit::default();
        assert_ne!(unit.stamp, other.stamp);
        // Code written for the first time changes the program; the same words again do not.
        unit.write(0x1B, 0, 0);
        unit.write(0x1C, 0x8800_0000, 0x8800_0000);
        let stamp = unit.stamp;
        let shared = unit.share();
        unit.write(0x1B, 0, 0);
        unit.write(0x1C, 0x8800_0000, 0x8800_0000);
        unit.write(0x0A, 0, 0);
        assert_eq!(unit.stamp, stamp);
        assert!(Arc::ptr_eq(&shared, &unit.share()));
        // A float constant leaves the program alone but not what the shading threads get.
        unit.write(0x10, 0x8000_0003, 0x8000_0003);
        for word in [1.0f32, 2.0, 3.0, 4.0] {
            unit.write(0x11, word.to_bits(), word.to_bits());
        }
        assert_eq!(unit.stamp, stamp);
        let shared = unit.share();
        assert_eq!(shared.float_uniforms[3], [4.0, 3.0, 2.0, 1.0]);
        // The entry point, a boolean or an integer constant make another program.
        unit.write(0x0A, 4, 4);
        assert_ne!(unit.stamp, stamp);
        assert_eq!(unit.share().entry, 4);
        let stamp = unit.stamp;
        unit.write(0x00, 1, 1);
        assert_ne!(unit.stamp, stamp);
    }

    #[test]
    fn the_fog_table_is_decoded_and_interpolated() {
        let mut raw = [0u32; 128];
        // Entry 0: value 1 falling by 1/2 to the next; entry 64: value 1/2, flat.
        raw[0] = (0x7FF << 13) | (0x1FFF & (-1024i32 as u32));
        raw[64] = 0x400 << 13;
        let lut = decode_fog_lut(&raw);
        assert!((lut[0][0] - 2047.0 / 2048.0).abs() < 1e-6);
        assert_eq!(lut[0][1], -0.5);
        assert_eq!(fog_table_factor(&lut, 0.5, false), 0.5);
        assert_eq!(fog_table_factor(&lut, 0.5, true), 0.5);
        // Half way through entry 0.
        let f = fog_table_factor(&lut, 0.5 / 128.0, false);
        assert!((f - (2047.0 / 2048.0 - 0.25)).abs() < 1e-6, "{f}");
        // Depth 1 flipped reads entry 0.
        assert!((fog_table_factor(&lut, 1.0, true) - 2047.0 / 2048.0).abs() < 1e-6);
    }

    #[test]
    fn a_projected_texture_divides_its_coordinates_by_w() {
        let mut attr = [0.0; NATTR];
        (attr[4], attr[5], attr[6]) = (120.0, 60.0, 240.0);
        assert_eq!(unit0_coords(&attr, false), [120.0, 60.0]);
        assert_eq!(unit0_coords(&attr, true), [0.5, 0.25]);
        // No third coordinate: left as they are rather than divided by zero.
        attr[6] = 0.0;
        assert_eq!(unit0_coords(&attr, true), [120.0, 60.0]);
    }

    #[test]
    fn add_then_multiply_saturates_the_sum_first() {
        let (a, b, c) = ([[0.8; 4]], [[0.8; 4]], [[0.5; 4]]);
        let mut out = [[0.0; 4]];
        combine(9, &a, &b, &c, &mut out);
        assert_eq!(out, [[0.5; 4]]);
        // A sum below one is not affected.
        combine(9, &[[0.25; 4]], &[[0.25; 4]], &c, &mut out);
        assert_eq!(out, [[0.25; 4]]);
    }

    #[test]
    fn stencil_operations_and_register_fields() {
        assert_eq!(stencil_op(0, 7, 3), 7);
        assert_eq!(stencil_op(1, 7, 3), 0);
        assert_eq!(stencil_op(2, 7, 3), 3);
        assert_eq!(stencil_op(3, 0xFF, 3), 0xFF);
        assert_eq!(stencil_op(4, 0, 3), 0);
        assert_eq!(stencil_op(5, 0x0F, 3), 0xF0);
        assert_eq!(stencil_op(6, 0xFF, 3), 0);
        assert_eq!(stencil_op(7, 0, 3), 0xFF);
        let mut r = vec![0u32; 0x300];
        r[0x105] = 1 | (2 << 4) | (0xF0 << 8) | (0x12 << 16) | (0x3C << 24);
        r[0x106] = 1 | (2 << 4) | (5 << 8);
        r[0x115] = 1;
        // Without a stencil byte in the depth buffer there is no stencil test.
        r[0x116] = 2;
        assert_eq!(Stencil::from_regs(&r), None);
        r[0x116] = 3;
        let s = Stencil::from_regs(&r).unwrap();
        assert_eq!(
            (s.func, s.reference, s.mask, s.write_mask),
            (2, 0x12, 0x3C, 0xF0)
        );
        assert_eq!(s.ops, [1, 2, 5]);
        // Stencil writes not allowed: the test still runs, nothing is stored.
        r[0x115] = 2;
        assert_eq!(Stencil::from_regs(&r).unwrap().write_mask, 0);
        r[0x105] &= !1;
        assert_eq!(Stencil::from_regs(&r), None);
    }

    #[test]
    fn linear_fog_factor_is_clamped_and_respects_z_flip() {
        // f = clamp(slope * depth + offset, 0, 1).
        assert_eq!(fog_factor(1.0, 0.0, 0.5, false), 0.5);
        assert_eq!(fog_factor(2.0, 0.0, 0.75, false), 1.0);
        assert_eq!(fog_factor(2.0, -1.0, 0.0, false), 0.0);
        // A Z flip uses 1 - depth.
        assert!((fog_factor(1.0, 0.0, 0.25, true) - 0.75).abs() < 1e-6);
        // fixed1.4.11 decoding: 0x0800 is 1.0, 0xFC00 is -0.5, 0xF000 is -2.0.
        assert_eq!((0x0800u16 as i16) as f32 / 2048.0, 1.0);
        assert_eq!((0xFC00u16 as i16) as f32 / 2048.0, -0.5);
        assert_eq!((0xF000u16 as i16) as f32 / 2048.0, -2.0);
    }

    /// Encodes single-parameter register writes as a command buffer.
    fn commands(writes: &[(u32, u32)]) -> Vec<u8> {
        writes
            .iter()
            .flat_map(|&(reg, value)| [value, reg | 0xF << 16])
            .flat_map(u32::to_le_bytes)
            .collect()
    }

    #[test]
    fn command_buffer_jumps_chain_without_returning() {
        // Twelve buffers in linear memory, each marking a register and jumping on to the next
        // (alternating the two jump channels, as titles do); the commands after a jump must not
        // run.
        const BASE: u32 = 0x1400_0000;
        const PHYS: u32 = 0x2000_0000;
        const STEP: u32 = 0x100;
        let mut mem = AddressSpace::new();
        mem.map_zeroed(BASE, 0x1000, kitsune_memory::Perm::RW)
            .unwrap();
        let count = 12u32;
        for k in 0..count {
            let mut writes = vec![(0x50 + k, k + 1)];
            if k + 1 < count {
                let ch = k & 1;
                writes.extend([
                    (0x238 + ch, 5), // five commands = 40 bytes
                    (0x23A + ch, (PHYS + (k + 1) * STEP) >> 3),
                    (0x23C + ch, 1),
                    (0x100, 0xBAD),
                ]);
            }
            mem.write_bytes(BASE + k * STEP, &commands(&writes))
                .unwrap();
        }
        let mut pica = Pica::new();
        pica.run_list(&mut mem, BASE, 40).unwrap();
        for k in 0..count {
            assert_eq!(
                pica.regs[(0x50 + k) as usize],
                k + 1,
                "buffer {k} did not run"
            );
        }
        assert_eq!(pica.regs[0x100], 0, "commands after a jump ran");
    }

    #[test]
    fn a_command_buffer_jumping_to_itself_ends() {
        const BASE: u32 = 0x1400_0000;
        let mut mem = AddressSpace::new();
        mem.map_zeroed(BASE, 0x1000, kitsune_memory::Perm::RW)
            .unwrap();
        let list = commands(&[(0x238, 3), (0x23A, 0x2000_0000 >> 3), (0x23C, 1)]);
        mem.write_bytes(BASE, &list).unwrap();
        let mut pica = Pica::new();
        pica.run_list(&mut mem, BASE, list.len() as u32).unwrap();
        assert!(pica.stats.skipped > 0);
    }

    #[test]
    fn immediate_mode_assembles_vertices_and_draws_them_when_the_run_ends() {
        let mut mem = AddressSpace::new();
        let mut pica = Pica::new();
        let mut write = |pica: &mut Pica, reg: u32, value: u32| {
            pica.write_register(&mut mem, reg, value, 0xF).unwrap();
        };
        // Two attributes per vertex, going to input registers 2 and 0.
        write(&mut pica, 0x242, 1);
        write(&mut pica, 0x2BB, 0x02);
        write(&mut pica, 0x232, 0xF);
        // (x, y, z, w) = (1, 0, 0, 1), then (0, 1, 0, 0): 24-bit floats, w first.
        for words in [[0x3F00_0000, 0, 0x003F_0000], [0, 0x0000_3F00, 0]] {
            assert!(pica.immediate.is_empty());
            for (k, w) in words.into_iter().enumerate() {
                write(&mut pica, 0x233 + k as u32, w);
            }
        }
        assert_eq!(pica.immediate.len(), 1);
        assert_eq!(pica.immediate[0][2], [1.0, 0.0, 0.0, 1.0]);
        assert_eq!(pica.immediate[0][0], [0.0, 1.0, 0.0, 0.0]);
        assert_eq!(
            pica.fixed,
            [[0.0, 0.0, 0.0, 1.0]; 12],
            "not a fixed attribute"
        );
        // Any other register ends the run: the vertices are drawn (here there is no colour
        // buffer to draw into, which the draw reports).
        let draws = pica.stats.draws;
        write(&mut pica, 0x245, 1);
        assert!(pica.immediate.is_empty());
        assert_eq!(pica.stats.draws, draws + 1);
    }

    #[test]
    fn pica_break_spec_parses() {
        assert_eq!(parse_pica_break("reg:0x11d"), Some(DebugBreak::Reg(0x11d)));
        assert_eq!(
            parse_pica_break("draw:18256a00"),
            Some(DebugBreak::Draw(0x1825_6a00))
        );
        assert_eq!(parse_pica_break("nonsense"), None);
        assert_eq!(parse_pica_break("reg:zz"), None);
    }
}

/// The bytes of the colour target `t` in memory (8x8 tiles in Morton order) for `pixels`, its
/// rows from the first.
fn tile_color(t: &Target, pixels: &[[u8; 4]]) -> Vec<u8> {
    let bpp = t.format.bytes();
    let mut out = vec![0u8; t.width * t.height * bpp];
    let tiles_per_row = t.width / 8;
    for ty in 0..t.height / 8 {
        for tx in 0..tiles_per_row {
            let base_off = (ty * tiles_per_row + tx) * 64 * bpp;
            let tile = &mut out[base_off..base_off + 64 * bpp];
            let corner = ty * 8 * t.width + tx * 8;
            if t.format == PixelFormat::Rgba8 {
                for (d, &(mx, my)) in tile.as_chunks_mut::<4>().0.iter_mut().zip(&MORTON_XY) {
                    let px = pixels[corner + my * t.width + mx];
                    *d = [px[3], px[2], px[1], px[0]];
                }
            } else {
                for (d, &(mx, my)) in tile.chunks_exact_mut(bpp).zip(&MORTON_XY) {
                    t.format.write(pixels[corner + my * t.width + mx], d);
                }
            }
        }
    }
    out
}

/// The same for the depth target `d` and its values.
fn tile_depth(d: &DepthTarget, depth: &[u32]) -> Vec<u8> {
    let bytes = d.bytes();
    let mut out = vec![0u8; d.width * d.height * bytes];
    let tiles_per_row = d.width / 8;
    for (t, tile) in out
        .chunks_exact_mut(64 * bytes)
        .take(tiles_per_row * (d.height / 8))
        .enumerate()
    {
        let corner = (t / tiles_per_row) * 8 * d.width + (t % tiles_per_row) * 8;
        for (o, &(mx, my)) in tile.chunks_exact_mut(bytes).zip(&MORTON_XY) {
            let z = depth[corner + my * d.width + mx];
            match bytes {
                2 => o.copy_from_slice(&((z >> 8) as u16).to_le_bytes()),
                3 => o.copy_from_slice(&z.to_le_bytes()[..3]),
                _ => o.copy_from_slice(&z.to_le_bytes()),
            }
        }
    }
    out
}
