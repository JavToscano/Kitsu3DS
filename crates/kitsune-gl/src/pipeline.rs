//! Program pipelines (OpenGL 4.1, OpenGL ES 3.1): what joins a program of the vertex stages
//! and a program of the fragment stage, each linked on its own, for a draw.
//!
//! `glow` has no functions for them, so they are found by name in the library the context
//! comes from.

use std::ffi::{CStr, c_void};

/// `GL_PROGRAM_SEPARABLE`.
const PROGRAM_SEPARABLE: u32 = 0x8258;
/// `GL_VERTEX_SHADER_BIT`.
const VERTEX_BIT: u32 = 1;
/// `GL_FRAGMENT_SHADER_BIT`.
const FRAGMENT_BIT: u32 = 2;
/// `GL_GEOMETRY_SHADER_BIT`.
const GEOMETRY_BIT: u32 = 4;

/// The functions of program pipelines. They act on whichever context is current on the
/// thread that calls them.
#[derive(Clone, Copy)]
pub(crate) struct Functions {
    generate: unsafe extern "C" fn(i32, *mut u32),
    bind: unsafe extern "C" fn(u32),
    stages: unsafe extern "C" fn(u32, u32, u32),
    parameter: unsafe extern "C" fn(u32, u32, i32),
}

impl Functions {
    /// The functions, if the library of the current context has them.
    pub(crate) fn load() -> Option<Self> {
        #[cfg(target_os = "macos")]
        let find = crate::cgl::Context::function;
        #[cfg(target_os = "android")]
        let find = crate::egl::Context::function;
        #[cfg(not(any(target_os = "macos", target_os = "android")))]
        let find = |_: &CStr| std::ptr::null::<c_void>();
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

    /// Says that `program`, not linked yet, is to be linked for use in a pipeline.
    ///
    /// # Safety
    /// A context of OpenGL 4.1 or OpenGL ES 3.1 or later is current and `program` is a
    /// program of it.
    pub(crate) unsafe fn separable(&self, program: glow::Program) {
        // SAFETY: the caller's contract; the call takes numbers only.
        unsafe { (self.parameter)(program.0.get(), PROGRAM_SEPARABLE, 1) }
    }

    /// A new pipeline of the vertex stage of the program `vertex`, the geometry stage of
    /// `between` if there is one, and the fragment stage of `fragment`.
    ///
    /// # Safety
    /// A context of OpenGL 4.1 or OpenGL ES 3.1 or later is current (with geometry shaders
    /// if `between` is given).
    /// The programs are linked separable programs of it that have those stages.
    pub(crate) unsafe fn join(
        &self,
        vertex: glow::Program,
        between: Option<glow::Program>,
        fragment: glow::Program,
    ) -> Option<u32> {
        let mut pipeline = 0u32;
        // SAFETY: the caller's contract; `generate` writes the one name asked for into
        // `pipeline`, and binding the name makes it a pipeline object.
        unsafe {
            (self.generate)(1, &mut pipeline);
            if pipeline == 0 {
                return None;
            }
            (self.bind)(pipeline);
            (self.stages)(pipeline, VERTEX_BIT, vertex.0.get());
            if let Some(between) = between {
                (self.stages)(pipeline, GEOMETRY_BIT, between.0.get());
            }
            (self.stages)(pipeline, FRAGMENT_BIT, fragment.0.get());
        }
        Some(pipeline)
    }

    /// Makes `pipeline` (0 for none) what draws use when no program is in use.
    ///
    /// # Safety
    /// A context of OpenGL 4.1 or OpenGL ES 3.1 or later is current and `pipeline` is zero
    /// or a pipeline of it.
    pub(crate) unsafe fn bind(&self, pipeline: u32) {
        // SAFETY: the caller's contract; the call takes a number only.
        unsafe { (self.bind)(pipeline) }
    }
}
