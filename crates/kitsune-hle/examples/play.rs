//! Real-time desktop frontend for development: opens a window, runs the kernel one 60 Hz frame at
//! a time and feeds the HID service from the host keyboard and mouse.
//!
//! Usage: `play <dump.3ds> [--shared-font <file>] [--state <file>] [--load-state]`
//!
//! `--state` names the snapshot file used by F5/F9 (default `tests/local/kitsu.state`; it holds the
//! game's memory, so it must stay out of the repository). `--load-state` resumes from it at start.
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

use std::sync::{Arc, Mutex};

use common::{Process, STACK_TOP, load_process};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use kitsune_formats::SeekSource;
use kitsune_formats::ncch::Ncch;
use kitsune_formats::ncsd::Ncsd;
use kitsune_hle::RomImage;
use kitsune_hle::audio::{SAMPLE_RATE, SharedAudio};
use kitsune_hle::gsp::{SharedFrames, TICKS_PER_FRAME};
use kitsune_hle::hid::{InputScript, button};
use kitsune_kernel::{Kernel, KernelConfig, RunOutcome, ThreadState, Wait};
use minifb::{Key, KeyRepeat, MouseButton, MouseMode, Scale, Window, WindowOptions};

/// Window width: the top screen is 400 wide.
const WIDTH: usize = 400;
/// Window height: the two 240-pixel screens stacked.
const HEIGHT: usize = 480;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let path = args
        .get(1)
        .expect("usage: play <dump.3ds> [--shared-font <file>]");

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
    let frames_sink: SharedFrames = SharedFrames::default();
    let input = Arc::new(Mutex::new(InputScript::default()));
    let audio_sink = SharedAudio::default();
    kitsune_hle::register_all_with_av(
        &mut kernel,
        rom,
        shared_font,
        Some(frames_sink.clone()),
        Some(input.clone()),
        Some(audio_sink.clone()),
    );
    // Kept alive for the whole run: dropping the stream stops the sound.
    let _audio_stream = match open_speaker(audio_sink) {
        Ok(stream) => Some(stream),
        Err(e) => {
            println!("no sound: {e}");
            None
        }
    };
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

    let mut window = Window::new(
        "Kitsu3DS (dev)",
        WIDTH,
        HEIGHT,
        WindowOptions {
            scale: Scale::X2,
            resize: false,
            ..WindowOptions::default()
        },
    )
    .expect("cannot open a window");
    window.set_target_fps(60);

    let mut buffer = vec![0u32; WIDTH * HEIGHT];
    // A normal frame runs a few million interpreter steps. A guest busy-wait would blow through
    // this budget, so returning `StepLimit` quickly and dumping the state shows which thread spins.
    let step_budget: u64 = 120_000_000;

    while window.is_open() && !window.is_key_down(Key::Escape) {
        if window.is_key_pressed(Key::F5, KeyRepeat::No) {
            match kernel.save_state(&mut memory) {
                Ok(data) => match std::fs::write(&state_file, &data) {
                    Ok(()) => println!("saved {state_file} at frame {frame}"),
                    Err(e) => println!("cannot write {state_file}: {e}"),
                },
                Err(e) => println!("cannot take a snapshot: {e}"),
            }
        }
        if window.is_key_pressed(Key::F9, KeyRepeat::No) {
            load_snapshot(&state_file, &mut kernel, &mut memory, &mut frame);
        }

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
                let (mx, my) = (mx as i32, my as i32);
                let bottom_top = 240;
                if window.get_mouse_down(MouseButton::Left)
                    && (bottom_top..HEIGHT as i32).contains(&my)
                    && (0..320).contains(&mx)
                {
                    Some((mx as u16, (my - bottom_top) as u16))
                } else {
                    None
                }
            });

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
                dump_state(&frames_sink, &kernel, &memory, frame);
                break;
            }
            Err(e) => {
                println!("emulation error: {e}");
                dump_state(&frames_sink, &kernel, &memory, frame);
                break;
            }
        }
        frame += 1;

        // Present the two screens (top above bottom).
        if let Ok(sink) = frames_sink.lock() {
            if let Some(top) = &sink.top {
                blit(&mut buffer, top, 0, 0);
            }
            if let Some(bottom) = &sink.bottom {
                blit(&mut buffer, bottom, 0, 240);
            }
        }
        if window.update_with_buffer(&buffer, WIDTH, HEIGHT).is_err() {
            break;
        }
        // Snapshot the current screens and thread states every ~2 s so a stuck state can be read
        // from /tmp without any input from the person in front of the window.
        if frame.is_multiple_of(120) {
            dump_state(&frames_sink, &kernel, &memory, frame);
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

/// Builds the output stream for one device sample type. The callback resamples the DSP's
/// 32728 Hz stereo to the device rate by linear interpolation and plays silence when the
/// emulation has not produced enough.
fn speaker_stream<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    sink: SharedAudio,
) -> Result<cpal::Stream, String>
where
    T: cpal::SizedSample + cpal::FromSample<f32>,
{
    let channels = usize::from(config.channels).max(1);
    let step = f64::from(SAMPLE_RATE) / f64::from(config.sample_rate);
    // Samples (two per frame) of backlog above which the oldest are skipped, and what is kept:
    // the emulation and the sound card run on different clocks, so the delay would only grow.
    let (high, low) = (SAMPLE_RATE as usize / 2, SAMPLE_RATE as usize / 8);
    let (mut previous, mut next, mut phase) = ([0f32; 2], [0f32; 2], 0f64);
    device
        .build_output_stream(
            *config,
            move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
                let mut queue = sink.lock().ok();
                if let Some(q) = queue.as_mut()
                    && q.len() > high
                {
                    let excess = (q.len() - low) & !1;
                    q.drain(..excess);
                }
                for frame in data.chunks_mut(channels) {
                    phase += step;
                    while phase >= 1.0 {
                        phase -= 1.0;
                        previous = next;
                        let mut pull = || {
                            queue
                                .as_mut()
                                .and_then(|q| q.pop_front())
                                .map_or(0.0, |s| f32::from(s) / 32768.0)
                        };
                        next = [pull(), pull()];
                    }
                    let t = phase as f32;
                    let left = previous[0] + (next[0] - previous[0]) * t;
                    let right = previous[1] + (next[1] - previous[1]) * t;
                    for (i, out) in frame.iter_mut().enumerate() {
                        let value = match (channels, i) {
                            (1, _) => (left + right) / 2.0,
                            (_, 0) => left,
                            (_, 1) => right,
                            _ => 0.0,
                        };
                        *out = T::from_sample(value);
                    }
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
