//! Threads that compile and link programs while the renderer goes on drawing.
//!
//! The graphics driver of a phone takes a tenth of a second to link a program, and a new scene
//! brings twenty: linked where they are first needed, the game stops for seconds. Here they
//! are linked on contexts that share the renderer's objects, each on a thread of its own, and
//! the renderer leaves out the draws of a program until it is there.

use glow::HasContext;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, mpsc};

/// Which program of the renderer a job is for. A draw is made with two of them, joined when
/// it is drawn: one of the stages before the fragments and one of the fragment stage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Key {
    /// The fixed vertex shader of draws whose vertices the processor shaded.
    Plain,
    /// A vertex program, and whether the shader that brings quaternions to one side follows
    /// it.
    Vertex(u64, bool),
    /// The shader that brings quaternions to one side.
    Between,
    /// A fragment program. Where there are no pipelines, with the fixed vertex shader.
    Fragment(u64),
    /// None of the renderer's yet: one whose source is kept, linked to have its file.
    Kept(usize),
}

/// A program to make.
pub(crate) struct Job {
    pub key: Key,
    /// Its shaders in order: the kind of each and its whole source.
    pub stages: Vec<(u32, String)>,
    /// Where to keep the linked program, if programs are kept.
    pub file: Option<PathBuf>,
    /// Whether its source is kept too (not that of a program foretold, which the port has).
    pub keep_source: bool,
    /// What links it for use in a pipeline; without, it is linked as a program of its own.
    pub separable: Option<crate::pipeline::Functions>,
}

/// Makes a context current on the thread that calls it and gives the functions of it.
/// It also gives the context itself, to be kept for as long as the functions are used.
pub(crate) type Enter = Box<dyn FnOnce() -> (glow::Context, Box<dyn std::any::Any>) + Send>;

/// The threads and what goes to and comes from them.
pub(crate) struct Compiler {
    jobs: mpsc::Sender<Job>,
    done: mpsc::Receiver<(Key, Option<glow::Program>)>,
}

/// Most shaders a thread keeps compiled for the programs to come.
const SHADERS_KEPT: usize = 256;

impl Compiler {
    /// Starts a thread on each of `contexts`, which share the renderer's objects.
    pub(crate) fn spawn(contexts: Vec<Enter>) -> Option<Self> {
        if contexts.is_empty() {
            return None;
        }
        let (jobs, waiting) = mpsc::channel::<Job>();
        let (finished, done) = mpsc::channel();
        let waiting = Arc::new(Mutex::new(waiting));
        for (i, enter) in contexts.into_iter().enumerate() {
            let (waiting, finished) = (waiting.clone(), finished.clone());
            std::thread::Builder::new()
                .name(format!("gl-compiler-{i}"))
                .spawn(move || {
                    let (gl, _context) = enter();
                    let mut shaders = HashMap::new();
                    loop {
                        // The lock is held only to take a job: the other threads take theirs
                        // while this one works.
                        let job = match waiting.lock() {
                            Ok(waiting) => waiting.recv(),
                            Err(_) => return,
                        };
                        let Ok(job) = job else { return };
                        let program = make(&gl, &mut shaders, &job);
                        // SAFETY: the context is current on this thread. This makes the
                        // driver complete the program before another context of the share
                        // group is told of it.
                        unsafe { gl.finish() };
                        if finished.send((job.key, program)).is_err() {
                            return;
                        }
                    }
                })
                .ok()?;
        }
        Some(Self { jobs, done })
    }

    /// Asks for a program; it arrives through [`Compiler::finished`]. The job comes back if
    /// no thread is left to take it.
    pub(crate) fn make(&self, job: Job) -> Result<(), Job> {
        self.jobs.send(job).map_err(|refused| refused.0)
    }

    /// The next program asked for to be ready (or to fail), waiting up to `patience` for it.
    pub(crate) fn wait(
        &self,
        patience: std::time::Duration,
    ) -> Option<(Key, Option<glow::Program>)> {
        self.done.recv_timeout(patience).ok()
    }

    /// A program asked for that is ready (or failed), if one is.
    pub(crate) fn finished(&self) -> Option<(Key, Option<glow::Program>)> {
        self.done.try_recv().ok()
    }
}

/// Compiles and links `job`'s program on the context current on the calling thread, and keeps it in its
/// file. `shaders` holds the shaders compiled before, by their kind and source.
pub(crate) fn make(
    gl: &glow::Context,
    shaders: &mut HashMap<(u32, String), glow::Shader>,
    job: &Job,
) -> Option<glow::Program> {
    if shaders.len() >= SHADERS_KEPT {
        for (_, shader) in shaders.drain() {
            // SAFETY: the context is current on this thread and the shader is one it made;
            // programs linked from it keep what they need.
            unsafe { gl.delete_shader(shader) };
        }
    }
    let mut compiled = Vec::with_capacity(job.stages.len());
    for (kind, source) in &job.stages {
        let shader = match shaders.get(&(*kind, source.clone())) {
            Some(shader) => *shader,
            None => {
                // SAFETY: the context is current on this thread; the shader is created here
                // and deleted again if it does not compile.
                let shader = unsafe {
                    let shader = gl.create_shader(*kind).ok()?;
                    gl.shader_source(shader, source);
                    gl.compile_shader(shader);
                    if !gl.get_shader_compile_status(shader) {
                        eprintln!(
                            "kitsune-gl: shader does not compile: {}\n{source}",
                            gl.get_shader_info_log(shader)
                        );
                        gl.delete_shader(shader);
                        return None;
                    }
                    shader
                };
                shaders.insert((*kind, source.clone()), shader);
                shader
            }
        };
        compiled.push(shader);
    }
    // SAFETY: the context is current on this thread; the shaders are live objects of it, and
    // the program is deleted again if it does not link. The functions of pipelines are only
    // there on a context that has them.
    unsafe {
        let program = gl.create_program().ok()?;
        if let Some(pipelines) = &job.separable {
            pipelines.separable(program);
        }
        for &shader in &compiled {
            gl.attach_shader(program, shader);
        }
        gl.link_program(program);
        for &shader in &compiled {
            gl.detach_shader(program, shader);
        }
        if !gl.get_program_link_status(program) {
            eprintln!(
                "kitsune-gl: program does not link: {}",
                gl.get_program_info_log(program)
            );
            gl.delete_program(program);
            return None;
        }
        if let Some(file) = &job.file {
            let stages = job.keep_source.then_some(job.stages.as_slice());
            crate::keep_program(gl, file, program, stages);
        }
        Some(program)
    }
}
