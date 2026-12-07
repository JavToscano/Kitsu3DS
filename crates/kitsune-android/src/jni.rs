//! The functions Kotlin's `org.kitsu3ds.app.Native` object declares as `external`.
//!
//! Rules kept by every function here:
//! - No panic crosses into the Java virtual machine: the body runs inside
//!   [`std::panic::catch_unwind`] and a panic becomes the function's failure value.
//! - Sessions are named by numbers handed to Kotlin, looked up in a table; no pointer to Rust
//!   data ever leaves this module.
//! - `unsafe` appears in four places only: the exported names, taking ownership of a file
//!   descriptor, viewing a direct byte buffer as a slice, and asking for the window behind an
//!   `android.view.Surface`.

use std::collections::HashMap;
use std::os::fd::FromRawFd;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use jni::JNIEnv;
use jni::objects::{JByteBuffer, JObject, JShortArray, JString, JValue};
use jni::sys::{jboolean, jfloat, jint, jlong, jstring};

use crate::port::{self, json_string};
use crate::session::{Config, Screen, Session};

/// The running sessions by the number Kotlin knows them by.
fn sessions() -> &'static Mutex<HashMap<i64, Arc<Mutex<Session>>>> {
    static SESSIONS: OnceLock<Mutex<HashMap<i64, Arc<Mutex<Session>>>>> = OnceLock::new();
    SESSIONS.get_or_init(Mutex::default)
}

fn session(id: jlong) -> Option<Arc<Mutex<Session>>> {
    sessions().lock().ok()?.get(&id).cloned()
}

/// A Java string as a Rust one; empty when it is null or cannot be read.
fn text(env: &mut JNIEnv, value: &JString) -> String {
    if value.is_null() {
        return String::new();
    }
    env.get_string(value).map(Into::into).unwrap_or_default()
}

/// A path argument, where the empty string means "none".
fn path(env: &mut JNIEnv, value: &JString) -> Option<PathBuf> {
    Some(text(env, value))
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
}

/// A Rust string as a Java one (null if the virtual machine cannot make it).
fn java_string(env: &mut JNIEnv, value: &str) -> jstring {
    env.new_string(value)
        .map(|s| s.into_raw())
        .unwrap_or(std::ptr::null_mut())
}

fn failure(message: &str) -> String {
    format!("{{\"ok\":false,\"error\":{}}}", json_string(message))
}

/// `generatePort(fd: Int, library: String, listener: PortListener): String`
///
/// Generates a port from the open file `fd`, which this call takes over and closes, and links
/// the graphics programs foretold for it. Calls
/// `listener.onProgress(stage: Int, fraction: Float)` on the calling thread. Returns JSON:
/// `{"ok":true,"dir":...}` or `{"ok":false,"error":...}`.
// SAFETY: the exported name is the one the Java virtual machine looks up for
// `org.kitsu3ds.app.Native.generatePort`; nothing else in the process defines it.
#[unsafe(no_mangle)]
pub extern "system" fn Java_org_kitsu3ds_app_Native_generatePort<'local>(
    mut env: JNIEnv<'local>,
    _this: JObject<'local>,
    fd: jint,
    library: JString<'local>,
    listener: JObject<'local>,
) -> jstring {
    let library = text(&mut env, &library);
    let result = catch_unwind(AssertUnwindSafe(|| {
        if fd < 0 {
            return failure("the file could not be opened");
        }
        // SAFETY: Kotlin opened this descriptor for this call and detached it from its
        // ParcelFileDescriptor, so it is open, owned by nobody else, and ours to close; the
        // `File` closes it when dropped.
        let file = unsafe { std::fs::File::from_raw_fd(fd) };
        let mut last = (-1, -1);
        let mut progress = |stage: port::Stage, fraction: f32| {
            // One call per percent at most: crossing into Java a million times would cost
            // more than the copy.
            let step = (stage as i32, (fraction * 100.0) as i32);
            if step == last {
                return;
            }
            last = step;
            let call = env.call_method(
                &listener,
                "onProgress",
                "(IF)V",
                &[JValue::Int(stage as i32), JValue::Float(fraction)],
            );
            if call.is_err() {
                // The listener threw: forget it and carry on, the result still reports.
                let _ = env.exception_clear();
            }
        };
        match port::generate(file, std::path::Path::new(&library), &mut progress) {
            Ok((dir, _)) => {
                // The port is whole already: what is not linked now is when it is opened.
                progress(port::Stage::Compile, 0.0);
                port::compile(&dir, &mut |done, total| {
                    progress(port::Stage::Compile, done as f32 / total.max(1) as f32);
                    true
                });
                format!(
                    "{{\"ok\":true,\"dir\":{}}}",
                    json_string(&dir.to_string_lossy())
                )
            }
            Err(e) => failure(&e),
        }
    }))
    .unwrap_or_else(|_| failure("generating the port failed unexpectedly"));
    java_string(&mut env, &result)
}

/// `refreshIcon(port: String): Boolean`
///
/// Writes the `icon.png` of the port in the directory `port` again, enlarged, from the icon
/// inside its game data. `false` when the title has no icon or it could not be written; the
/// port is then as it was.
// SAFETY: the exported name is the one the Java virtual machine looks up for
// `org.kitsu3ds.app.Native.refreshIcon`; nothing else in the process defines it.
#[unsafe(no_mangle)]
pub extern "system" fn Java_org_kitsu3ds_app_Native_refreshIcon<'local>(
    mut env: JNIEnv<'local>,
    _this: JObject<'local>,
    port: JString<'local>,
) -> jboolean {
    let port = text(&mut env, &port);
    let done = catch_unwind(|| port::refresh_icon(std::path::Path::new(&port)) == Ok(true))
        .unwrap_or(false);
    jboolean::from(done)
}

/// `sessionStart(rom, sharedFont, saveFile, state, mods: String, scale: Int, audioRate: Int): String`
///
/// Starts running a port. Empty strings mean "none". Returns JSON:
/// `{"ok":true,"id":N,"direct":bool}` or `{"ok":false,"error":...}`. With `direct` the screens
/// are drawn by the graphics card on the surfaces given with `sessionSurface`.
// SAFETY: the exported name is the one the Java virtual machine looks up for
// `org.kitsu3ds.app.Native.sessionStart`; nothing else in the process defines it.
#[unsafe(no_mangle)]
pub extern "system" fn Java_org_kitsu3ds_app_Native_sessionStart<'local>(
    mut env: JNIEnv<'local>,
    _this: JObject<'local>,
    rom: JString<'local>,
    shared_font: JString<'local>,
    save_file: JString<'local>,
    state: JString<'local>,
    mods: JString<'local>,
    scale: jint,
    audio_rate: jint,
) -> jstring {
    static NEXT: AtomicI64 = AtomicI64::new(1);
    let config = Config {
        rom: PathBuf::from(text(&mut env, &rom)),
        shared_font: path(&mut env, &shared_font),
        save_file: path(&mut env, &save_file),
        state: path(&mut env, &state),
        mods: path(&mut env, &mods),
        scale: usize::try_from(scale).unwrap_or(0).min(4),
    };
    let rate = u32::try_from(audio_rate).unwrap_or(48_000);
    let result = catch_unwind(|| match Session::start(config, rate) {
        Ok(session) => {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let direct = session.status().renderer.starts_with("OpenGL");
            match sessions().lock() {
                Ok(mut table) => {
                    table.insert(id, Arc::new(Mutex::new(session)));
                    format!("{{\"ok\":true,\"id\":{id},\"direct\":{direct}}}")
                }
                Err(_) => failure("the session table is unusable"),
            }
        }
        Err(e) => failure(&e),
    })
    .unwrap_or_else(|_| failure("starting the game failed unexpectedly"));
    java_string(&mut env, &result)
}

/// `sessionInput(id: Long, pad: Int, touchX: Int, touchY: Int, stickX: Int, stickY: Int)`
///
/// Sets the buttons held, the touch on the bottom screen (negative: no touch) and where the
/// circle pad is pushed (each axis -156..=156, up and right positive).
// SAFETY: the exported name is the one the Java virtual machine looks up for
// `org.kitsu3ds.app.Native.sessionInput`; nothing else in the process defines it.
#[unsafe(no_mangle)]
pub extern "system" fn Java_org_kitsu3ds_app_Native_sessionInput<'local>(
    _env: JNIEnv<'local>,
    _this: JObject<'local>,
    id: jlong,
    pad: jint,
    touch_x: jint,
    touch_y: jint,
    stick_x: jint,
    stick_y: jint,
) {
    let _ = catch_unwind(|| {
        let touch = u16::try_from(touch_x).ok().zip(u16::try_from(touch_y).ok());
        if let Some(session) = session(id)
            && let Ok(session) = session.lock()
        {
            let axis = |v: jint| v.clamp(-0x9C, 0x9C) as i16;
            session.set_input(pad as u32, touch, (axis(stick_x), axis(stick_y)));
        }
    });
}

/// `sessionMotion(id: Long, ax: Float, ay: Float, az: Float, gx: Float, gy: Float, gz: Float)`
///
/// Sets what the device's accelerometer (m/s²) and gyroscope (radians per second) read, along
/// the screen's right, its top and out of it.
// SAFETY: the exported name is the one the Java virtual machine looks up for
// `org.kitsu3ds.app.Native.sessionMotion`; nothing else in the process defines it.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_kitsu3ds_app_Native_sessionMotion<'local>(
    _env: JNIEnv<'local>,
    _this: JObject<'local>,
    id: jlong,
    ax: jfloat,
    ay: jfloat,
    az: jfloat,
    gx: jfloat,
    gy: jfloat,
    gz: jfloat,
) {
    let _ = catch_unwind(|| {
        if let Some(session) = session(id)
            && let Ok(session) = session.lock()
        {
            session.set_motion([ax, ay, az], [gx, gy, gz]);
        }
    });
}

/// `sessionSurface(id: Long, screen: Int, surface: Surface?)`
///
/// Gives the session the surface to draw a screen on (0 top, 1 bottom), or with null takes it
/// away. The session keeps its own reference to the surface's window, so the app may destroy
/// the surface at any time: drawing on it then fails and stops.
// SAFETY: the exported name is the one the Java virtual machine looks up for
// `org.kitsu3ds.app.Native.sessionSurface`; nothing else in the process defines it.
#[unsafe(no_mangle)]
pub extern "system" fn Java_org_kitsu3ds_app_Native_sessionSurface<'local>(
    env: JNIEnv<'local>,
    _this: JObject<'local>,
    id: jlong,
    screen: jint,
    surface: JObject<'local>,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let window = if surface.is_null() {
            None
        } else {
            // SAFETY: `env` is this thread's JNI environment and `surface` a live local
            // reference, both handed to this function by the virtual machine for the duration
            // of the call; Kotlin declares the parameter as `android.view.Surface`.
            let window = unsafe {
                kitsune_gl::Window::from_surface(env.get_raw().cast(), surface.as_raw().cast())
            };
            if window.is_none() {
                return;
            }
            window
        };
        if let Some(session) = session(id)
            && let Ok(session) = session.lock()
        {
            session.outputs().set(screen != 0, window);
        }
    }));
}

/// `sessionFrame(id: Long, screen: Int, pixels: ByteBuffer): Int`
///
/// Copies the latest image of a screen (0 top, 1 bottom) into the direct buffer `pixels` as
/// RGBA. Returns `width << 16 | height`, or 0 when there is no image or it does not fit.
// SAFETY: the exported name is the one the Java virtual machine looks up for
// `org.kitsu3ds.app.Native.sessionFrame`; nothing else in the process defines it.
#[unsafe(no_mangle)]
pub extern "system" fn Java_org_kitsu3ds_app_Native_sessionFrame<'local>(
    env: JNIEnv<'local>,
    _this: JObject<'local>,
    id: jlong,
    screen: jint,
    pixels: JByteBuffer<'local>,
) -> jint {
    catch_unwind(AssertUnwindSafe(|| {
        let (Ok(address), Ok(capacity)) = (
            env.get_direct_buffer_address(&pixels),
            env.get_direct_buffer_capacity(&pixels),
        ) else {
            return 0;
        };
        if address.is_null() {
            return 0;
        }
        // SAFETY: the virtual machine reports `capacity` bytes at `address` for this direct
        // buffer, which Kotlin allocated and keeps alive (and does not touch from another
        // thread) for the duration of this call; bytes have no alignment or validity
        // requirements.
        let out = unsafe { std::slice::from_raw_parts_mut(address, capacity) };
        let screen = if screen == 0 {
            Screen::Top
        } else {
            Screen::Bottom
        };
        let Some(session) = session(id) else { return 0 };
        let Ok(session) = session.lock() else {
            return 0;
        };
        match session.copy_frame(screen, out) {
            Some((width, height)) if width < 0x8000 && height < 0x1_0000 => {
                ((width << 16) | height) as jint
            }
            _ => 0,
        }
    }))
    .unwrap_or(0)
}

/// `sessionAudio(id: Long, samples: ShortArray, count: Int): Boolean`
///
/// Fills the first `count` entries of `samples` with interleaved stereo sound.
// SAFETY: the exported name is the one the Java virtual machine looks up for
// `org.kitsu3ds.app.Native.sessionAudio`; nothing else in the process defines it.
#[unsafe(no_mangle)]
pub extern "system" fn Java_org_kitsu3ds_app_Native_sessionAudio<'local>(
    env: JNIEnv<'local>,
    _this: JObject<'local>,
    id: jlong,
    samples: JShortArray<'local>,
    count: jint,
) -> jboolean {
    let done = catch_unwind(AssertUnwindSafe(|| {
        let count = usize::try_from(count).unwrap_or(0).min(1 << 16);
        let mut mixed = vec![0i16; count];
        let Some(session) = session(id) else {
            return false;
        };
        match session.lock() {
            Ok(session) => session.render_audio(&mut mixed),
            Err(_) => return false,
        }
        env.set_short_array_region(&samples, 0, &mixed).is_ok()
    }))
    .unwrap_or(false);
    jboolean::from(done)
}

/// `sessionCommand(id: Long, command: Int, argument: String)`
///
/// 0 pause, 1 resume, 2 speed (argument: "1".."4"), 3 save the state to the file `argument`,
/// 4 load the state in the file `argument`, 5 answer the system's keyboard with the text
/// `argument`, 6 give the keyboard up, 7 run the cheats listed in `argument` (none if empty).
// SAFETY: the exported name is the one the Java virtual machine looks up for
// `org.kitsu3ds.app.Native.sessionCommand`; nothing else in the process defines it.
#[unsafe(no_mangle)]
pub extern "system" fn Java_org_kitsu3ds_app_Native_sessionCommand<'local>(
    mut env: JNIEnv<'local>,
    _this: JObject<'local>,
    id: jlong,
    command: jint,
    argument: JString<'local>,
) {
    let argument = text(&mut env, &argument);
    let _ = catch_unwind(|| {
        let Some(session) = session(id) else { return };
        let Ok(session) = session.lock() else { return };
        match command {
            0 => session.set_paused(true),
            1 => session.set_paused(false),
            2 => session.set_speed(argument.parse().unwrap_or(1)),
            3 => session.save_state(std::path::Path::new(&argument)),
            4 => session.load_state(std::path::Path::new(&argument)),
            5 => session.answer_keyboard(Some(argument)),
            6 => session.answer_keyboard(None),
            7 => session.set_cheats(&argument),
            _ => {}
        }
    });
}

/// `sessionStatus(id: Long): String`
///
/// JSON: `{"running":bool,"stopped":string|null,"speed":number,"frame":number,
/// "renderer":string,"notice":string|null,"preparing":[done,total]|null,
/// "reading":[done,total]|null,"keyboard":{"hint":string,"initial":string,"most":number,
/// "digits":bool,"lines":bool,"cancel":bool,"empty":bool}|null}`.
// SAFETY: the exported name is the one the Java virtual machine looks up for
// `org.kitsu3ds.app.Native.sessionStatus`; nothing else in the process defines it.
#[unsafe(no_mangle)]
pub extern "system" fn Java_org_kitsu3ds_app_Native_sessionStatus<'local>(
    mut env: JNIEnv<'local>,
    _this: JObject<'local>,
    id: jlong,
) -> jstring {
    let result = catch_unwind(|| {
        let status = session(id).and_then(|s| {
            s.lock()
                .ok()
                .map(|s| (s.status(), s.keyboard_request()))
        });
        let optional = |s: &Option<String>| s.as_deref().map_or("null".to_string(), json_string);
        let pair = |p: Option<(usize, usize)>| {
            p.map_or("null".to_string(), |(done, total)| format!("[{done},{total}]"))
        };
        match status {
            Some((s, keyboard)) => format!(
                "{{\"running\":{},\"stopped\":{},\"speed\":{:.3},\"frame\":{},\"renderer\":{},\"notice\":{},\"preparing\":{},\"reading\":{},\"keyboard\":{}}}",
                s.stopped.is_none(),
                optional(&s.stopped),
                s.speed,
                s.frame,
                json_string(&s.renderer),
                optional(&s.notice),
                pair(s.preparing),
                pair(s.reading),
                keyboard.map_or("null".to_string(), |k| format!(
                    "{{\"hint\":{},\"initial\":{},\"most\":{},\"digits\":{},\"lines\":{},\"cancel\":{},\"empty\":{}}}",
                    json_string(&k.hint),
                    json_string(&k.initial),
                    k.most,
                    k.digits,
                    k.lines,
                    k.may_cancel,
                    k.may_be_empty
                ))
            ),
            None => "{\"running\":false,\"stopped\":\"no such session\",\"speed\":0,\"frame\":0,\"renderer\":\"\",\"notice\":null}".to_string(),
        }
    })
    .unwrap_or_default();
    java_string(&mut env, &result)
}

/// `sessionWork(id: Long): Long`
///
/// The emulation thread's number in the high half and, in the low half, the longest a frame's
/// work has taken in microseconds since the last call (0 if none ran). The app passes both to
/// the system's performance hints.
// SAFETY: the exported name is the one the Java virtual machine looks up for
// `org.kitsu3ds.app.Native.sessionWork`; nothing else in the process defines it.
#[unsafe(no_mangle)]
pub extern "system" fn Java_org_kitsu3ds_app_Native_sessionWork<'local>(
    _env: JNIEnv<'local>,
    _this: JObject<'local>,
    id: jlong,
) -> jlong {
    catch_unwind(|| {
        let (thread, work) = session(id)
            .and_then(|s| s.lock().ok().map(|s| s.take_work()))
            .unwrap_or((0, 0));
        (jlong::from(thread) << 32) | jlong::from(work)
    })
    .unwrap_or(0)
}

/// `sessionStop(id: Long)`
///
/// Stops a session and frees it. The game's own save data is already on disk; nothing else is
/// kept.
// SAFETY: the exported name is the one the Java virtual machine looks up for
// `org.kitsu3ds.app.Native.sessionStop`; nothing else in the process defines it.
#[unsafe(no_mangle)]
pub extern "system" fn Java_org_kitsu3ds_app_Native_sessionStop<'local>(
    _env: JNIEnv<'local>,
    _this: JObject<'local>,
    id: jlong,
) {
    let _ = catch_unwind(|| {
        let removed = sessions().lock().ok().and_then(|mut t| t.remove(&id));
        if let Some(session) = removed
            && let Ok(mut session) = session.lock()
        {
            session.stop();
        }
    });
}
