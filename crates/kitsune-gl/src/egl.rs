//! An OpenGL ES 3.0 context on Android, through EGL. Rendering goes to framebuffer objects; the
//! context is bound to a one-pixel off-screen surface because not every driver accepts a
//! context without one. Up to two windows of the app (one per screen of the console) can be
//! attached, to show finished screens on without bringing them to memory.
//!
//! Written against the Khronos EGL 1.4 specification and reference pages (eglGetDisplay,
//! eglInitialize, eglChooseConfig, eglCreatePbufferSurface, eglCreateWindowSurface,
//! eglCreateContext, eglMakeCurrent, eglSwapBuffers, eglSwapInterval, eglQuerySurface,
//! eglGetConfigAttrib, eglGetProcAddress), the constants of `EGL/egl.h`, and the NDK's
//! `android/native_window.h` and `android/native_window_jni.h`.

use std::ffi::{CStr, c_char, c_int, c_uint, c_void};

/// `EGL_DEFAULT_DISPLAY`.
const DEFAULT_DISPLAY: *mut c_void = std::ptr::null_mut();
/// `EGL_NO_CONTEXT` and `EGL_NO_SURFACE`.
const NONE_HANDLE: *mut c_void = std::ptr::null_mut();
/// `EGL_OPENGL_ES_API`.
const OPENGL_ES_API: c_uint = 0x30A0;
/// `EGL_SURFACE_TYPE`, followed by a mask of surface kinds.
const SURFACE_TYPE: c_int = 0x3033;
/// `EGL_PBUFFER_BIT`: off-screen surfaces.
const PBUFFER_BIT: c_int = 0x0001;
/// `EGL_WINDOW_BIT`: surfaces of windows.
const WINDOW_BIT: c_int = 0x0004;
/// `EGL_NATIVE_VISUAL_ID`: the pixel format a window needs for surfaces of a configuration.
const NATIVE_VISUAL_ID: c_int = 0x302E;
/// `EGL_RENDERABLE_TYPE`, followed by a mask of client APIs.
const RENDERABLE_TYPE: c_int = 0x3040;
/// `EGL_OPENGL_ES3_BIT` (EGL 1.5, and `EGL_KHR_create_context` before it).
const OPENGL_ES3_BIT: c_int = 0x0040;
/// `EGL_RED_SIZE`, `EGL_GREEN_SIZE`, `EGL_BLUE_SIZE`.
const RED_SIZE: c_int = 0x3024;
const GREEN_SIZE: c_int = 0x3023;
const BLUE_SIZE: c_int = 0x3022;
/// `EGL_WIDTH` and `EGL_HEIGHT` of a surface.
const WIDTH: c_int = 0x3057;
const HEIGHT: c_int = 0x3056;
/// `EGL_CONTEXT_CLIENT_VERSION`, followed by the major version.
const CONTEXT_CLIENT_VERSION: c_int = 0x3098;
/// `EGL_NONE`: ends an attribute list.
const NONE: c_int = 0x3038;

/// `RTLD_DEFAULT` of `<dlfcn.h>` on Android (Bionic): search every library of the process.
#[cfg(target_pointer_width = "64")]
const RTLD_DEFAULT: *mut c_void = std::ptr::null_mut();
#[cfg(target_pointer_width = "32")]
const RTLD_DEFAULT: *mut c_void = usize::MAX as *mut c_void;

#[link(name = "EGL")]
unsafe extern "C" {
    fn eglGetDisplay(native: *mut c_void) -> *mut c_void;
    fn eglInitialize(display: *mut c_void, major: *mut c_int, minor: *mut c_int) -> c_uint;
    fn eglBindAPI(api: c_uint) -> c_uint;
    fn eglChooseConfig(
        display: *mut c_void,
        attributes: *const c_int,
        configs: *mut *mut c_void,
        size: c_int,
        count: *mut c_int,
    ) -> c_uint;
    fn eglCreatePbufferSurface(
        display: *mut c_void,
        config: *mut c_void,
        attributes: *const c_int,
    ) -> *mut c_void;
    fn eglCreateWindowSurface(
        display: *mut c_void,
        config: *mut c_void,
        window: *mut c_void,
        attributes: *const c_int,
    ) -> *mut c_void;
    fn eglGetConfigAttrib(
        display: *mut c_void,
        config: *mut c_void,
        attribute: c_int,
        value: *mut c_int,
    ) -> c_uint;
    fn eglQuerySurface(
        display: *mut c_void,
        surface: *mut c_void,
        attribute: c_int,
        value: *mut c_int,
    ) -> c_uint;
    fn eglSwapBuffers(display: *mut c_void, surface: *mut c_void) -> c_uint;
    fn eglSwapInterval(display: *mut c_void, interval: c_int) -> c_uint;
    fn eglCreateContext(
        display: *mut c_void,
        config: *mut c_void,
        share: *mut c_void,
        attributes: *const c_int,
    ) -> *mut c_void;
    fn eglMakeCurrent(
        display: *mut c_void,
        draw: *mut c_void,
        read: *mut c_void,
        context: *mut c_void,
    ) -> c_uint;
    fn eglGetCurrentContext() -> *mut c_void;
    fn eglDestroySurface(display: *mut c_void, surface: *mut c_void) -> c_uint;
    fn eglDestroyContext(display: *mut c_void, context: *mut c_void) -> c_uint;
    fn eglGetError() -> c_int;
    fn eglGetProcAddress(name: *const c_char) -> *const c_void;
}

// The loader's fallback looks the functions up in the OpenGL ES library itself.
#[link(name = "GLESv3")]
unsafe extern "C" {}

unsafe extern "C" {
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
}

#[link(name = "android")]
unsafe extern "C" {
    fn ANativeWindow_fromSurface(env: *mut c_void, surface: *mut c_void) -> *mut c_void;
    fn ANativeWindow_release(window: *mut c_void);
    fn ANativeWindow_setBuffersGeometry(
        window: *mut c_void,
        width: i32,
        height: i32,
        format: i32,
    ) -> i32;
}

/// A window of the app that a screen can be shown on: a reference to an `ANativeWindow`, given
/// back when this is dropped.
pub struct Window(std::ptr::NonNull<c_void>);

// SAFETY: an `ANativeWindow` is reference counted by the system and may be used from any
// thread; `Window` owns one reference and is neither `Clone` nor `Sync`.
unsafe impl Send for Window {}

impl std::fmt::Debug for Window {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Window")
    }
}

impl Window {
    /// The window behind an `android.view.Surface`, or `None` if it has none.
    ///
    /// # Safety
    /// `env` must be the `JNIEnv` pointer of the calling thread and `surface` a valid reference
    /// to an `android.view.Surface` object for the duration of the call.
    pub unsafe fn from_surface(env: *mut c_void, surface: *mut c_void) -> Option<Self> {
        // SAFETY: the caller guarantees both pointers; the function returns a new reference to
        // the window or null.
        std::ptr::NonNull::new(unsafe { ANativeWindow_fromSurface(env, surface) }).map(Self)
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        // SAFETY: the pointer is the reference this value took in `from_surface`, released
        // exactly once.
        unsafe { ANativeWindow_release(self.0.as_ptr()) }
    }
}

/// An EGL context this process owns, with the surface it is bound to and the windows attached.
pub struct Context {
    display: *mut c_void,
    config: *mut c_void,
    surface: *mut c_void,
    context: *mut c_void,
    /// Per screen: the window and the EGL surface made for it.
    windows: [Option<(Window, *mut c_void)>; 2],
}

// SAFETY: an EGL context is not tied to the thread that created it; what EGL requires is that it
// is current on one thread at a time. `Context` is not `Sync` and not `Clone`, so whoever holds
// it is the only user, and `make_current` binds it to the thread about to use it.
unsafe impl Send for Context {}

impl Context {
    /// Creates an OpenGL ES 3 context on the default display.
    pub fn new() -> Result<Self, String> {
        Self::create(NONE_HANDLE)
    }

    /// Creates another context that shares this one's objects (textures, sync objects), for
    /// another thread to use.
    pub fn shared(&self) -> Result<Self, String> {
        Self::create(self.context)
    }

    /// Creates a context; `share` is a live context whose objects it shares, or no context.
    fn create(share: *mut c_void) -> Result<Self, String> {
        // SAFETY: the calls follow the order the EGL specification requires (display,
        // initialize, config, surface, context). Every attribute list ends with EGL_NONE, every
        // out pointer points at a live local, and each handle is checked before it is used.
        unsafe {
            let display = eglGetDisplay(DEFAULT_DISPLAY);
            if display.is_null()
                || eglInitialize(display, std::ptr::null_mut(), std::ptr::null_mut()) == 0
            {
                return Err(format!("EGL does not start (error {:#x})", eglGetError()));
            }
            eglBindAPI(OPENGL_ES_API);
            let wanted = [
                SURFACE_TYPE,
                PBUFFER_BIT | WINDOW_BIT,
                RENDERABLE_TYPE,
                OPENGL_ES3_BIT,
                RED_SIZE,
                8,
                GREEN_SIZE,
                8,
                BLUE_SIZE,
                8,
                NONE,
            ];
            let mut config = std::ptr::null_mut();
            let mut count = 0;
            if eglChooseConfig(display, wanted.as_ptr(), &mut config, 1, &mut count) == 0
                || count < 1
            {
                return Err(format!(
                    "EGL has no OpenGL ES 3 configuration (error {:#x})",
                    eglGetError()
                ));
            }
            let size = [WIDTH, 1, HEIGHT, 1, NONE];
            let surface = eglCreatePbufferSurface(display, config, size.as_ptr());
            if surface.is_null() {
                return Err(format!(
                    "EGL cannot create an off-screen surface (error {:#x})",
                    eglGetError()
                ));
            }
            let version = [CONTEXT_CLIENT_VERSION, 3, NONE];
            let context = eglCreateContext(display, config, share, version.as_ptr());
            if context.is_null() {
                let error = eglGetError();
                eglDestroySurface(display, surface);
                return Err(format!(
                    "EGL cannot create an OpenGL ES 3 context (error {error:#x})"
                ));
            }
            Ok(Self {
                display,
                config,
                surface,
                context,
                windows: [None, None],
            })
        }
    }

    /// Makes the context current on the calling thread.
    pub fn make_current(&self) {
        // SAFETY: the display, surface and context are live (destroyed only in `drop`); reading
        // the current context has no preconditions.
        unsafe {
            if eglGetCurrentContext() != self.context {
                eglMakeCurrent(self.display, self.surface, self.surface, self.context);
            }
        }
    }

    /// Attaches `window` as the place screen `slot` is shown on, or with `None` detaches the
    /// one there. The context must be current on the calling thread. Returns whether a window
    /// is attached afterwards.
    pub fn attach(&mut self, slot: usize, window: Option<Window>) -> bool {
        // SAFETY: the handles are live. The context goes back to the off-screen surface before
        // a window's surface is destroyed, so no destroyed surface stays current; the old
        // window's reference is dropped only after its surface is gone. The new window is a
        // live `ANativeWindow` (owned by `window`), given the pixel format the configuration
        // asks for before a surface is made for it; attribute lists end with EGL_NONE and the
        // out pointer points at a live local.
        unsafe {
            if let Some((_old, surface)) = self.windows[slot].take() {
                eglMakeCurrent(self.display, self.surface, self.surface, self.context);
                eglDestroySurface(self.display, surface);
            }
            let Some(window) = window else {
                return false;
            };
            let mut format = 0;
            if eglGetConfigAttrib(self.display, self.config, NATIVE_VISUAL_ID, &mut format) != 0 {
                ANativeWindow_setBuffersGeometry(window.0.as_ptr(), 0, 0, format);
            }
            let surface = eglCreateWindowSurface(
                self.display,
                self.config,
                window.0.as_ptr(),
                [NONE].as_ptr(),
            );
            if surface.is_null() {
                return false;
            }
            // Showing a screen must not wait for the display: the console's pace is kept
            // elsewhere, and two windows waiting in turn would halve it.
            if eglMakeCurrent(self.display, surface, surface, self.context) != 0 {
                eglSwapInterval(self.display, 0);
            }
            self.windows[slot] = Some((window, surface));
            true
        }
    }

    /// Makes the window of screen `slot` the default framebuffer of the context, current on the
    /// calling thread, and returns its size in pixels; `None` when there is no usable window.
    pub fn begin(&mut self, slot: usize) -> Option<(i32, i32)> {
        let surface = self.windows[slot].as_ref()?.1;
        // SAFETY: the display, surface and context are live; the out pointers point at live
        // locals.
        let size = unsafe {
            let (mut width, mut height) = (0, 0);
            (eglMakeCurrent(self.display, surface, surface, self.context) != 0
                && eglQuerySurface(self.display, surface, WIDTH, &mut width) != 0
                && eglQuerySurface(self.display, surface, HEIGHT, &mut height) != 0
                && width > 0
                && height > 0)
                .then_some((width, height))
        };
        if size.is_none() {
            // The window went away under us (the app destroyed it first).
            self.attach(slot, None);
        }
        size
    }

    /// Puts what was drawn into the window of screen `slot` on display.
    pub fn finish(&mut self, slot: usize) {
        let Some(surface) = self.windows[slot].as_ref().map(|w| w.1) else {
            return;
        };
        // SAFETY: the display and the surface are live, and the surface is the current one
        // (`begin` was called for this slot).
        if unsafe { eglSwapBuffers(self.display, surface) } == 0 {
            self.attach(slot, None);
        }
    }

    /// Leaves the calling thread without a current context, so that another thread may take
    /// this one.
    pub fn release() {
        // SAFETY: no surfaces and no context is how EGL is told to unbind; the default display
        // is the one every context of this module is created on, and asking for it again
        // returns the same handle.
        unsafe {
            eglMakeCurrent(
                eglGetDisplay(DEFAULT_DISPLAY),
                NONE_HANDLE,
                NONE_HANDLE,
                NONE_HANDLE,
            );
        }
    }

    /// The address of the OpenGL ES function `name`, or null.
    pub fn function(name: &CStr) -> *const c_void {
        // SAFETY: `name` is a valid NUL-terminated string for both lookups, and RTLD_DEFAULT is
        // a valid handle; the OpenGL ES library is linked into this process.
        unsafe {
            let address = eglGetProcAddress(name.as_ptr());
            if address.is_null() {
                dlsym(RTLD_DEFAULT, name.as_ptr())
            } else {
                address
            }
        }
    }
}

impl Drop for Context {
    fn drop(&mut self) {
        // SAFETY: the handles are ours and nothing uses them after this; the context is unbound
        // first if it is the current one, and each window's surface is destroyed before the
        // window's reference is given back (when `windows` is dropped after this body).
        unsafe {
            if eglGetCurrentContext() == self.context {
                eglMakeCurrent(self.display, NONE_HANDLE, NONE_HANDLE, NONE_HANDLE);
            }
            for (_window, surface) in self.windows.iter().flatten() {
                eglDestroySurface(self.display, *surface);
            }
            eglDestroyContext(self.display, self.context);
            eglDestroySurface(self.display, self.surface);
        }
    }
}
