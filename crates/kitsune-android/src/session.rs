//! Running a port: the emulation on a thread of its own, at the console's pace, with the
//! screens, the sound and the input passed through shared state.

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use kitsune_formats::SeekSource;
use kitsune_hle::RomImage;
use kitsune_hle::apt::{KeyboardRequest, SharedKeyboard};
use kitsune_hle::audio::{Playback, SharedAudio};
use kitsune_hle::cheats::{self, Cheat};
use kitsune_hle::gsp::{SharedFrames, TICKS_PER_FRAME};
use kitsune_hle::hid::InputScript;
use kitsune_kernel::{Kernel, KernelConfig, RunOutcome};

/// The console's clock, in ticks per second.
const TICKS_PER_SECOND: f64 = 268_111_856.0;
/// Interpreter steps a frame may take before the emulation is considered stuck.
const STEP_BUDGET: u64 = 120_000_000;

/// What a session is started with.
#[derive(Debug, Clone, Default)]
pub struct Config {
    /// The port's game data (`rom.3ds`).
    pub rom: PathBuf,
    /// The console's shared font, which the user supplies; titles that draw text with it need it.
    pub shared_font: Option<PathBuf>,
    /// Where the game's own save data is kept.
    pub save_file: Option<PathBuf>,
    /// A saved state to resume from.
    pub state: Option<PathBuf>,
    /// A folder of the user's whose `romfs` holds files read in place of the game's
    /// ([`kitsune_hle::mods`]).
    pub mods: Option<PathBuf>,
    /// Internal resolution as a multiple of the console's, drawn with OpenGL; 0 draws in
    /// software at the console's resolution.
    pub scale: usize,
}

/// A screen of the console.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    /// The upper, 400 pixels wide.
    Top,
    /// The lower, touch-sensitive, 320 pixels wide.
    Bottom,
}

/// How a session is doing.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Status {
    /// Why the emulation stopped, once it has.
    pub stopped: Option<String>,
    /// Emulated time over real time during the last few seconds (1.0 is the console's pace).
    pub speed: f32,
    /// Frames run.
    pub frame: u64,
    /// How 3D is drawn, for showing to the user.
    pub renderer: String,
    /// The outcome of the last state saved or loaded, until the next one.
    pub notice: Option<String>,
    /// While the game waits for the graphics programs kept in the port to be linked again
    /// (after a new driver or a new version of the app): how many are done, and of how many.
    pub preparing: Option<(usize, usize)>,
    /// While the game waits for its files to be read for the graphics programs they foretell
    /// (once, for a port made before ports kept them): how many files are read, and of how
    /// many.
    pub reading: Option<(usize, usize)>,
    /// The emulation thread as the system numbers it (0 where it cannot be told), for telling
    /// the system which thread carries the load.
    pub thread: u32,
    /// The longest a frame's work has taken, in microseconds, since [`Session::take_work`] was
    /// last called.
    pub work: u32,
}

/// The calling thread's number in the system's own count: Linux and Android name it in the
/// link `/proc/thread-self` (`<process>/task/<thread>`). 0 anywhere else.
fn thread_number() -> u32 {
    std::fs::read_link("/proc/thread-self")
        .ok()
        .and_then(|link| link.file_name()?.to_str()?.parse().ok())
        .unwrap_or(0)
}

/// The most frames in a row whose pictures are left out when the game runs late.
const SKIP_MOST: u32 = 2;

/// What the app tells the emulation thread.
#[derive(Default)]
struct Control {
    pad: u32,
    touch: Option<(u16, u16)>,
    stick: (i16, i16),
    motion: kitsune_hle::hid::Motion,
    paused: bool,
    /// Frames to run per frame of real time (1 is normal).
    speed: u32,
    save: Option<PathBuf>,
    load: Option<PathBuf>,
    /// A new list of cheats to run from now on, until the emulation takes it.
    cheats: Option<Vec<Cheat>>,
    quit: bool,
}

/// A running port.
pub struct Session {
    control: Arc<Mutex<Control>>,
    frames: SharedFrames,
    outputs: kitsune_gl::Outputs,
    audio: SharedAudio,
    playback: Mutex<(Playback, Vec<f32>)>,
    status: Arc<Mutex<Status>>,
    keyboard: SharedKeyboard,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Session {
    /// Loads the port and starts running it. Sound is produced for a device playing
    /// `audio_rate` frames per second.
    pub fn start(config: Config, audio_rate: u32) -> Result<Self, String> {
        let control = Arc::new(Mutex::new(Control {
            speed: 1,
            ..Control::default()
        }));
        let frames = SharedFrames::default();
        let outputs = kitsune_gl::Outputs::default();
        let audio = SharedAudio::default();
        let status = Arc::new(Mutex::new(Status::default()));
        let keyboard = SharedKeyboard::default();
        let (loaded, wait) = mpsc::channel();
        let thread = {
            let (control, frames, outputs, audio, status, keyboard) = (
                control.clone(),
                frames.clone(),
                outputs.clone(),
                audio.clone(),
                status.clone(),
                keyboard.clone(),
            );
            std::thread::Builder::new()
                .name("emulation".into())
                // The interpreter and the services recurse little, but debug builds are hungry.
                .stack_size(16 << 20)
                .spawn(move || {
                    if let Ok(mut s) = status.lock() {
                        s.thread = thread_number();
                    }
                    // Everything is built here: the kernel and the OpenGL context stay on the
                    // thread that uses them.
                    let machine = match Machine::load(&config, &frames, outputs, audio, keyboard) {
                        Ok(machine) => {
                            if let Ok(mut s) = status.lock() {
                                s.renderer = machine.renderer.clone();
                            }
                            let _ = loaded.send(Ok(()));
                            machine
                        }
                        Err(e) => {
                            let _ = loaded.send(Err(e));
                            return;
                        }
                    };
                    let reason = machine.run(&control, &status);
                    if let Ok(mut s) = status.lock() {
                        s.stopped = Some(reason);
                    }
                })
                .map_err(|e| format!("cannot start the emulation thread: {e}"))?
        };
        match wait.recv() {
            Ok(Ok(())) => Ok(Self {
                control,
                frames,
                outputs,
                audio,
                playback: Mutex::new((Playback::new(audio_rate), Vec::new())),
                status,
                keyboard,
                thread: Some(thread),
            }),
            Ok(Err(e)) => Err(e),
            Err(_) => Err("the emulation thread ended while loading the game".to_string()),
        }
    }

    /// Where the app's windows for the two screens are handed to the renderer. A screen with
    /// a window is drawn on it by the graphics card; [`Session::copy_frame`] then only gets a
    /// picture of it about twice a second.
    pub fn outputs(&self) -> &kitsune_gl::Outputs {
        &self.outputs
    }

    /// Sets what the device's motion sensors read: `acceleration` in m/s² and `turning` in
    /// radians per second, along the screen's right, its top and out of it
    /// ([`kitsune_hle::hid::Motion::from_device`]).
    pub fn set_motion(&self, acceleration: [f32; 3], turning: [f32; 3]) {
        if let Ok(mut c) = self.control.lock() {
            c.motion = kitsune_hle::hid::Motion::from_device(acceleration, turning);
        }
    }

    /// Sets the buttons held (bits of [`kitsune_hle::hid::button`]) and the touch on the bottom
    /// screen, in its 320x240 pixels, and where the circle pad is pushed (each axis from
    /// -[`kitsune_hle::hid::CIRCLE_MOST`] to it, up and right positive).
    pub fn set_input(&self, pad: u32, touch: Option<(u16, u16)>, stick: (i16, i16)) {
        if let Ok(mut c) = self.control.lock() {
            c.pad = pad;
            c.stick = stick;
            c.touch = touch.map(|(x, y)| (x.min(319), y.min(239)));
        }
    }

    /// Pauses or resumes the emulation.
    pub fn set_paused(&self, paused: bool) {
        if let Ok(mut c) = self.control.lock() {
            c.paused = paused;
        }
    }

    /// Sets how many frames run per frame of real time (1 to 4).
    pub fn set_speed(&self, speed: u32) {
        if let Ok(mut c) = self.control.lock() {
            c.speed = speed.clamp(1, 4);
        }
    }

    /// Asks for the state to be saved to `file` between two frames.
    pub fn save_state(&self, file: &Path) {
        if let Ok(mut c) = self.control.lock() {
            c.save = Some(file.to_path_buf());
        }
    }

    /// Asks for the state in `file` to be loaded between two frames.
    pub fn load_state(&self, file: &Path) {
        if let Ok(mut c) = self.control.lock() {
            c.load = Some(file.to_path_buf());
        }
    }

    /// Copies the latest image of `screen` into `out` as RGBA and returns its size; `None` when
    /// there is no image yet or `out` is too small for it.
    pub fn copy_frame(&self, screen: Screen, out: &mut [u8]) -> Option<(usize, usize)> {
        let sink = self.frames.lock().ok()?;
        let image = match screen {
            Screen::Top => sink.top.as_ref(),
            Screen::Bottom => sink.bottom.as_ref(),
        }?;
        let bytes = out.get_mut(..image.rgba.len())?;
        bytes.copy_from_slice(&image.rgba);
        Some((image.width, image.height))
    }

    /// Fills `out` with interleaved stereo sound for the device.
    pub fn render_audio(&self, out: &mut [i16]) {
        let (Ok(mut playback), Ok(mut queue)) = (self.playback.lock(), self.audio.lock()) else {
            out.fill(0);
            return;
        };
        let (playback, mixed) = &mut *playback;
        mixed.resize(out.len(), 0.0);
        playback.render(&mut queue, mixed, 2);
        for (sample, value) in out.iter_mut().zip(mixed.iter()) {
            *sample = (value.clamp(-1.0, 1.0) * 32767.0) as i16;
        }
    }

    /// How the session is doing. Reading it takes the notice of the last saved or loaded state.
    pub fn status(&self) -> Status {
        match self.status.lock() {
            Ok(mut status) => {
                let now = status.clone();
                status.notice = None;
                now
            }
            Err(_) => Status {
                stopped: Some("the emulation thread panicked".to_string()),
                ..Status::default()
            },
        }
    }

    /// Sets the cheats that run once a frame from now on: `list` in the form
    /// [`kitsune_hle::cheats::parse`] reads. An empty list stops them all.
    pub fn set_cheats(&self, list: &str) {
        if let Ok(mut c) = self.control.lock() {
            c.cheats = Some(cheats::parse(list));
        }
    }

    /// What the system's keyboard is asking for, while the game waits for a text.
    pub fn keyboard_request(&self) -> Option<KeyboardRequest> {
        self.keyboard.lock().ok()?.request.clone()
    }

    /// Answers the system's keyboard: the text, or `None` for giving up. The request stays
    /// if the game does not take the answer (an empty text where one is needed).
    pub fn answer_keyboard(&self, text: Option<String>) {
        if let Ok(mut keyboard) = self.keyboard.lock()
            && keyboard.request.take().is_some()
        {
            keyboard.answer = Some(text);
        }
    }

    /// The emulation thread's number and the longest a frame's work has taken, in
    /// microseconds, since this was last called (0 if no frame ran).
    pub fn take_work(&self) -> (u32, u32) {
        self.status
            .lock()
            .map_or((0, 0), |mut s| (s.thread, std::mem::take(&mut s.work)))
    }

    /// Stops the emulation and waits for its thread.
    pub fn stop(&mut self) {
        if let Ok(mut c) = self.control.lock() {
            c.quit = true;
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.stop();
    }
}

/// The kernel, the game's memory and what feeds them.
struct Machine {
    kernel: Kernel,
    memory: kitsune_memory::AddressSpace,
    input: Arc<Mutex<InputScript>>,
    frame: u64,
    renderer: String,
    /// The renderer, until the programs kept in the port have been seen to.
    programs: Option<kitsune_gl::Shared>,
    /// The port's directory.
    port: Option<PathBuf>,
    /// The cheats that run after every frame.
    cheats: Vec<Cheat>,
}

/// What the profile and the translator had counted after the frame before
/// (`KITSUNE_HITCH_LOG`).
#[derive(Default)]
struct Hitches {
    stages: Vec<f64>,
    translating: u64,
    discarded: u64,
}

impl Hitches {
    /// Notes what the frame that just ended added to each count, and reports it if the frame
    /// took `took`, longer than the `allowed` it lasts on the console.
    fn frame(&mut self, frame: u64, took: Duration, allowed: Duration, kernel: &Kernel) {
        let profile = kitsune_gpu::pica::profile();
        let stats = kernel.translation_stats().unwrap_or_default();
        if took > allowed && self.stages.len() == profile.len() {
            let mut parts = String::new();
            for ((name, now), before) in profile.iter().zip(&self.stages) {
                if now - before >= 1.0 {
                    parts.push_str(&format!(", {name} {:.0}", now - before));
                }
            }
            let translating = (stats.translating - self.translating) / 1_000_000;
            if translating > 0 || stats.discarded != self.discarded {
                parts.push_str(&format!(
                    ", translating {translating} (discarded {})",
                    stats.discarded - self.discarded
                ));
            }
            eprintln!(
                "kitsune hitch frame {frame}: {:.0} ms{parts}",
                took.as_secs_f64() * 1e3
            );
        }
        self.stages = profile.iter().map(|&(_, ms)| ms).collect();
        (self.translating, self.discarded) = (stats.translating, stats.discarded);
    }
}

impl Machine {
    fn load(
        config: &Config,
        frames: &SharedFrames,
        outputs: kitsune_gl::Outputs,
        audio: SharedAudio,
        keyboard: SharedKeyboard,
    ) -> Result<Self, String> {
        let open = || {
            std::fs::File::open(&config.rom)
                .map_err(|e| format!("cannot open the game data: {e}"))
                .and_then(|f| SeekSource::new(f).map_err(|e| e.to_string()))
        };
        let process = crate::loader::load(&open()?)?;
        let source = Arc::new(open()?);
        let ncch = crate::loader::executable(&*source)?;
        let romfs = ncch.romfs(&*source).map_err(|e| e.to_string())?;
        let layered = config
            .mods
            .as_deref()
            .and_then(|folder| kitsune_hle::mods::Layered::over(source.clone(), &romfs, folder));
        let (mut rom, replaced) = match layered {
            Some((layered, size, count)) => {
                (RomImage::new(layered, romfs.level3_offset, size), count)
            }
            None => (
                RomImage::new(source.clone(), romfs.level3_offset, romfs.level3_size),
                0,
            ),
        };
        if let Some((offset, size)) = ncch.exefs(&*source).ok().and_then(|e| e.file_range("icon")) {
            rom = rom.with_icon(offset, size);
        }
        let shared_font = match &config.shared_font {
            Some(file) => {
                Some(std::fs::read(file).map_err(|e| format!("cannot read the shared font: {e}"))?)
            }
            None => None,
        };
        let mut kernel =
            Kernel::new(KernelConfig::old3ds(process.system_mode).map_err(|e| e.to_string())?);
        // The game's code runs translated to the host's where that exists (ADR-016);
        // `KITSUNE_INTERPRET` keeps the interpreter, to compare the two.
        if std::env::var_os("KITSUNE_INTERPRET").is_none() {
            kernel.translate_code(true);
        }
        let input = Arc::new(Mutex::new(InputScript::default()));
        let mut programs = None;
        let (backend, renderer) = match config.scale {
            0 => (None, "software".to_string()),
            scale => match kitsune_gl::Renderer::headless_with_outputs(scale, false, Some(outputs))
            {
                Ok(mut r) => {
                    // Programs linked on the graphics card stay in the port: linking one
                    // again takes the driver long enough to stop the game for a moment.
                    if let Some(port) = config.rom.parent() {
                        r.keep_programs(&port.join("programs"));
                    }
                    // And one never linked before is linked on another thread while the game
                    // goes on (`KITSUNE_LINK_HERE` keeps it on this one, to compare).
                    if std::env::var_os("KITSUNE_LINK_HERE").is_none() {
                        r.link_in_background();
                    }
                    let name = format!("OpenGL {scale}x · {}", r.description());
                    let shared = kitsune_gl::Shared::new(r);
                    programs = Some(shared.clone());
                    (
                        Some(Box::new(shared) as Box<dyn kitsune_gpu::pica::hw::Backend>),
                        name,
                    )
                }
                Err(e) => (None, format!("software (OpenGL: {e})")),
            },
        };
        kitsune_hle::register_all_with_renderer(
            &mut kernel,
            Some(rom),
            shared_font,
            Some(frames.clone()),
            Some(input.clone()),
            Some(audio),
            config.save_file.clone(),
            backend,
            Some(keyboard),
        );
        let mut memory = process.memory;
        kernel.install(&mut memory).map_err(|e| e.to_string())?;
        kernel
            .create_main_thread(
                &mut memory,
                process.entry,
                crate::loader::STACK_TOP,
                process.priority,
            )
            .map_err(|e| e.to_string())?;
        let mut machine = Self {
            kernel,
            memory,
            input,
            frame: 0,
            // Shown to the user with how 3D is drawn: that their files are being read.
            renderer: match replaced {
                0 => renderer,
                count => format!("{renderer} · {count} archivos del juego reemplazados"),
            },
            programs,
            port: config.rom.parent().map(Path::to_path_buf),
            cheats: Vec::new(),
        };
        if let Some(state) = &config.state {
            machine.load_state(state)?;
        }
        Ok(machine)
    }

    fn save_state(&mut self, file: &Path) -> Result<(), String> {
        let data = self
            .kernel
            .save_state(&mut self.memory)
            .map_err(|e| e.to_string())?;
        if let Some(parent) = file.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        // Written beside the file and renamed, so a failed write keeps the earlier state.
        let partial = file.with_extension("partial");
        std::fs::write(&partial, data).map_err(|e| e.to_string())?;
        std::fs::rename(&partial, file).map_err(|e| e.to_string())
    }

    fn load_state(&mut self, file: &Path) -> Result<(), String> {
        let data = std::fs::read(file).map_err(|e| format!("cannot read the saved state: {e}"))?;
        self.kernel
            .load_state(&mut self.memory, &data)
            .map_err(|e| format!("cannot load the saved state: {e}"))?;
        self.frame = self.kernel.ticks() / TICKS_PER_FRAME;
        Ok(())
    }

    /// Runs frames until told to quit or until the emulation stops; returns why.
    fn run(mut self, control: &Mutex<Control>, status: &Mutex<Status>) -> String {
        // Programs the game's files foretell, and those whose source the port keeps, that
        // this driver has not linked are linked before the first frame, all at once: met one
        // by one while playing, each would show late.
        if let Some(renderer) = self.programs.take() {
            let going = || control.lock().is_ok_and(|c| !c.quit);
            let started = Instant::now();
            let foretold = self.port.as_deref().and_then(|port| {
                crate::port::foretold(port, &mut |done, total| {
                    if let Ok(mut s) = status.lock() {
                        s.reading = Some((done, total));
                    }
                    going()
                })
            });
            if let Ok(mut s) = status.lock() {
                s.reading = None;
            }
            if let Some(foretold) = foretold {
                renderer.foretell(foretold.vertex, foretold.fragment);
            }
            let linked = renderer.link_kept_sources(&mut |done, total| {
                if let Ok(mut s) = status.lock() {
                    s.preparing = Some((done, total));
                }
                going()
            });
            if linked > 0 && std::env::var_os("KITSUNE_HITCH_LOG").is_some() {
                let ms = started.elapsed().as_secs_f64() * 1e3;
                eprintln!("kitsune linked {linked} kept programs again in {ms:.0} ms");
            }
            if let Ok(mut s) = status.lock() {
                s.preparing = None;
            }
        }
        let frame_time = Duration::from_secs_f64(TICKS_PER_FRAME as f64 / TICKS_PER_SECOND);
        let mut deadline = Instant::now();
        let (mut counted, mut since) = (0u32, Instant::now());
        // `KITSUNE_SPEED_LOG`: the measured speed goes to standard error every two seconds.
        let speed_log = std::env::var_os("KITSUNE_SPEED_LOG").is_some();
        // `KITSUNE_HITCH_LOG`: every frame that takes longer than it lasts on the console is
        // reported with where its time went.
        let mut hitches = std::env::var_os("KITSUNE_HITCH_LOG").map(|_| Hitches::default());
        // Frames in a row whose pictures were left out because the game was running late, and
        // how many were in the time the speed is measured over (`KITSUNE_NO_SKIP` draws all).
        let (mut hurried, mut left_out) = (0u32, 0u32);
        // The time the frames' work took over that same time, for the speed log.
        let mut worked = Duration::ZERO;
        let may_skip = std::env::var_os("KITSUNE_NO_SKIP").is_none();
        loop {
            let (pad, touch, stick, motion, paused, speed, save, load, cheats) = {
                let Ok(mut c) = control.lock() else {
                    return "the app's side of the session panicked".to_string();
                };
                if c.quit {
                    return "stopped".to_string();
                }
                (
                    c.pad,
                    c.touch,
                    c.stick,
                    c.motion,
                    c.paused,
                    c.speed.max(1),
                    c.save.take(),
                    c.load.take(),
                    c.cheats.take(),
                )
            };
            if let Some(cheats) = cheats {
                self.cheats = cheats;
            }
            let mut notice = None;
            if let Some(file) = save {
                notice = Some(match self.save_state(&file) {
                    Ok(()) => "saved".to_string(),
                    Err(e) => format!("error: {e}"),
                });
            }
            if let Some(file) = load {
                match self.load_state(&file) {
                    Ok(()) => notice = Some("loaded".to_string()),
                    // A state that fails half-way leaves the machine unusable.
                    Err(e) if e.starts_with("cannot load") => return e,
                    Err(e) => notice = Some(format!("error: {e}")),
                }
            }
            if let Some(notice) = notice
                && let Ok(mut s) = status.lock()
            {
                s.notice = Some(notice);
            }
            if paused {
                std::thread::sleep(Duration::from_millis(20));
                (deadline, counted, since) = (Instant::now(), 0, Instant::now());
                continue;
            }

            if let Ok(mut script) = self.input.lock() {
                script.presses.clear();
                script.touches.clear();
                script.sticks.clear();
                script.motion = motion;
                if stick != (0, 0) {
                    script.sticks.push((self.frame, 6, stick.0, stick.1));
                }
                if pad != 0 {
                    script.presses.push((self.frame, 6, pad));
                }
                if let Some((x, y)) = touch {
                    script.touches.push((self.frame, 6, x, y));
                }
            }
            self.kernel.tick_limit = Some((self.frame + 1) * TICKS_PER_FRAME);
            let started = Instant::now();
            // Late by more than a part of a frame: the game and its sound keep their pace,
            // and this frame's pictures are not drawn. Never more than `SKIP_MOST` in a row,
            // so the screens still move at a third of the rate at worst.
            let late = started.saturating_duration_since(deadline);
            let hurry = may_skip && late > frame_time / 4 && hurried < SKIP_MOST;
            hurried = if hurry { hurried + 1 } else { 0 };
            left_out += u32::from(hurry);
            self.kernel.hurry(hurry);
            match self.kernel.run(&mut self.memory, STEP_BUDGET) {
                Ok(RunOutcome::TickLimit) => {}
                Ok(outcome) => return format!("the game stopped: {outcome:?}"),
                Err(e) => return format!("the game stopped: {e}"),
            }
            self.frame += 1;
            for cheat in &self.cheats {
                cheats::apply(cheat, &mut self.memory, pad);
            }
            if let Some(hitches) = &mut hitches {
                hitches.frame(self.frame, started.elapsed(), frame_time, &self.kernel);
            }

            counted += 1;
            let elapsed = since.elapsed();
            if elapsed >= Duration::from_secs(2) {
                if let Ok(mut s) = status.lock() {
                    s.speed = (f64::from(counted) * frame_time.as_secs_f64()
                        / elapsed.as_secs_f64()) as f32;
                    s.frame = self.frame;
                    if speed_log {
                        eprintln!(
                            "kitsune speed {:.3} at frame {}, {left_out} of {counted} not drawn, {:.1} ms a frame",
                            s.speed,
                            self.frame,
                            worked.as_secs_f64() * 1e3 / f64::from(counted)
                        );
                    }
                }
                (counted, since, left_out, worked) = (0, Instant::now(), 0, Duration::ZERO);
            }

            // Keep the console's pace; after falling far behind, do not try to catch up.
            deadline += frame_time / speed;
            if deadline > Instant::now() {
                // Time to spare: what the renderer still has queued goes out before the wait.
                self.kernel.idle();
            }
            let now = Instant::now();
            worked += now - started;
            if let Ok(mut s) = status.lock() {
                let work = (now - started).as_micros().min(u128::from(u32::MAX)) as u32;
                s.work = s.work.max(work);
            }
            if deadline > now {
                std::thread::sleep(deadline - now);
            } else if now - deadline > Duration::from_millis(100) {
                deadline = now;
            }
        }
    }
}
