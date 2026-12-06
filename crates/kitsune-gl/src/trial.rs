//! A measurement, not part of the renderer: what it costs to link vertex and fragment
//! programs apart (separable programs) and to draw with a pair of them for the first time,
//! next to linking each pair as one program. See `examples/separable.rs`.

use crate::{Profile, Renderer, read_stages};
use glow::HasContext;
use std::collections::BTreeMap;
use std::ffi::{CStr, c_void};
use std::time::{Duration, Instant};

const PROGRAM_SEPARABLE: u32 = 0x8258;
const VERTEX_SHADER_BIT: u32 = 1;
const FRAGMENT_SHADER_BIT: u32 = 2;

/// The functions of program pipelines, which `glow` does not have.
struct Pipelines {
    generate: unsafe extern "C" fn(i32, *mut u32),
    bind: unsafe extern "C" fn(u32),
    stages: unsafe extern "C" fn(u32, u32, u32),
    parameter: unsafe extern "C" fn(u32, u32, i32),
}

impl Pipelines {
    fn load() -> Option<Self> {
        #[cfg(target_os = "macos")]
        let find = crate::cgl::Context::function;
        #[cfg(target_os = "android")]
        let find = crate::egl::Context::function;
        let get = |name: &CStr| -> Option<*const c_void> {
            let f = find(name);
            (!f.is_null()).then_some(f)
        };
        // SAFETY: each address is that of the OpenGL function of that name in the library the
        // current context comes from (or the name was not found and `None` is returned), and
        // the types are those of its declaration in the OpenGL headers.
        unsafe {
            Some(Self {
                generate: std::mem::transmute::<*const c_void, unsafe extern "C" fn(i32, *mut u32)>(
                    get(c"glGenProgramPipelines")?,
                ),
                bind: std::mem::transmute::<*const c_void, unsafe extern "C" fn(u32)>(get(
                    c"glBindProgramPipeline",
                )?),
                stages: std::mem::transmute::<*const c_void, unsafe extern "C" fn(u32, u32, u32)>(
                    get(c"glUseProgramStages")?,
                ),
                parameter: std::mem::transmute::<*const c_void, unsafe extern "C" fn(u32, u32, i32)>(
                    get(c"glProgramParameteri")?,
                ),
            })
        }
    }
}

/// A shader's text without the first lines a renderer put before it.
fn body(text: &str) -> &str {
    let mut rest = text;
    while let Some(line) = rest.split_inclusive('\n').next() {
        if line.starts_with("#version")
            || line.starts_with("precision ")
            || line.starts_with("#define KITSUNE_FRAGMENT_DEPTH")
        {
            rest = &rest[line.len()..];
        } else {
            break;
        }
    }
    rest
}

fn summary(what: &str, times: &[Duration]) -> String {
    let ms = |d: &Duration| d.as_secs_f64() * 1e3;
    let total: f64 = times.iter().map(ms).sum();
    let worst = times.iter().map(ms).fold(0.0, f64::max);
    format!(
        "{what}: {} in {total:.0} ms, {:.1} ms each, worst {worst:.1} ms\n",
        times.len(),
        total / times.len().max(1) as f64
    )
}

impl Renderer {
    /// Links the programs whose sources are in `dir` (as [`Renderer::record_programs`] writes
    /// them; only those of a vertex and a fragment shader) whole, then their vertex and
    /// fragment shaders apart, draws once with each pair and with pairs that were not in
    /// `dir`, and says how long each took.
    pub fn trial_separable(&mut self, dir: &std::path::Path) -> String {
        (self.make_current)();
        let header = match self.profile {
            Profile::Es3 => self.profile.header(true),
            _ => self.profile.header(false),
        };
        let mut pairs: Vec<(String, String)> = Vec::new();
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let Some(stages) = std::fs::read(entry.path())
                .ok()
                .and_then(|b| read_stages(&b))
            else {
                continue;
            };
            if let [(glow::VERTEX_SHADER, v), (glow::FRAGMENT_SHADER, f)] = &stages[..] {
                pairs.push((
                    format!("{header}{}", body(v)),
                    format!("{header}{}", body(f)),
                ));
            }
        }
        pairs.sort();
        let Some(pipelines) = Pipelines::load() else {
            return "no program pipelines here\n".to_string();
        };
        let gl = &self.gl;
        let mut report = format!("{} programs of two shaders\n", pairs.len());
        let mut failed = 0;
        // What a program of the shaders `sources` takes to link, and the program.
        let link =
            |sources: &[(u32, &str)], separable: bool| -> (Duration, Option<glow::Program>) {
                let started = Instant::now();
                // SAFETY: the context is current; the shaders and the program are made here and
                // the shaders deleted once attached.
                unsafe {
                    let program = gl.create_program().expect("a program");
                    if separable {
                        (pipelines.parameter)(program.0.get(), PROGRAM_SEPARABLE, 1);
                    }
                    for (kind, text) in sources {
                        let shader = gl.create_shader(*kind).expect("a shader");
                        gl.shader_source(shader, text);
                        gl.compile_shader(shader);
                        gl.attach_shader(program, shader);
                        gl.delete_shader(shader);
                    }
                    gl.link_program(program);
                    let linked = gl.get_program_link_status(program);
                    gl.finish();
                    let took = started.elapsed();
                    if !linked {
                        eprintln!("does not link: {}", gl.get_program_info_log(program));
                        gl.delete_program(program);
                        return (took, None);
                    }
                    (took, Some(program))
                }
            };
        // SAFETY: the context is current; a texture and a framebuffer of this context are
        // made and bound for the draws below, and a vertex array with nothing enabled.
        unsafe {
            let texture = gl.create_texture().expect("a texture");
            gl.bind_texture(glow::TEXTURE_2D, Some(texture));
            gl.tex_storage_2d(glow::TEXTURE_2D, 1, glow::RGBA8, 64, 64);
            let target = gl.create_framebuffer().expect("a framebuffer");
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(target));
            gl.framebuffer_texture_2d(
                glow::FRAMEBUFFER,
                glow::COLOR_ATTACHMENT0,
                glow::TEXTURE_2D,
                Some(texture),
                0,
            );
            gl.viewport(0, 0, 64, 64);
            let array = gl.create_vertex_array().expect("a vertex array");
            gl.bind_vertex_array(Some(array));
        }
        let draw = || -> Duration {
            let started = Instant::now();
            // SAFETY: the context is current, with a complete framebuffer and a vertex array
            // bound; the draw reads no buffer (no attribute array is enabled).
            unsafe {
                gl.draw_arrays(glow::TRIANGLES, 0, 3);
                gl.finish();
            }
            started.elapsed()
        };
        // Whole programs, as the renderer links them today.
        let (mut whole, mut whole_draws) = (Vec::new(), Vec::new());
        for (v, f) in &pairs {
            let (took, program) = link(
                &[(glow::VERTEX_SHADER, v), (glow::FRAGMENT_SHADER, f)],
                false,
            );
            whole.push(took);
            match program {
                Some(program) => {
                    // SAFETY: the context is current and the program linked.
                    unsafe { gl.use_program(Some(program)) };
                    whole_draws.push(draw());
                    // SAFETY: as above; the program is not used again.
                    unsafe {
                        gl.use_program(None);
                        gl.delete_program(program);
                    }
                }
                None => failed += 1,
            }
        }
        report += &summary("whole programs linked", &whole);
        report += &summary("first draw with each", &whole_draws);
        // The same shaders, each linked alone.
        let mut alone: BTreeMap<(u32, &str), Option<glow::Program>> = BTreeMap::new();
        let (mut vertex, mut fragment) = (Vec::new(), Vec::new());
        for (v, f) in &pairs {
            for (kind, text, times) in [
                (glow::VERTEX_SHADER, v, &mut vertex),
                (glow::FRAGMENT_SHADER, f, &mut fragment),
            ] {
                alone.entry((kind, text.as_str())).or_insert_with(|| {
                    // A desktop context wants the built-in outputs declared again in a
                    // vertex shader that is linked alone.
                    let declared;
                    let text = if kind == glow::VERTEX_SHADER && self.profile != Profile::Es3 {
                        declared = text.replacen(
                            '\n',
                            "\nout gl_PerVertex { vec4 gl_Position; float gl_ClipDistance[2]; };\n",
                            1,
                        );
                        &declared
                    } else {
                        text
                    };
                    let (took, program) = link(&[(kind, text)], true);
                    times.push(took);
                    failed += usize::from(program.is_none());
                    program
                });
            }
        }
        report += &summary("vertex programs linked alone", &vertex);
        report += &summary("fragment programs linked alone", &fragment);
        let mut pipeline = 0u32;
        // SAFETY: the context is current; the pipeline object is made and bound here, and no
        // program is in use, so the pipeline's stages are what draws.
        unsafe {
            gl.use_program(None);
            (pipelines.generate)(1, &mut pipeline);
            (pipelines.bind)(pipeline);
        }
        let pair = |v: &str, f: &str| -> Option<Duration> {
            let v = (*alone.get(&(glow::VERTEX_SHADER, v))?)?;
            let f = (*alone.get(&(glow::FRAGMENT_SHADER, f))?)?;
            // SAFETY: the context is current and both programs linked as separable ones.
            unsafe {
                (pipelines.stages)(pipeline, VERTEX_SHADER_BIT, v.0.get());
                (pipelines.stages)(pipeline, FRAGMENT_SHADER_BIT, f.0.get());
            }
            Some(draw())
        };
        let known: Vec<Duration> = pairs.iter().filter_map(|(v, f)| pair(v, f)).collect();
        report += &summary("first draw with each pair, joined", &known);
        // Pairs nobody linked: each vertex program with the fragment program of the next few.
        let mut new = Vec::new();
        for (i, (v, _)) in pairs.iter().enumerate() {
            for step in [7, 13, 29] {
                let (other, f) = &pairs[(i + step) % pairs.len()];
                if (other.contains("uniform vec4 c[96]")) == (v.contains("uniform vec4 c[96]")) {
                    new.extend(pair(v, f));
                }
            }
        }
        report += &summary("first draw with a pair never seen", &new);
        let again: Vec<Duration> = pairs.iter().filter_map(|(v, f)| pair(v, f)).collect();
        report += &summary("a draw with each pair again", &again);
        // SAFETY: the context is current; this only reads the error flag.
        let error = unsafe { gl.get_error() };
        report += &format!("{failed} did not link; OpenGL error flag {error:#x}\n");
        report
    }
}
