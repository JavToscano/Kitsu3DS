//! An OpenGL renderer for the PICA200 pipeline: a [`Backend`] that draws on the host's graphics
//! hardware, optionally at a multiple of the console's resolution.
//!
//! [`kitsune_gpu::pica::Pica`] does everything that is about the console and hands over plain
//! data (see [`kitsune_gpu::pica::hw`]); this crate only talks to OpenGL: surfaces for the render
//! targets, textures, the fragment programs it is given as GLSL, and the per-fragment tests.
//!
//! Written from the OpenGL 4.1 core specification and reference pages. The calls used are also
//! in OpenGL ES 3.0 except where [`Renderer::headless`] says otherwise.
//!
//! This is the one crate of the workspace where `unsafe` is allowed
//! (`docs/adr/ADR-014-opengl-renderer.md`): every OpenGL call is a foreign function.

#[cfg(target_os = "macos")]
mod cgl;

use glow::HasContext;
use kitsune_gpu::lighting::Luts;
use kitsune_gpu::pica::hw::{Backend, Draw, TextureSource, VERTEX_FLOATS, VERTEX_SHADER};
use kitsune_gpu::texture::{Sampler, Texture, Wrap};
use std::collections::HashMap;
use std::sync::{Arc, Weak};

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
}

/// A linked fragment program and where its uniforms are.
#[derive(Clone)]
struct Linked {
    program: glow::Program,
    values: Option<glow::UniformLocation>,
    fog: Option<glow::UniformLocation>,
}

/// The OpenGL renderer.
pub struct Renderer {
    gl: glow::Context,
    /// Makes the context current on the calling thread.
    make_current: Box<dyn Fn() + Send>,
    /// First line of every shader.
    header: &'static str,
    scale: usize,
    vertex_shader: Option<glow::Shader>,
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
    /// Compiled programs by [`kitsune_gpu::pica::hw::Program::id`]; `None` for one that failed.
    programs: HashMap<u64, Option<Linked>>,
    /// Uploaded textures by the address of the decoded texture they were made from.
    textures: HashMap<usize, (Weak<Texture>, glow::Texture)>,
    samplers: HashMap<(u8, u8, bool, [u8; 4]), glow::Sampler>,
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
            .field("programs", &self.programs.len())
            .finish()
    }
}

impl Renderer {
    /// Creates a renderer with a context of its own and no window, drawing `scale` surface
    /// pixels per console pixel along each axis.
    ///
    /// Implemented on macOS (OpenGL 4.1 core through CGL). Elsewhere this returns an error:
    /// an EGL context for OpenGL ES 3.0 (Android) is pending, and so are the three things the
    /// renderer takes from desktop OpenGL that ES 3.0 lacks: depth clamping (`GL_DEPTH_CLAMP`),
    /// border colours for textures, and reading depth and stencil back with `glReadPixels`.
    pub fn headless(scale: usize) -> Result<Self, String> {
        #[cfg(target_os = "macos")]
        {
            let context = cgl::Context::new()?;
            context.make_current();
            // SAFETY: the context was made current on this thread just above, and the loader
            // returns addresses of the OpenGL framework's functions (or null).
            let gl = unsafe { glow::Context::from_loader_function_cstr(cgl::Context::function) };
            let renderer = Self::new(
                gl,
                Box::new(move || context.make_current()),
                "#version 410 core\n",
                scale,
            );
            // Whichever thread draws first takes the context.
            cgl::Context::release();
            Ok(renderer)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = scale;
            Err("a headless OpenGL context is only implemented on macOS so far".to_string())
        }
    }

    /// Creates a renderer on an existing context. `make_current` must make that context current
    /// on the calling thread and is called before every use; it has to be current already.
    /// `header` is the `#version` line (and precision statements) for the context's GLSL.
    pub fn new(
        gl: glow::Context,
        make_current: Box<dyn Fn() + Send>,
        header: &'static str,
        scale: usize,
    ) -> Self {
        let mut r = Self {
            gl,
            make_current,
            header,
            scale: scale.clamp(1, 8),
            vertex_shader: None,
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
            programs: HashMap::new(),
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
            // applied to the triangles.
            gl.enable(glow::DEPTH_CLAMP);
            gl.disable(glow::CULL_FACE);
            gl.disable(glow::DITHER);
            self.draw_fbo = gl.create_framebuffer().ok();
            self.color_fbo = gl.create_framebuffer().ok();
            self.depth_fbo = gl.create_framebuffer().ok();
            gl.bind_framebuffer(glow::FRAMEBUFFER, self.depth_fbo);
            gl.draw_buffer(glow::NONE);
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
        self.vertex_shader = self.compile(glow::VERTEX_SHADER, VERTEX_SHADER);
    }

    /// Compiles a shader, reporting a failure on standard error.
    fn compile(&self, kind: u32, source: &str) -> Option<glow::Shader> {
        let gl = &self.gl;
        // SAFETY: the context is current; the shader object is created here and deleted on
        // failure, so no dangling name escapes.
        unsafe {
            let shader = gl.create_shader(kind).ok()?;
            gl.shader_source(shader, &format!("{}{source}", self.header));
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

    /// Compiles and links the fragment program `source`.
    fn link(&self, source: &str) -> Option<Linked> {
        let vertex = self.vertex_shader?;
        let fragment = self.compile(glow::FRAGMENT_SHADER, source)?;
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
            gl.use_program(Some(program));
            for (unit, name) in ["tex0", "tex1", "tex2", "lut"].into_iter().enumerate() {
                let location = gl.get_uniform_location(program, name);
                gl.uniform_1_i32(location.as_ref(), unit as i32);
            }
            Some(Linked {
                program,
                values: gl.get_uniform_location(program, "u"),
                fog: gl.get_uniform_location(program, "fog_lut"),
            })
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
            let gl = &self.gl;
            // SAFETY: the context is current; the textures were created just above and each
            // framebuffer gets an attachment of the kind it is used for.
            let (color_fbo, depth_fbo) = unsafe {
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
                gl.draw_buffer(glow::NONE);
                gl.read_buffer(glow::NONE);
                gl.framebuffer_texture_2d(
                    glow::FRAMEBUFFER,
                    glow::DEPTH_STENCIL_ATTACHMENT,
                    glow::TEXTURE_2D,
                    Some(depth),
                    0,
                );
                (color_fbo, depth_fbo)
            };
            self.staging.insert(
                (width, height),
                Staging {
                    color,
                    color_fbo,
                    depth,
                    depth_fbo,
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
        self.spend(T_TEXTURES, start);
        Some(uploaded)
    }

    /// The depth and stencil surface at `addr` as an RGBA texture of the same (full) size:
    /// stencil in red, the depth bytes from the most significant in green to the least in
    /// alpha. Sampling stencil directly needs OpenGL 4.3, so the values are read back and
    /// uploaded again, once per change of the surface.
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
        let mut bytes = vec![0u8; w * h * 4];
        let gl = &self.gl;
        // SAFETY: the context is current; the surface is a live depth texture of w by h pixels,
        // `bytes` holds one 32-bit value per pixel for the read and the same number of RGBA
        // pixels for the upload into a texture of that size.
        unsafe {
            gl.disable(glow::SCISSOR_TEST);
            gl.bind_framebuffer(glow::FRAMEBUFFER, self.depth_fbo);
            gl.framebuffer_texture_2d(
                glow::FRAMEBUFFER,
                glow::DEPTH_STENCIL_ATTACHMENT,
                glow::TEXTURE_2D,
                Some(texture),
                0,
            );
            gl.read_pixels(
                0,
                0,
                w as i32,
                h as i32,
                glow::DEPTH_STENCIL,
                glow::UNSIGNED_INT_24_8,
                glow::PixelPackData::Slice(Some(&mut bytes)),
            );
            for px in bytes.as_chunks_mut::<4>().0 {
                let v = u32::from_ne_bytes(*px);
                *px = [v as u8, (v >> 24) as u8, (v >> 16) as u8, (v >> 8) as u8];
            }
            gl.bind_texture(glow::TEXTURE_2D, Some(view));
            gl.tex_sub_image_2d(
                glow::TEXTURE_2D,
                0,
                0,
                0,
                w as i32,
                h as i32,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(Some(&bytes)),
            );
        }
        self.check("depth view");
        self.spend(T_DEPTH_VIEW, start);
        if let Some(s) = self.depth.get_mut(&addr) {
            s.view = Some((view, version));
        }
        Some(view)
    }

    /// The sampler object for a texture unit's sampling state.
    fn sampler(&mut self, s: &Sampler) -> Option<glow::Sampler> {
        let wrap = |w: Wrap| match w {
            Wrap::ClampToEdge => glow::CLAMP_TO_EDGE,
            Wrap::ClampToBorder => glow::CLAMP_TO_BORDER,
            Wrap::Repeat => glow::REPEAT,
            Wrap::MirroredRepeat => glow::MIRRORED_REPEAT,
        };
        let key = (s.wrap_s as u8, s.wrap_t as u8, s.linear, s.border);
        if let Some(sampler) = self.samplers.get(&key) {
            return Some(*sampler);
        }
        let gl = &self.gl;
        let filter = if s.linear {
            glow::LINEAR
        } else {
            glow::NEAREST
        };
        // SAFETY: the context is current; the sampler is created here and the border colour
        // slice has the four components the parameter takes.
        let sampler = unsafe {
            let sampler = gl.create_sampler().ok()?;
            gl.sampler_parameter_i32(sampler, glow::TEXTURE_WRAP_S, wrap(s.wrap_s) as i32);
            gl.sampler_parameter_i32(sampler, glow::TEXTURE_WRAP_T, wrap(s.wrap_t) as i32);
            gl.sampler_parameter_i32(sampler, glow::TEXTURE_MIN_FILTER, filter as i32);
            gl.sampler_parameter_i32(sampler, glow::TEXTURE_MAG_FILTER, filter as i32);
            gl.sampler_parameter_f32_slice(
                sampler,
                glow::TEXTURE_BORDER_COLOR,
                &s.border.map(|c| f32::from(c) / 255.0),
            );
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

/// The bytes of a slice of floats, for handing vertex and table data to OpenGL.
fn bytes_of(floats: &[f32]) -> &[u8] {
    // SAFETY: `f32` has no padding and every bit pattern is a valid `u8`; the pointer and the
    // length (four bytes per float) describe exactly the memory of `floats`, which stays
    // borrowed for the lifetime of the result, and `u8` has no alignment requirement.
    unsafe {
        std::slice::from_raw_parts(floats.as_ptr().cast::<u8>(), std::mem::size_of_val(floats))
    }
}

impl Renderer {
    fn do_bind_color(
        &mut self,
        addr: u32,
        width: usize,
        height: usize,
        upload: Option<&[[u8; 4]]>,
    ) {
        (self.make_current)();
        let Some((texture, created)) = self.surface(false, addr, width, height) else {
            return;
        };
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

    fn do_bind_depth(&mut self, target: Option<(u32, usize, usize)>, upload: Option<&[u32]>) {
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
        if !self.programs.contains_key(&d.program.id) {
            let linked = self.link(&d.program.fragment);
            self.programs.insert(d.program.id, linked);
        }
        let Some(Some(linked)) = self.programs.get(&d.program.id).cloned() else {
            return;
        };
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
        // this renderer. The uniform and vertex slices are read for their own lengths only
        // (`bytes_of` covers the vertex buffer upload), and the vertex count drawn is the
        // number of whole vertices uploaded just before.
        unsafe {
            gl.bind_framebuffer(glow::FRAMEBUFFER, self.draw_fbo);
            gl.viewport(0, 0, width as i32 * scale, height as i32 * scale);
            gl.enable(glow::SCISSOR_TEST);
            let [x, y, w, h] = d.scissor.map(|v| v * scale);
            gl.scissor(x, y, w, h);
            gl.use_program(Some(linked.program));
            if !d.uniforms.is_empty() {
                gl.uniform_4_f32_slice(linked.values.as_ref(), d.uniforms.as_flattened());
            }
            if let Some(fog) = d.fog_table {
                gl.uniform_2_f32_slice(linked.fog.as_ref(), fog.as_flattened());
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
            gl.bind_vertex_array(self.vertex_array);
            gl.bind_buffer(glow::ARRAY_BUFFER, self.vertex_buffer);
            gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, bytes_of(d.vertices), glow::STREAM_DRAW);
            gl.draw_arrays(
                glow::TRIANGLES,
                0,
                (d.vertices.len() / VERTEX_FLOATS) as i32,
            );
            // Copies between surfaces must not be masked by this draw's state.
            gl.color_mask(true, true, true, true);
            gl.depth_mask(true);
            gl.stencil_mask(0xFF);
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
        let Some(fbo) = self.staging(width, height).map(|s| s.depth_fbo) else {
            return vec![0; width * height];
        };
        self.copy((fbo, width, height), texture, true, false);
        let mut bytes = vec![0u8; width * height * 4];
        // SAFETY: the context is current; `bytes` holds one 32-bit value per pixel, which is
        // what the call writes for this format with a pack alignment of 1.
        unsafe {
            self.gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(fbo));
            self.gl.read_pixels(
                0,
                0,
                width as i32,
                height as i32,
                glow::DEPTH_STENCIL,
                glow::UNSIGNED_INT_24_8,
                glow::PixelPackData::Slice(Some(&mut bytes)),
            );
        }
        self.check("depth read");
        bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| {
                let v = u32::from_ne_bytes(*c);
                v.rotate_right(8)
            })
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

impl Backend for Renderer {
    fn scale(&self) -> usize {
        self.scale
    }

    fn bind_color(&mut self, addr: u32, width: usize, height: usize, upload: Option<&[[u8; 4]]>) {
        let start = std::time::Instant::now();
        self.do_bind_color(addr, width, height, upload);
        self.spend(T_BIND, start);
    }

    fn bind_depth(&mut self, target: Option<(u32, usize, usize)>, upload: Option<&[u32]>) {
        let start = std::time::Instant::now();
        self.do_bind_depth(target, upload);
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
}
