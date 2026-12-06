//! An OpenGL context without a window on macOS, through Core OpenGL (CGL). Rendering goes to
//! framebuffer objects, so no drawable is ever attached.
//!
//! Written against Apple's "CGL Reference" (CGLChoosePixelFormat, CGLCreateContext,
//! CGLSetCurrentContext) and the constants of `OpenGL/CGLTypes.h`.

use std::ffi::{CStr, c_char, c_int, c_void};

/// `kCGLPFAAccelerated`: only hardware-accelerated renderers.
const PFA_ACCELERATED: c_int = 73;
/// `kCGLPFAAllowOfflineRenderers`: also graphics cards that drive no display.
const PFA_ALLOW_OFFLINE_RENDERERS: c_int = 96;
/// `kCGLPFAOpenGLProfile`, followed by the profile.
const PFA_OPENGL_PROFILE: c_int = 99;
/// `kCGLOGLPVersion_GL4_Core`: the newest core profile the system offers (4.1).
const PROFILE_GL4_CORE: c_int = 0x4100;
/// `kCGLOGLPVersion_3_2_Core`.
const PROFILE_GL3_CORE: c_int = 0x3200;

/// `RTLD_DEFAULT` of `<dlfcn.h>` on macOS: search every image loaded in the process.
const RTLD_DEFAULT: *mut c_void = -2isize as *mut c_void;

#[link(name = "OpenGL", kind = "framework")]
unsafe extern "C" {
    fn CGLChoosePixelFormat(
        attributes: *const c_int,
        pixel_format: *mut *mut c_void,
        count: *mut c_int,
    ) -> c_int;
    fn CGLDestroyPixelFormat(pixel_format: *mut c_void) -> c_int;
    fn CGLCreateContext(
        pixel_format: *mut c_void,
        share: *mut c_void,
        context: *mut *mut c_void,
    ) -> c_int;
    fn CGLDestroyContext(context: *mut c_void) -> c_int;
    fn CGLSetCurrentContext(context: *mut c_void) -> c_int;
    fn CGLGetCurrentContext() -> *mut c_void;
}

unsafe extern "C" {
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
}

/// A CGL context this process owns.
pub struct Context(*mut c_void);

// SAFETY: a CGL context is not tied to the thread that created it; what CGL requires is that it
// is current on one thread at a time. `Context` is not `Sync` and not `Clone`, so whoever holds
// it is the only user, and `make_current` binds it to the thread about to use it.
unsafe impl Send for Context {}

impl Context {
    /// Creates a core-profile context on the default graphics card.
    pub fn new() -> Result<Self, String> {
        Self::create(std::ptr::null_mut())
    }

    /// Creates another context that shares this one's objects (programs, textures).
    pub fn shared(&self) -> Result<Self, String> {
        Self::create(self.0)
    }

    /// Creates a context; `share` is a live context whose objects it shares, or no context.
    fn create(share: *mut c_void) -> Result<Self, String> {
        for profile in [PROFILE_GL4_CORE, PROFILE_GL3_CORE] {
            let attributes = [
                PFA_OPENGL_PROFILE,
                profile,
                PFA_ACCELERATED,
                PFA_ALLOW_OFFLINE_RENDERERS,
                0,
            ];
            let mut pixel_format = std::ptr::null_mut();
            let mut count = 0;
            // SAFETY: `attributes` is a zero-terminated list as CGLChoosePixelFormat expects, and
            // both out pointers point at live locals.
            let status =
                unsafe { CGLChoosePixelFormat(attributes.as_ptr(), &mut pixel_format, &mut count) };
            if status != 0 || pixel_format.is_null() {
                continue;
            }
            let mut context = std::ptr::null_mut();
            // SAFETY: `pixel_format` was just returned by CGLChoosePixelFormat, `share` is a
            // live context or null (both allowed), and `context` points at a live local.
            let status = unsafe { CGLCreateContext(pixel_format, share, &mut context) };
            // SAFETY: the pixel format is ours and no longer needed once the context exists (or
            // failed to).
            unsafe { CGLDestroyPixelFormat(pixel_format) };
            if status == 0 && !context.is_null() {
                return Ok(Self(context));
            }
        }
        Err("no accelerated OpenGL core profile is available".to_string())
    }

    /// Makes the context current on the calling thread.
    pub fn make_current(&self) {
        // SAFETY: `self.0` is a live context (destroyed only in `drop`); reading the current
        // context has no preconditions.
        unsafe {
            if CGLGetCurrentContext() != self.0 {
                CGLSetCurrentContext(self.0);
            }
        }
    }

    /// Leaves the calling thread without a current context, so that another thread may take
    /// this one.
    pub fn release() {
        // SAFETY: a null context is how CGL is told to unbind.
        unsafe {
            CGLSetCurrentContext(std::ptr::null_mut());
        }
    }

    /// The address of the OpenGL function `name`, or null.
    pub fn function(name: &CStr) -> *const c_void {
        // SAFETY: `name` is a valid NUL-terminated string and RTLD_DEFAULT is a valid handle; the
        // OpenGL framework is linked into this process, so its symbols are found.
        unsafe { dlsym(RTLD_DEFAULT, name.as_ptr()) }
    }
}

impl Drop for Context {
    fn drop(&mut self) {
        // SAFETY: the context is ours and nothing uses it after this; it is unbound first if it
        // is the current one.
        unsafe {
            if CGLGetCurrentContext() == self.0 {
                CGLSetCurrentContext(std::ptr::null_mut());
            }
            CGLDestroyContext(self.0);
        }
    }
}
