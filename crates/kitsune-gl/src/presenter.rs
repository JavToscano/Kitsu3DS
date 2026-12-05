//! The thread that puts finished screens on the app's windows (Android).
//!
//! Handing a frame to a window can wait for the display, and some devices make it wait on
//! purpose to pace applications. That must not hold up the thread that emulates, so it happens
//! here: this thread has a context of its own in the renderer's share group, which sees the
//! renderer's textures. The renderer says which texture a screen shows and gives a sync object
//! that tells when the texture is finished; this thread copies it into the window and swaps.
//! The renderer never draws again into a texture it has just handed over (it alternates between
//! two per screen), so the copy reads a finished image.

use crate::{Outputs, egl};
use glow::HasContext;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

/// A sync object made in the renderer's context.
pub(crate) struct Fence(pub(crate) glow::Fence);

// SAFETY: a sync object is a name that every context of the share group can use; this process
// never dereferences the pointer, it only hands it back to OpenGL. `Fence` is not `Clone`, so
// one holder at a time waits for it and deletes it.
unsafe impl Send for Fence {}

/// A finished screen: a texture of the renderer's with the image upright, first row on top.
pub(crate) struct Frame {
    pub(crate) texture: glow::Texture,
    pub(crate) width: usize,
    pub(crate) height: usize,
    /// Signalled once everything drawn into the texture has been carried out.
    pub(crate) done: Option<Fence>,
}

#[derive(Default)]
struct State {
    /// Per screen, the newest frame not shown yet.
    frames: [Option<Frame>; 2],
    stop: bool,
}

/// The handle the renderer keeps. Dropping it stops the thread.
pub(crate) struct Presenter {
    state: Arc<(Mutex<State>, Condvar)>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Presenter {
    /// Starts the thread. `context` must share its objects with the renderer's context and be
    /// current nowhere; the windows arrive through `outputs`.
    pub(crate) fn spawn(context: egl::Context, outputs: Outputs) -> Self {
        let state = Arc::new((Mutex::new(State::default()), Condvar::new()));
        let shared = state.clone();
        let thread = std::thread::Builder::new()
            .name("present".to_string())
            .spawn(move || run(context, &outputs, &shared))
            .ok();
        Self { state, thread }
    }

    /// Makes `frame` the next thing screen `slot` shows. Returns the sync object of a frame
    /// this one replaces before it was shown, for the caller to delete.
    pub(crate) fn show(&self, slot: usize, frame: Frame) -> Option<Fence> {
        let (state, wake) = &*self.state;
        let replaced = state.lock().ok()?.frames[slot].replace(frame);
        wake.notify_one();
        replaced.and_then(|f| f.done)
    }
}

impl Drop for Presenter {
    fn drop(&mut self) {
        if let Ok(mut state) = self.state.0.lock() {
            state.stop = true;
        }
        self.state.1.notify_one();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// How long the thread sleeps at most before it looks for windows that came or went.
const WINDOW_CHECK: Duration = Duration::from_millis(50);

/// How long a frame's sync object is waited for, in nanoseconds. A frame that is not finished
/// by then is shown as it is.
const FRAME_WAIT_NS: i32 = 100_000_000;

fn run(mut context: egl::Context, outputs: &Outputs, shared: &(Mutex<State>, Condvar)) {
    context.make_current();
    // SAFETY: the context was made current on this thread just above, and the loader returns
    // addresses of the OpenGL ES library's functions (or null).
    let gl = unsafe { glow::Context::from_loader_function_cstr(egl::Context::function) };
    // SAFETY: the context is current.
    let Ok(reader) = (unsafe { gl.create_framebuffer() }) else {
        return;
    };
    // What each screen showed last, for a window that arrives later.
    let mut last: [Option<(glow::Texture, usize, usize)>; 2] = [None, None];
    loop {
        let frames = {
            let (state, wake) = shared;
            let Ok(mut state) = state.lock() else {
                break;
            };
            if !state.stop && state.frames.iter().all(Option::is_none) {
                state = match wake.wait_timeout(state, WINDOW_CHECK) {
                    Ok((state, _)) => state,
                    Err(_) => break,
                };
            }
            if state.stop {
                break;
            }
            std::mem::take(&mut state.frames)
        };
        let mut draw = [false; 2];
        for (slot, change) in outputs.take().into_iter().enumerate() {
            if let Some(window) = change {
                draw[slot] = context.attach(slot, window);
            }
        }
        for (slot, frame) in frames.into_iter().enumerate() {
            let Some(frame) = frame else {
                continue;
            };
            if let Some(Fence(done)) = frame.done {
                // SAFETY: the context is current and in the share group the sync object was
                // made in; it is deleted here, once, by its only holder.
                unsafe {
                    gl.client_wait_sync(done, glow::SYNC_FLUSH_COMMANDS_BIT, FRAME_WAIT_NS);
                    gl.delete_sync(done);
                }
            }
            last[slot] = Some((frame.texture, frame.width, frame.height));
            draw[slot] = true;
        }
        for slot in 0..2 {
            if draw[slot]
                && let Some((texture, width, height)) = last[slot]
            {
                put(
                    &gl,
                    &mut context,
                    reader,
                    slot,
                    texture,
                    (width as i32, height as i32),
                );
            }
        }
    }
    // SAFETY: the context is still current on this thread; the framebuffer is its own.
    unsafe { gl.delete_framebuffer(reader) };
    context.attach(0, None);
    context.attach(1, None);
    egl::Context::release();
}

/// Draws a texture into the window of screen `slot`, as large as fits with the image's
/// proportions, and puts it on display.
fn put(
    gl: &glow::Context,
    context: &mut egl::Context,
    reader: glow::Framebuffer,
    slot: usize,
    texture: glow::Texture,
    (sw, sh): (i32, i32),
) {
    let Some((width, height)) = context.begin(slot) else {
        return;
    };
    if sw <= 0 || sh <= 0 {
        return;
    }
    // The largest rectangle of the image's proportions, centred.
    let (w, h) = if i64::from(width) * i64::from(sh) <= i64::from(height) * i64::from(sw) {
        (
            width,
            (i64::from(width) * i64::from(sh) / i64::from(sw)) as i32,
        )
    } else {
        (
            (i64::from(height) * i64::from(sw) / i64::from(sh)) as i32,
            height,
        )
    };
    let (x, y) = ((width - w) / 2, (height - h) / 2);
    // SAFETY: the context is current with the window's surface as its default framebuffer. The
    // framebuffer read from is this thread's own; the texture attached to it belongs to the
    // share group, and if the renderer deleted it meanwhile the framebuffer is incomplete and
    // the copy is refused, which is harmless. The destination rectangle lies inside the
    // window. The image's first row is its top one, the window's first row its bottom one: the
    // copy turns it over.
    unsafe {
        gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(reader));
        gl.framebuffer_texture_2d(
            glow::READ_FRAMEBUFFER,
            glow::COLOR_ATTACHMENT0,
            glow::TEXTURE_2D,
            Some(texture),
            0,
        );
        gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, None);
        gl.disable(glow::SCISSOR_TEST);
        gl.color_mask(true, true, true, true);
        gl.clear_color(0.0, 0.0, 0.0, 1.0);
        gl.clear(glow::COLOR_BUFFER_BIT);
        if gl.check_framebuffer_status(glow::READ_FRAMEBUFFER) == glow::FRAMEBUFFER_COMPLETE {
            gl.blit_framebuffer(
                0,
                0,
                sw,
                sh,
                x,
                y + h,
                x + w,
                y,
                glow::COLOR_BUFFER_BIT,
                glow::LINEAR,
            );
        }
        // Errors stay in this context; nothing reads them.
        while gl.get_error() != glow::NO_ERROR {}
    }
    context.finish(slot);
}
