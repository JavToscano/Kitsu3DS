//! Real-time desktop frontend for development: opens a window, runs the kernel one 60 Hz frame at
//! a time on its own thread, plays its sound and feeds the HID service from the host keyboard and
//! mouse.
//!
//! Usage: `play <dump.3ds> [--shared-font <file>] [--state <file>] [--load-state] [--save <file>]
//! [--sharp] [--gl [scale]]`
//!
//! The window shows the screens at twice their size, smoothed (bilinear). `--sharp` repeats each
//! pixel instead.
//!
//! `--gl [scale]` renders 3D with OpenGL instead of in software, at `scale` times the console's
//! resolution (2 by default, up to 4); the window then shows the screens at that size as they
//! were rendered.
//!
//! `--save` names the file the game's own save data is kept in (default `tests/local/kitsu.sav`;
//! game data, so it must stay out of the repository): saving in the game writes it, and the next
//! start without `--load-state` finds the saved game.
//!
//! `--state` names the snapshot file used by F5/F9 (default `tests/local/kitsu.state`; it holds the
//! game's memory, so it must stay out of the repository). `--load-state` resumes from it at start.
//!
//! `--window-shot <file>` writes what the window shows to that PNG once, some five seconds in (a
//! debugging aid for checking the presentation without looking at the screen; it holds game
//! images, so keep it out of the repository).
//!
//! Controls:
//!   Arrows        D-pad
//!   Z / X / C / V A / B / X / Y
//!   Enter         Start
//!   Backspace     Select
//!   Q / E         L / R
//!   Left mouse    touch on the bottom screen (lower half of the window)
//!   F5 / F9       save / load the snapshot
//!   Escape        quit

#[path = "../../kitsune-arm/tests/common/mod.rs"]
mod common;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::{Process, STACK_TOP, load_process};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use kitsune_formats::SeekSource;
use kitsune_formats::ncch::Ncch;
use kitsune_formats::ncsd::Ncsd;
use kitsune_hle::RomImage;
use kitsune_hle::audio::{Playback, SharedAudio};
use kitsune_hle::gsp::{SharedFrames, TICKS_PER_FRAME};
use kitsune_hle::hid::{InputScript, button};
use kitsune_kernel::{Kernel, KernelConfig, RunOutcome, ThreadState, Wait};
use minifb::{Key, KeyRepeat, MouseButton, MouseMode, Scale, Window, WindowOptions};

/// Window width: the top screen is 400 wide.
const WIDTH: usize = 400;
/// Left edge of the 320-wide bottom screen, centred under the top one.
const BOTTOM_X: usize = (WIDTH - 320) / 2;
/// Window height: the two 240-pixel screens stacked.
const HEIGHT: usize = 480;

/// What the window thread tells the emulation thread.
#[derive(Default)]
struct Control {
    /// Buttons held.
    pad: u32,
    /// Touch on the bottom screen, if any.
    touch: Option<(u16, u16)>,
    /// A snapshot was requested (F5) / should be loaded (F9).
    save: bool,
    load: bool,
    /// The window is gone.
    quit: bool,
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 2 {
        println!(
            "usage: play <dump.3ds> [--shared-font <file>] [--state <file>] [--load-state] [--save <file>] [--sharp] [--gl [scale]]"
        );
        return;
    }
    let frames_sink: SharedFrames = SharedFrames::default();
    let audio_sink = SharedAudio::default();
    let control = Arc::new(Mutex::new(Control::default()));
    let stopped = Arc::new(AtomicBool::new(false));

    // The emulation runs on its own thread at the console's pace: presenting a window frame
    // waits for the display, which would otherwise stretch every slow frame to the next refresh.
    let emulation = {
        let (frames_sink, audio_sink) = (frames_sink.clone(), audio_sink.clone());
        let (control, stopped) = (control.clone(), stopped.clone());
        std::thread::spawn(move || {
            emulate(&args, &frames_sink, audio_sink, &control);
            stopped.store(true, Ordering::Relaxed);
        })
    };

    // Kept alive for the whole run: dropping the stream stops the sound.
    let _audio_stream = match open_speaker(audio_sink) {
        Ok(stream) => Some(stream),
        Err(e) => {
            println!("no sound: {e}");
            None
        }
    };

    // Smoothed, the window is given an image already doubled; sharp, the window doubles it itself
    // by repeating pixels. `zoom` is how many window-buffer pixels one screen pixel takes.
    let sharp = std::env::args().any(|a| a == "--sharp");
    // With OpenGL above the console's resolution the screens arrive already enlarged.
    let gl_zoom = gl_scale(&std::env::args().collect::<Vec<_>>()).filter(|&s| s > 1);
    let zoom = gl_zoom.unwrap_or(if sharp { 1 } else { 2 });
    let mut window = Window::new(
        "Kitsu3DS (dev)",
        WIDTH * zoom,
        HEIGHT * zoom,
        WindowOptions {
            scale: if sharp && gl_zoom.is_none() {
                Scale::X2
            } else {
                Scale::X1
            },
            resize: false,
            ..WindowOptions::default()
        },
    )
    .expect("cannot open a window");
    window.set_target_fps(60);
    let mut buffer = vec![0u32; WIDTH * HEIGHT];
    let mut shown = vec![0u32; WIDTH * HEIGHT * zoom * zoom];
    let window_shot = std::env::args()
        .position(|a| a == "--window-shot")
        .and_then(|i| std::env::args().nth(i + 1));
    let mut presented_frames = 0u32;

    while window.is_open() && !window.is_key_down(Key::Escape) && !stopped.load(Ordering::Relaxed) {
        // Host keyboard -> 3DS pad (held state, so holding A/B fast-forwards dialogue).
        let k = |key| window.is_key_down(key);
        let mut pad = 0u32;
        pad |= (k(Key::Up) as u32) * button::UP;
        pad |= (k(Key::Down) as u32) * button::DOWN;
        pad |= (k(Key::Left) as u32) * button::LEFT;
        pad |= (k(Key::Right) as u32) * button::RIGHT;
        pad |= (k(Key::Z) as u32) * button::A;
        pad |= (k(Key::X) as u32) * button::B;
        pad |= (k(Key::C) as u32) * button::X;
        pad |= (k(Key::V) as u32) * button::Y;
        pad |= (k(Key::Enter) as u32) * button::START;
        pad |= (k(Key::Backspace) as u32) * button::SELECT;
        pad |= (k(Key::Q) as u32) * button::L;
        pad |= (k(Key::E) as u32) * button::R;

        // Mouse on the lower half -> a touch on the 320x240 bottom screen. `get_mouse_pos`
        // already returns buffer coordinates (it divides out the presentation scale).
        let touch = window
            .get_mouse_pos(MouseMode::Discard)
            .and_then(|(mx, my)| {
                let (mx, my) = (mx as i32 / zoom as i32, my as i32 / zoom as i32);
                let bottom_top = 240;
                if window.get_mouse_down(MouseButton::Left)
                    && (bottom_top..HEIGHT as i32).contains(&my)
                    && (BOTTOM_X as i32..BOTTOM_X as i32 + 320).contains(&mx)
                {
                    Some(((mx - BOTTOM_X as i32) as u16, (my - bottom_top) as u16))
                } else {
                    None
                }
            });
        if let Ok(mut c) = control.lock() {
            c.pad = pad;
            c.touch = touch;
            c.save |= window.is_key_pressed(Key::F5, KeyRepeat::No);
            c.load |= window.is_key_pressed(Key::F9, KeyRepeat::No);
        }

        // Present the latest screens (top above bottom).
        if let Ok(sink) = frames_sink.lock() {
            if let Some(zoom) = gl_zoom {
                if let Some(top) = &sink.top {
                    blit_zoomed(&mut shown, top, 0, 0, 400, zoom);
                }
                if let Some(bottom) = &sink.bottom {
                    blit_zoomed(&mut shown, bottom, BOTTOM_X, 240, 320, zoom);
                }
            } else {
                if let Some(top) = &sink.top {
                    blit(&mut buffer, top, 0, 0);
                }
                if let Some(bottom) = &sink.bottom {
                    blit(&mut buffer, bottom, BOTTOM_X, 240);
                }
            }
        }
        let presented = if let Some(zoom) = gl_zoom {
            window.update_with_buffer(&shown, WIDTH * zoom, HEIGHT * zoom)
        } else if sharp {
            window.update_with_buffer(&buffer, WIDTH, HEIGHT)
        } else {
            smooth(&buffer, &mut shown);
            window.update_with_buffer(&shown, WIDTH * 2, HEIGHT * 2)
        };
        if presented.is_err() {
            break;
        }
        presented_frames += 1;
        if presented_frames == 300
            && let Some(file) = &window_shot
        {
            let (pixels, w, h) = if gl_zoom.is_some() || !sharp {
                (&shown, WIDTH * zoom.max(2), HEIGHT * zoom.max(2))
            } else {
                (&buffer, WIDTH, HEIGHT)
            };
            let rgba: Vec<u8> = pixels
                .iter()
                .flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8, 255])
                .collect();
            let png = kitsune_formats::png::encode_rgba(w as u32, h as u32, &rgba);
            match std::fs::write(file, png) {
                Ok(()) => println!("wrote the window's contents to {file}"),
                Err(e) => println!("cannot write {file}: {e}"),
            }
        }
    }
    if let Ok(mut c) = control.lock() {
        c.quit = true;
    }
    let _ = emulation.join();
}

/// Loads the title named by `args` and runs it one frame at a time, at the console's frame rate
/// when the host keeps up, until the window asks to quit or the emulation stops.
fn emulate(
    args: &[String],
    frames_sink: &SharedFrames,
    audio_sink: SharedAudio,
    control: &Mutex<Control>,
) {
    let path = &args[1];
    let Process {
        name,
        entry,
        mut memory,
        system_mode,
        priority,
        ..
    } = load_process(std::path::Path::new(path));

    let source = Arc::new(SeekSource::new(std::fs::File::open(path).unwrap()).unwrap());
    let ncsd = Ncsd::parse(&*source).unwrap();
    let ncch = Ncch::parse(&*source, ncsd.partition(0).unwrap().offset).unwrap();
    let romfs = ncch.romfs(&*source).unwrap();
    let mut rom = RomImage::new(source.clone(), romfs.level3_offset, romfs.level3_size);
    // The ExeFS icon (SMDH), which titles read back for local wireless play.
    if let Some((offset, size)) = ncch.exefs(&*source).ok().and_then(|e| e.file_range("icon")) {
        rom = rom.with_icon(offset, size);
    }
    let rom = Some(rom);

    let shared_font = args
        .iter()
        .position(|a| a == "--shared-font")
        .and_then(|i| args.get(i + 1))
        .map(|p| std::fs::read(p).expect("cannot read the shared font file"));

    let mut kernel = Kernel::new(KernelConfig::old3ds(system_mode).expect("system mode"));
    let input = Arc::new(Mutex::new(InputScript::default()));
    let save_file = args
        .iter()
        .position(|a| a == "--save")
        .and_then(|i| args.get(i + 1))
        .cloned()
        .unwrap_or_else(|| "tests/local/kitsu.sav".to_string());
    println!("The game's save data is kept in {save_file}.");
    // The OpenGL context is created here, on the thread that will draw with it.
    let renderer = gl_scale(args).and_then(|scale| match kitsune_gl::Renderer::headless(scale) {
        Ok(r) => {
            println!(
                "3D is rendered with OpenGL at {scale}x: {}",
                r.description()
            );
            Some(Box::new(r) as Box<dyn kitsune_gpu::pica::hw::Backend>)
        }
        Err(e) => {
            println!("OpenGL is not available ({e}); rendering in software.");
            None
        }
    });
    kitsune_hle::register_all_with_renderer(
        &mut kernel,
        rom,
        shared_font,
        Some(frames_sink.clone()),
        Some(input.clone()),
        Some(audio_sink),
        Some(save_file.into()),
        renderer,
        None,
    );
    kernel.install(&mut memory).unwrap();
    kernel
        .create_main_thread(&mut memory, entry, STACK_TOP, priority)
        .unwrap();

    let state_file = args
        .iter()
        .position(|a| a == "--state")
        .and_then(|i| args.get(i + 1))
        .cloned()
        .unwrap_or_else(|| "tests/local/kitsu.state".to_string());
    let mut frame: u64 = 0;
    if args.iter().any(|a| a == "--load-state") {
        load_snapshot(&state_file, &mut kernel, &mut memory, &mut frame);
    }

    println!("{name}, main thread priority {priority:#x}");
    println!("Arrows=DPad  Z/X/C/V=A/B/X/Y  Enter=Start  Backspace=Select  Q/E=L/R");
    println!("Left mouse on the lower half = touch the bottom screen. Escape quits.");
    println!("F5 saves and F9 loads the snapshot {state_file}.");

    // A normal frame runs a few million interpreter steps. A guest busy-wait would blow through
    // this budget, so returning `StepLimit` quickly and dumping the state shows which thread spins.
    let step_budget: u64 = 120_000_000;
    let frame_time = Duration::from_secs_f64(TICKS_PER_FRAME as f64 / 268_111_856.0);
    let mut deadline = Instant::now();
    // Speed report: frames run and when the count started.
    let (mut counted, mut since) = (0u32, Instant::now());

    loop {
        let (pad, touch, save, load) = {
            let Ok(mut c) = control.lock() else { return };
            if c.quit {
                return;
            }
            let taken = (c.pad, c.touch, c.save, c.load);
            (c.save, c.load) = (false, false);
            taken
        };
        if save {
            match kernel.save_state(&mut memory) {
                Ok(data) => match std::fs::write(&state_file, &data) {
                    Ok(()) => println!("saved {state_file} at frame {frame}"),
                    Err(e) => println!("cannot write {state_file}: {e}"),
                },
                Err(e) => println!("cannot take a snapshot: {e}"),
            }
        }
        if load {
            load_snapshot(&state_file, &mut kernel, &mut memory, &mut frame);
        }

        // Feed this frame's input, then run exactly one frame.
        {
            let mut script = input.lock().unwrap();
            script.presses.clear();
            script.touches.clear();
            if pad != 0 {
                script.presses.push((frame, 6, pad));
            }
            if let Some((x, y)) = touch {
                script.touches.push((frame, 6, x, y));
            }
        }
        kernel.tick_limit = Some((frame + 1) * TICKS_PER_FRAME);
        match kernel.run(&mut memory, step_budget) {
            Ok(RunOutcome::TickLimit) => {}
            Ok(outcome) => {
                println!("emulation stopped: {outcome:?}");
                dump_state(frames_sink, &kernel, &memory, frame);
                return;
            }
            Err(e) => {
                println!("emulation error: {e}");
                dump_state(frames_sink, &kernel, &memory, frame);
                return;
            }
        }
        frame += 1;

        // Snapshot the current screens and thread states every ~2 s so a stuck state can be read
        // from /tmp without any input from the person in front of the window.
        if frame.is_multiple_of(120) {
            dump_state(frames_sink, &kernel, &memory, frame);
        }
        counted += 1;
        if since.elapsed() >= Duration::from_secs(5) {
            let speed =
                f64::from(counted) * frame_time.as_secs_f64() / since.elapsed().as_secs_f64();
            if speed < 0.97 {
                println!("emulation at {:.0}% of real speed", speed * 100.0);
            }
            (counted, since) = (0, Instant::now());
        }

        // Keep the console's pace; after falling far behind, do not try to catch up.
        deadline += frame_time;
        let now = Instant::now();
        if deadline > now {
            std::thread::sleep(deadline - now);
        } else if now - deadline > Duration::from_millis(100) {
            deadline = now;
        }
    }
}

/// Opens the default output device and plays what the DSP leaves in `sink`.
fn open_speaker(sink: SharedAudio) -> Result<cpal::Stream, String> {
    let device = cpal::default_host()
        .default_output_device()
        .ok_or("no output device")?;
    let supported = device.default_output_config().map_err(|e| e.to_string())?;
    let format = supported.sample_format();
    let config: cpal::StreamConfig = supported.into();
    let stream = match format {
        cpal::SampleFormat::F32 => speaker_stream::<f32>(&device, &config, sink),
        cpal::SampleFormat::I16 => speaker_stream::<i16>(&device, &config, sink),
        cpal::SampleFormat::U16 => speaker_stream::<u16>(&device, &config, sink),
        other => return Err(format!("unsupported sample format {other:?}")),
    }?;
    stream.play().map_err(|e| e.to_string())?;
    Ok(stream)
}

/// Builds the output stream for one device sample type; [`Playback`] does the resampling and
/// follows the pace at which the emulation produces sound.
fn speaker_stream<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    sink: SharedAudio,
) -> Result<cpal::Stream, String>
where
    T: cpal::SizedSample + cpal::FromSample<f32>,
{
    let channels = usize::from(config.channels).max(1);
    let mut playback = Playback::new(config.sample_rate);
    let mut mixed: Vec<f32> = Vec::new();
    device
        .build_output_stream(
            *config,
            move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
                mixed.resize(data.len(), 0.0);
                match sink.lock() {
                    Ok(mut queue) => playback.render(&mut queue, &mut mixed, channels),
                    Err(_) => mixed.fill(0.0),
                }
                for (out, value) in data.iter_mut().zip(&mixed) {
                    *out = T::from_sample(*value);
                }
            },
            |e| eprintln!("audio output error: {e}"),
            None,
        )
        .map_err(|e| e.to_string())
}

/// Loads the snapshot in `file` and moves the frame counter to it. A snapshot that cannot be read
/// or decoded leaves the emulation unusable, so that ends the program.
fn load_snapshot(
    file: &str,
    kernel: &mut Kernel,
    memory: &mut kitsune_memory::AddressSpace,
    frame: &mut u64,
) {
    let data = match std::fs::read(file) {
        Ok(data) => data,
        Err(e) => {
            println!("cannot read {file}: {e}");
            return;
        }
    };
    if let Err(e) = kernel.load_state(memory, &data) {
        println!("cannot load {file}: {e}");
        std::process::exit(1);
    }
    *frame = kernel.ticks() / TICKS_PER_FRAME;
    println!("loaded {file} at frame {frame}");
}

/// Writes the latest screens and the kernel's thread states to `/tmp/kitsu-*` (debugging aid).
fn dump_state(
    frames_sink: &SharedFrames,
    kernel: &Kernel,
    memory: &kitsune_memory::AddressSpace,
    frame: u64,
) {
    let mut text = format!("frame {frame}\n");
    if let Ok(sink) = frames_sink.lock() {
        if let Some(top) = &sink.top {
            let png =
                kitsune_formats::png::encode_rgba(top.width as u32, top.height as u32, &top.rgba);
            let _ = std::fs::write("/tmp/kitsu-top.png", png);
        }
        if let Some(bottom) = &sink.bottom {
            let png = kitsune_formats::png::encode_rgba(
                bottom.width as u32,
                bottom.height as u32,
                &bottom.rgba,
            );
            let _ = std::fs::write("/tmp/kitsu-bottom.png", png);
        }
        text.push_str(&format!("captures {}\n", sink.captures));
        text.push_str(&format!(
            "gpu lists {} draws {} fragments {}\n",
            sink.gpu.lists, sink.gpu.draws, sink.gpu.fragments
        ));
        for note in sink.gpu_notes.iter().rev().take(8) {
            text.push_str(&format!("note {note}\n"));
        }
    }
    for t in &kernel.threads {
        let state = match &t.state {
            ThreadState::Ready => "ready".to_string(),
            ThreadState::Exited => continue,
            ThreadState::Waiting(w) => match w {
                Wait::Sync { objects, all, .. } => {
                    let objs: Vec<String> = objects
                        .iter()
                        .map(|&id| format!("{id}:{:?}", kernel.handles.object(id)))
                        .collect();
                    format!("Sync all={all} [{}]", objs.join(", "))
                }
                Wait::Arbiter { addr, .. } => format!("Arbiter {addr:#010x}"),
                other => format!("{other:?}"),
            },
        };
        let sp = t.cpu.regs[13];
        let lr = t.cpu.regs[14];
        let stack: Vec<u32> = (0..8)
            .map(|i| kitsune_memory::Memory::read_u32(memory, sp.wrapping_add(i * 4)).unwrap_or(0))
            .collect();
        text.push_str(&format!(
            "thread {} prio {:#x} pc={:#010x} lr={:#010x} sp={:#010x} stack={:x?} {} {state}\n",
            t.id,
            t.priority,
            t.cpu.regs[15],
            lr,
            sp,
            stack,
            if t.cpu.thumb { "thumb" } else { "arm" }
        ));
    }
    let _ = std::fs::write("/tmp/kitsu-state.txt", text);
}

/// Doubles the window buffer into `shown`, each screen on its own so that neither the other
/// screen nor the black bars beside the bottom one bleed into its edges.
fn smooth(buffer: &[u32], shown: &mut [u32]) {
    for (ox, oy, width) in [(0, 0, WIDTH), (BOTTOM_X, 240, 320)] {
        let mut screen = Vec::with_capacity(width * 240);
        for y in 0..240 {
            let row = (oy + y) * WIDTH + ox;
            screen.extend_from_slice(&buffer[row..row + width]);
        }
        let big = kitsune_gpu::screen::upscale_2x_smooth(&screen, width, 240);
        for (y, line) in big.chunks_exact(width * 2).enumerate() {
            let row = (oy * 2 + y) * WIDTH * 2 + ox * 2;
            shown[row..row + width * 2].copy_from_slice(line);
        }
    }
}

/// The scale of `--gl [scale]`, when the flag is given: 2 unless a number from 1 to 4 follows.
fn gl_scale(args: &[String]) -> Option<usize> {
    let at = args.iter().position(|a| a == "--gl")?;
    Some(
        args.get(at + 1)
            .and_then(|v| v.parse().ok())
            .unwrap_or(2)
            .clamp(1, 4),
    )
}

/// Draws a screen of `width` by 240 console pixels at console position `(ox, oy)` of a window
/// buffer that holds `zoom` pixels per console pixel. The image is copied as it is when it was
/// rendered at that size and stretched by repeating pixels otherwise (a screen the 3D renderer
/// did not draw arrives at the console's size).
fn blit_zoomed(
    shown: &mut [u32],
    image: &kitsune_gpu::screen::Image,
    ox: usize,
    oy: usize,
    width: usize,
    zoom: usize,
) {
    let (w, h) = (width * zoom, 240 * zoom);
    if image.width == 0 || image.height == 0 {
        return;
    }
    for y in 0..h {
        let sy = y * image.height / h;
        let row = (oy * zoom + y) * WIDTH * zoom + ox * zoom;
        let Some(line) = shown.get_mut(row..row + w) else {
            return;
        };
        for (x, out) in line.iter_mut().enumerate() {
            let src = (sy * image.width + x * image.width / w) * 4;
            let px = &image.rgba[src..src + 3];
            *out = (u32::from(px[0]) << 16) | (u32::from(px[1]) << 8) | u32::from(px[2]);
        }
    }
}

/// Copies an RGBA image into the top-left `(ox, oy)` of the window buffer.
fn blit(buffer: &mut [u32], image: &kitsune_gpu::screen::Image, ox: usize, oy: usize) {
    for y in 0..image.height {
        for x in 0..image.width {
            let (wx, wy) = (ox + x, oy + y);
            if wx >= WIDTH || wy >= HEIGHT {
                continue;
            }
            let src = (y * image.width + x) * 4;
            let (r, g, b) = (
                image.rgba[src] as u32,
                image.rgba[src + 1] as u32,
                image.rgba[src + 2] as u32,
            );
            buffer[wy * WIDTH + wx] = (r << 16) | (g << 8) | b;
        }
    }
}
