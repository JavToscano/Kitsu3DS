//! Runs a decrypted dump's executable on the interpreter with this kernel until the process
//! exits, breaks, hits an unsupported SVC or instruction, deadlocks, or the step limit is reached.
//!
//! Usage: `boot <dump.3ds> [--max-steps N] [--frames N] [--trace-svcs] [--shared-font <file> | --dummy-shared-font]`

#[path = "../../kitsune-arm/tests/common/mod.rs"]
mod common;

use kitsune_memory::Memory;
use std::sync::Arc;

use common::{Process, STACK_TOP, load_process};
use kitsune_formats::SeekSource;
use kitsune_formats::ncch::Ncch;
use kitsune_formats::ncsd::Ncsd;
use kitsune_hle::RomImage;
use kitsune_kernel::{Kernel, KernelConfig, KernelEvent, RunOutcome, ThreadState};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let path = args
        .get(1)
        .expect("usage: boot <dump.3ds> [--max-steps N] [--trace-svcs]");
    let max_steps: u64 = args
        .iter()
        .position(|a| a == "--max-steps")
        .and_then(|i| args.get(i + 1))
        .and_then(|v| v.parse().ok())
        .unwrap_or(200_000_000);

    let Process {
        name,
        program_id,
        entry,
        mut memory,
        system_mode,
        priority,
    } = load_process(std::path::Path::new(path));
    // The title's own RomFS (level-3 image), served through fs:USER's SelfNCCH archive.
    let source = Arc::new(SeekSource::new(std::fs::File::open(path).unwrap()).unwrap());
    let ncsd = Ncsd::parse(&*source).unwrap();
    let ncch = Ncch::parse(&*source, ncsd.partition(0).unwrap().offset).unwrap();
    let romfs = ncch.romfs(&*source).unwrap();
    // `--mods <folder>`: the files under its `romfs` are read in place of the game's.
    let mods = args
        .iter()
        .position(|a| a == "--mods")
        .and_then(|i| args.get(i + 1))
        .and_then(|folder| {
            kitsune_hle::mods::Layered::over(source.clone(), &romfs, std::path::Path::new(folder))
        });
    let mut rom = match mods {
        Some((layered, size, count)) => {
            println!("{count} files of the game replaced");
            RomImage::new(layered, romfs.level3_offset, size)
        }
        None => RomImage::new(source.clone(), romfs.level3_offset, romfs.level3_size),
    };
    // The ExeFS icon (SMDH), which titles read back for local wireless play.
    if let Some((offset, size)) = ncch.exefs(&*source).ok().and_then(|e| e.file_range("icon")) {
        rom = rom.with_icon(offset, size);
    }
    let rom = Some(rom);
    let mut kernel = Kernel::new(KernelConfig::old3ds(system_mode).expect("system mode"));
    // `--jit`: run the game's code translated to host code (same results, less host time).
    if args.iter().any(|a| a == "--jit") && !kernel.translate_code(true) {
        eprintln!("--jit: no translator for this host, interpreting");
    }
    // Virtual time limit in 60 Hz frames (default 120 = two seconds of game time).
    let frames: u64 = args
        .iter()
        .position(|a| a == "--frames")
        .and_then(|i| args.get(i + 1))
        .and_then(|v| v.parse().ok())
        .unwrap_or(120);
    // `--watch <hex address>` records every guest write to that address (debugging aid).
    let watched_addresses: Vec<u32> = args
        .iter()
        .enumerate()
        .filter(|(_, a)| *a == "--watch")
        .filter_map(|(i, _)| args.get(i + 1))
        .filter_map(|value| u32::from_str_radix(value.trim_start_matches("0x"), 16).ok())
        .collect();
    let watch_from = args
        .iter()
        .position(|arg| arg == "--watch-from")
        .and_then(|i| args.get(i + 1))
        .and_then(|value| value.parse::<u64>().ok());
    // `--or-u32-at <frame>:<hex address>:<hex mask>` changes guest state at a precise frame.
    let mut timed_ors: Vec<(u64, u32, u32)> = args
        .iter()
        .enumerate()
        .filter(|(_, arg)| *arg == "--or-u32-at")
        .filter_map(|(i, _)| args.get(i + 1))
        .map(|spec| {
            let parts: Vec<&str> = spec.split(':').collect();
            assert_eq!(parts.len(), 3, "expected frame:address:mask");
            (
                parts[0].parse().expect("frame"),
                u32::from_str_radix(parts[1].trim_start_matches("0x"), 16).expect("address"),
                u32::from_str_radix(parts[2].trim_start_matches("0x"), 16).expect("mask"),
            )
        })
        .collect();
    timed_ors.sort_unstable();
    if watch_from.is_none() {
        for &address in &watched_addresses {
            memory.watch(address);
        }
    }
    // `--watch-read <hex address>` logs the pc of every guest read of that address.
    for w in args
        .iter()
        .enumerate()
        .filter(|(_, a)| *a == "--watch-read")
        .filter_map(|(i, _)| args.get(i + 1))
    {
        if let Ok(addr) = u32::from_str_radix(w.trim_start_matches("0x"), 16) {
            memory.watch_reads(addr);
        }
    }
    kernel.tick_limit = Some(frames * kitsune_hle::gsp::TICKS_PER_FRAME);
    kernel.trace_svcs = args.iter().any(|a| a == "--trace-svcs");
    // `--trace-from <frame>` limits `--trace-svcs` to the time after that frame.
    kernel.trace_from_tick = args
        .iter()
        .position(|a| a == "--trace-from")
        .and_then(|i| args.get(i + 1))
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(0)
        * kitsune_hle::gsp::TICKS_PER_FRAME;
    // `--trace-pc <hex address>` records registers whenever that instruction executes.
    kernel.trace_pcs = args
        .iter()
        .enumerate()
        .filter(|(_, arg)| *arg == "--trace-pc")
        .filter_map(|(i, _)| args.get(i + 1))
        .filter_map(|value| u32::from_str_radix(value.trim_start_matches("0x"), 16).ok())
        .collect();
    kernel.trace_pc_from_tick = args
        .iter()
        .position(|arg| arg == "--trace-pc-from")
        .and_then(|i| args.get(i + 1))
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(0)
        * kitsune_hle::gsp::TICKS_PER_FRAME;
    // Optional: the system shared font image from your own console, `--shared-font <file>`.
    let mut shared_font = args
        .iter()
        .position(|a| a == "--shared-font")
        .and_then(|i| args.get(i + 1))
        .map(|p| std::fs::read(p).expect("cannot read the shared font file"));
    // Exploration only: an empty block with a "loaded" header, so the run can get past the point
    // where the font is requested. It contains no glyphs; do not read anything into what follows
    // about text rendering.
    if shared_font.is_none() && args.iter().any(|a| a == "--dummy-shared-font") {
        let mut block = vec![0u8; 0x33_2000];
        block[0..4].copy_from_slice(&2u32.to_le_bytes()); // status: loaded
        block[4..8].copy_from_slice(&1u32.to_le_bytes()); // region
        block[8..12].copy_from_slice(&(0x33_2000u32 - 0x80).to_le_bytes());
        shared_font = Some(block);
    }
    // `--screens <prefix>` writes `<prefix>-top.png` and `<prefix>-bottom.png` at the end.
    let screens_prefix = args
        .iter()
        .position(|a| a == "--screens")
        .and_then(|i| args.get(i + 1))
        .cloned();
    let frames_sink = kitsune_hle::gsp::SharedFrames::default();
    // `--press <button>@<first frame>[:<frames>]` holds a button (default 6 frames); repeatable.
    let mut script = kitsune_hle::hid::InputScript::default();
    for spec in args
        .iter()
        .enumerate()
        .filter(|(_, a)| *a == "--press")
        .filter_map(|(i, _)| args.get(i + 1))
    {
        let (name, when) = spec
            .split_once('@')
            .expect("--press <button>@<frame>[:<frames>]");
        let (start, len) = when.split_once(':').unwrap_or((when, "6"));
        script.presses.push((
            start.parse().expect("frame number"),
            len.parse().expect("frame count"),
            kitsune_hle::hid::button::from_name(name).expect("button name"),
        ));
    }
    // `--stick <x>,<y>@<first frame>[:<frames>]` pushes the circle pad (each axis -156..=156).
    for (i, _) in args.iter().enumerate().filter(|(_, a)| *a == "--stick") {
        let parsed = args.get(i + 1).and_then(|spec| {
            let (at, when) = spec.split_once('@')?;
            let (x, y) = at.split_once(',')?;
            let (start, len) = when.split_once(':').unwrap_or((when, "6"));
            Some((
                start.parse().ok()?,
                len.parse().ok()?,
                x.parse().ok()?,
                y.parse().ok()?,
            ))
        });
        script
            .sticks
            .push(parsed.expect("--stick <x>,<y>@<frame>[:<frames>]"));
    }
    // `--touch <x>,<y>@<first frame>[:<frames>]` taps the bottom screen.
    for spec in args
        .iter()
        .enumerate()
        .filter(|(_, a)| *a == "--touch")
        .filter_map(|(i, _)| args.get(i + 1))
    {
        let (xy, when) = spec
            .split_once('@')
            .expect("--touch <x>,<y>@<frame>[:<frames>]");
        let (x, y) = xy.split_once(',').expect("x,y");
        let (start, len) = when.split_once(':').unwrap_or((when, "6"));
        script.touches.push((
            start.parse().expect("frame number"),
            len.parse().expect("frame count"),
            x.parse().expect("x"),
            y.parse().expect("y"),
        ));
    }
    let input = std::sync::Arc::new(std::sync::Mutex::new(script));
    // `--wav <file>` records the audio the DSP mixes (16-bit stereo) for the whole run.
    let wav_path = args
        .iter()
        .position(|a| a == "--wav")
        .and_then(|i| args.get(i + 1))
        .cloned();
    let audio_sink = kitsune_hle::audio::SharedAudio::default();
    let mut recorded: Vec<i16> = Vec::new();
    // `--save-file <file>` keeps the game's save data in that host file (it is game data: keep
    // it out of the repository).
    let save_file = args
        .iter()
        .position(|a| a == "--save-file")
        .and_then(|i| args.get(i + 1))
        .map(std::path::PathBuf::from);
    // `--gl <scale>` renders 3D with OpenGL at that multiple of the console's resolution.
    let renderer = args
        .iter()
        .position(|a| a == "--gl")
        .map(|i| args.get(i + 1).and_then(|v| v.parse().ok()).unwrap_or(1))
        .map(|scale: usize| {
            let mut r = kitsune_gl::Renderer::headless(scale).expect("cannot start OpenGL");
            // `KITSUNE_RECORD_PROGRAMS=<folder>`: the source of every graphics program asked
            // for is written there (to compare with what `foresee` reads in the files).
            if let Some(dir) = std::env::var_os("KITSUNE_RECORD_PROGRAMS") {
                r.record_programs(std::path::Path::new(&dir));
            }
            println!("OpenGL renderer at {scale}x: {}", r.description());
            Box::new(r) as Box<dyn kitsune_gpu::pica::hw::Backend>
        });
    kitsune_hle::register_all_with_renderer(
        &mut kernel,
        rom,
        shared_font,
        screens_prefix.as_ref().map(|_| frames_sink.clone()),
        Some(input),
        wav_path.as_ref().map(|_| audio_sink.clone()),
        save_file,
        renderer,
        None,
    );
    kernel.install(&mut memory).unwrap();
    kernel
        .create_main_thread(&mut memory, entry, STACK_TOP, priority)
        .unwrap();

    println!(
        "{name} ({program_id:016x}), system mode {system_mode}, main thread priority {priority:#x}"
    );
    // `--load-state <file>` resumes from a snapshot written by `--save-state` (same ROM and
    // build). Frame numbers stay absolute: `--frames`, `--press` and the rest count from boot.
    if let Some(file) = args
        .iter()
        .position(|a| a == "--load-state")
        .and_then(|i| args.get(i + 1))
    {
        let data = std::fs::read(file).expect("cannot read the snapshot");
        kernel
            .load_state(&mut memory, &data)
            .expect("cannot load the snapshot");
        println!(
            "loaded {file} at frame {}",
            kernel.ticks() / kitsune_hle::gsp::TICKS_PER_FRAME
        );
    }
    let mut preliminary_outcome = None;
    if let Some(from) = watch_from {
        let final_limit = kernel.tick_limit;
        kernel.tick_limit = Some(from * kitsune_hle::gsp::TICKS_PER_FRAME);
        match kernel.run(&mut memory, max_steps) {
            Ok(RunOutcome::TickLimit) => {
                for address in watched_addresses {
                    memory.watch(address);
                }
                kernel.tick_limit = final_limit;
            }
            outcome => preliminary_outcome = Some(outcome),
        }
    }
    if preliminary_outcome.is_none() && !timed_ors.is_empty() {
        assert!(
            watch_from.is_none(),
            "timed writes cannot follow --watch-from"
        );
        let final_limit = kernel.tick_limit;
        for (frame, address, mask) in timed_ors {
            kernel.tick_limit = Some(frame * kitsune_hle::gsp::TICKS_PER_FRAME);
            match kernel.run(&mut memory, max_steps) {
                Ok(RunOutcome::TickLimit) => {
                    let old = Memory::read_u32(&memory, address).expect("timed OR read");
                    Memory::write_u32(&mut memory, address, old | mask).expect("timed OR write");
                    println!(
                        "timed OR: frame {frame} address {address:#010x} {old:#010x} | {mask:#010x}"
                    );
                }
                outcome => {
                    preliminary_outcome = Some(outcome);
                    break;
                }
            }
        }
        kernel.tick_limit = final_limit;
    }
    // `--profile` runs in short slices and prints where thread 1 was found (a sampling profiler).
    let mut profile: std::collections::BTreeMap<u32, u64> = std::collections::BTreeMap::new();
    // `--cover <from frame>:<frames>:<out file>` runs to `from`, then records every executed
    // address for `frames` frames and writes `address count` lines to the file.
    let cover = args
        .iter()
        .position(|a| a == "--cover")
        .and_then(|i| args.get(i + 1))
        .map(|spec| {
            let p: Vec<&str> = spec.splitn(3, ':').collect();
            (
                p[0].parse::<u64>().expect("from frame"),
                p[1].parse::<u64>().expect("frames"),
                p[2].to_string(),
            )
        });
    let mut cover_outcome = None;
    if let Some((from, count, file)) = &cover {
        let saved = kernel.tick_limit;
        kernel.tick_limit = Some(from * kitsune_hle::gsp::TICKS_PER_FRAME);
        let r = kernel.run(&mut memory, max_steps);
        if matches!(r, Ok(RunOutcome::TickLimit)) {
            kernel.set_coverage(true);
            kernel.tick_limit = Some((from + count) * kitsune_hle::gsp::TICKS_PER_FRAME);
            let r2 = kernel.run(&mut memory, max_steps);
            let cov = kernel.take_coverage();
            let mut lines: Vec<(u32, u64)> = cov.into_iter().collect();
            lines.sort();
            let text: String = lines
                .iter()
                .map(|(a, c)| format!("{a:08x} {c}\n"))
                .collect();
            std::fs::write(file, text).expect("cannot write coverage");
            println!("coverage: {} addresses written to {file}", lines.len());
            cover_outcome = Some(r2);
        } else {
            cover_outcome = Some(r);
        }
        let _ = saved;
    }
    let outcome = if let Some(outcome) = preliminary_outcome {
        outcome
    } else if let Some(o) = cover_outcome {
        o
    } else if args.iter().any(|a| a == "--profile") {
        let mut left = max_steps;
        loop {
            let slice = left.min(1009);
            let r = kernel.run(&mut memory, slice);
            // Sample every runnable thread (a blocked thread's pc says nothing about what runs).
            let from = args
                .iter()
                .position(|a| a == "--profile-from")
                .and_then(|i| args.get(i + 1))
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(0)
                * kitsune_hle::gsp::TICKS_PER_FRAME;
            for t in kernel
                .threads
                .iter()
                .filter(|t| t.state == ThreadState::Ready && kernel.ticks() >= from)
            {
                *profile.entry(t.cpu.regs[15] & !0x3).or_default() += 1;
            }
            left -= slice;
            match r {
                Ok(RunOutcome::StepLimit) if left > 0 => {}
                other => break other,
            }
        }
    } else {
        // `--snap N` saves the screens every N frames (needs `--screens <prefix>`).
        let snap: Option<u64> = args
            .iter()
            .position(|a| a == "--snap")
            .and_then(|i| args.get(i + 1))
            .and_then(|v| v.parse().ok());
        match (snap, &screens_prefix) {
            // Snapshots and/or audio: stop at every snapshot frame, and at least every half
            // second to collect what was mixed, since the sink only keeps the most recent samples.
            (snap, prefix) if (snap.is_some() && prefix.is_some()) || wav_path.is_some() => {
                let tick = kitsune_hle::gsp::TICKS_PER_FRAME;
                let end = frames * tick;
                let every = snap.filter(|_| prefix.is_some()).map(|n| n.max(1) * tick);
                let mut next_snap = every.map(|e| (kernel.ticks() / e + 1) * e);
                loop {
                    let mut next = (kernel.ticks() + 30 * tick).min(end);
                    if let Some(at) = next_snap {
                        next = next.min(at);
                    }
                    kernel.tick_limit = Some(next);
                    let r = kernel.run(&mut memory, max_steps);
                    if wav_path.is_some()
                        && let Ok(mut queue) = audio_sink.lock()
                    {
                        recorded.extend(queue.drain(..));
                    }
                    let stopped = !matches!(r, Ok(RunOutcome::TickLimit));
                    if let (Some(prefix), true) =
                        (prefix, stopped || Some(next) == next_snap || next == end)
                        && next_snap.is_some()
                        && let Ok(sink) = frames_sink.lock()
                    {
                        let at = next / tick;
                        for (name, img) in [("top", &sink.top), ("bottom", &sink.bottom)] {
                            if let Some(img) = img {
                                let png = kitsune_formats::png::encode_rgba(
                                    img.width as u32,
                                    img.height as u32,
                                    &img.rgba,
                                );
                                let _ =
                                    std::fs::write(format!("{prefix}-f{at:05}-{name}.png"), png);
                            }
                        }
                    }
                    if Some(next) == next_snap {
                        next_snap = every.map(|e| next + e);
                    }
                    if stopped || next >= end {
                        break r;
                    }
                }
            }
            _ => kernel.run(&mut memory, max_steps),
        }
    };
    if let Some(path) = &wav_path {
        let data: Vec<u8> = recorded.iter().flat_map(|s| s.to_le_bytes()).collect();
        let rate = kitsune_hle::audio::SAMPLE_RATE;
        let mut wav = Vec::with_capacity(44 + data.len());
        wav.extend(b"RIFF");
        wav.extend((36 + data.len() as u32).to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16u32.to_le_bytes());
        wav.extend(1u16.to_le_bytes()); // PCM
        wav.extend(2u16.to_le_bytes()); // channels
        wav.extend(rate.to_le_bytes());
        wav.extend((rate * 4).to_le_bytes()); // bytes per second
        wav.extend(4u16.to_le_bytes()); // bytes per stereo frame
        wav.extend(16u16.to_le_bytes()); // bits per sample
        wav.extend(b"data");
        wav.extend((data.len() as u32).to_le_bytes());
        wav.extend(data);
        std::fs::write(path, wav).expect("write wav");
        println!("wrote {path} ({} stereo frames)", recorded.len() / 2);
    }
    if !profile.is_empty() {
        let mut v: Vec<_> = profile.into_iter().collect();
        v.sort_by_key(|e| std::cmp::Reverse(e.1));
        // The whole count first, so that a share can be worked out; `KITSUNE_PROFILE_ALL`
        // lists every address instead of the forty most sampled.
        let total: u64 = v.iter().map(|e| e.1).sum();
        println!("  profile total {total}");
        let most = if std::env::var_os("KITSUNE_PROFILE_ALL").is_some() {
            usize::MAX
        } else {
            40
        };
        for (pc, n) in v.iter().take(most) {
            println!("  profile {pc:#010x} {n}");
        }
    }
    let stop = match outcome {
        Ok(RunOutcome::ProcessExit) => "process exited".to_string(),
        Ok(RunOutcome::Break(r)) => format!("Break({r})"),
        Ok(RunOutcome::TickLimit) => format!("virtual time limit reached ({} frames)", frames),
        Ok(RunOutcome::StepLimit) => format!("step limit ({max_steps}) reached"),
        Err(e) => format!("stopped: {e}"),
    };
    println!("{stop}");
    // `--save-state <file>` writes a snapshot of where the run stopped. It holds the game's
    // memory, so keep it out of the repository (`tests/local/` is ignored). `--state-hash` prints a
    // hash of the same bytes, to compare two runs.
    let save_to = args
        .iter()
        .position(|a| a == "--save-state")
        .and_then(|i| args.get(i + 1));
    if save_to.is_some() || args.iter().any(|a| a == "--state-hash") {
        let data = kernel
            .save_state(&mut memory)
            .expect("cannot take a snapshot");
        // FNV-1a, enough to tell two states apart.
        let hash = data.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, &b| {
            (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3)
        });
        println!("state hash {hash:016x} ({} bytes)", data.len());
        if let Some(t) = kernel.translation_stats() {
            eprintln!(
                "translated {} instructions in {} blocks ({} of them by the interpreter), interpreted {}; all blocks discarded {} times, {} ms translating",
                t.translated,
                t.blocks,
                t.helped,
                t.interpreted,
                t.discarded,
                t.translating / 1_000_000
            );
        }
        if let Some(file) = save_to {
            std::fs::write(file, &data).expect("cannot write the snapshot");
            println!("saved {file}");
        }
    }
    if let Some(prefix) = &screens_prefix
        && let Ok(sink) = frames_sink.lock()
    {
        println!("screens captured {} time(s)", sink.captures);
        println!("gpu: {:?}", sink.gpu);
        let stages: Vec<String> = kitsune_gpu::pica::profile()
            .iter()
            .map(|(name, ms)| format!("{name} {ms:.0}"))
            .collect();
        println!("gpu ms: {}", stages.join(", "));
        for n in sink.gpu_notes.iter() {
            println!("  gpu note: {n}");
        }
        for (name, img) in [("top", &sink.top), ("bottom", &sink.bottom)] {
            if let Some(img) = img {
                let file = format!("{prefix}-{name}.png");
                // `--scale N` enlarges the screenshots with nearest-neighbour sampling.
                let k: usize = args
                    .iter()
                    .position(|a| a == "--scale")
                    .and_then(|i| args.get(i + 1))
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(1)
                    .max(1);
                let (w, h) = (img.width * k, img.height * k);
                let mut big = Vec::with_capacity(w * h * 4);
                for y in 0..h {
                    for x in 0..w {
                        let o = ((y / k) * img.width + x / k) * 4;
                        big.extend_from_slice(&img.rgba[o..o + 4]);
                    }
                }
                let png = kitsune_formats::png::encode_rgba(w as u32, h as u32, &big);
                std::fs::write(&file, png).expect("cannot write screen PNG");
                println!("wrote {file} ({}x{})", img.width, img.height);
            }
        }
    }
    println!("open handles: {}", kernel.handles.len());
    if let Some(list) = args
        .iter()
        .position(|a| a == "--handles")
        .and_then(|i| args.get(i + 1))
    {
        for h in list
            .split(',')
            .filter_map(|h| u32::from_str_radix(h, 16).ok())
        {
            println!("  handle {h:#x}: {:?}", kernel.handles.get(h));
        }
    }
    for t in &kernel.threads {
        let state = match &t.state {
            ThreadState::Ready => "ready".to_string(),
            ThreadState::Exited => "exited".to_string(),
            ThreadState::Waiting(w) => format!("{w:?}"),
        };
        println!(
            "  thread {} prio {:#x} pc={:#010x} {} {state}",
            t.id,
            t.priority,
            t.cpu.regs[15],
            if t.cpu.thumb { "thumb" } else { "arm" }
        );
        if args.iter().any(|a| a == "--regs") {
            println!("    regs {:x?}", t.cpu.regs);
        }
    }
    // `--peek <hex address>` prints eight words of guest memory (for debugging).
    if let Some(addr) = args
        .iter()
        .position(|a| a == "--peek")
        .and_then(|i| args.get(i + 1))
        .and_then(|v| u32::from_str_radix(v.trim_start_matches("0x"), 16).ok())
    {
        let words: Vec<String> = (0..8)
            .map(|i| match memory.read_u32(addr + i * 4) {
                Ok(w) => format!("{w:08x}"),
                Err(_) => "--------".to_string(),
            })
            .collect();
        println!("  memory at {addr:#010x}: {}", words.join(" "));
        // `--peek-len <words>` prints more.
        if let Some(n) = args
            .iter()
            .position(|a| a == "--peek-len")
            .and_then(|i| args.get(i + 1))
            .and_then(|v| v.parse::<u32>().ok())
        {
            for row in 1..n.div_ceil(8) {
                let line: Vec<String> = (0..8)
                    .map(|i| match memory.read_u32(addr + row * 32 + i * 4) {
                        Ok(w) => format!("{w:08x}"),
                        Err(_) => "--------".to_string(),
                    })
                    .collect();
                println!("  memory at {:#010x}: {}", addr + row * 32, line.join(" "));
            }
        }
    }
    if args.iter().any(|a| a == "--regions") {
        for r in memory.regions() {
            println!(
                "  region {:#010x}..{:#010x} {:?}",
                r.start,
                u64::from(r.start) + r.size,
                r.perm
            );
        }
    }
    // `--find <hex value>` lists every aligned word in mapped memory holding that value.
    if let Some(value) = args
        .iter()
        .position(|a| a == "--find")
        .and_then(|i| args.get(i + 1))
        .and_then(|v| u32::from_str_radix(v.trim_start_matches("0x"), 16).ok())
    {
        for r in memory.regions() {
            let mut a = r.start;
            let end = u64::from(r.start) + r.size;
            while u64::from(a) + 4 <= end {
                if memory.read_u32(a).ok() == Some(value) {
                    println!("  found {value:#x} at {a:#010x}");
                }
                a += 4;
            }
        }
    }
    // `--dump-bytes <hex addr> <hex len> <file>` writes raw guest memory (disassembly aid).
    if let Some(i) = args.iter().position(|a| a == "--dump-bytes") {
        let addr = u32::from_str_radix(args[i + 1].trim_start_matches("0x"), 16).unwrap();
        let len = usize::from_str_radix(args[i + 2].trim_start_matches("0x"), 16).unwrap();
        let raw = memory.read_bytes(addr, len).expect("unmapped range");
        std::fs::write(&args[i + 3], raw).expect("write dump");
        println!("wrote {} ({len} bytes)", args[i + 3]);
    }
    // `--dump-tiled <hex addr> <w> <h> <format id> <file>` untiles an image from guest memory
    // (debugging aid for render targets).
    if let Some(i) = args.iter().position(|a| a == "--dump-tiled") {
        let (addr, w, h, fmt, file) = (
            u32::from_str_radix(args[i + 1].trim_start_matches("0x"), 16).unwrap(),
            args[i + 2].parse::<usize>().unwrap(),
            args[i + 3].parse::<usize>().unwrap(),
            args[i + 4].parse::<u32>().unwrap(),
            &args[i + 5],
        );
        let fmt = kitsune_gpu::PixelFormat::from_id(fmt).expect("format id");
        let bpp = fmt.bytes();
        let raw = memory
            .read_bytes(addr, w * h * bpp)
            .expect("unmapped target");
        let mut rgba = Vec::with_capacity(w * h * 4);
        for y in 0..h {
            for x in 0..w {
                let at = kitsune_gpu::format::tiled_offset(x, y, w, bpp);
                rgba.extend_from_slice(&fmt.read(&raw[at..at + bpp]));
            }
        }
        let png = kitsune_formats::png::encode_rgba(w as u32, h as u32, &rgba);
        std::fs::write(file, png).expect("cannot write dump");
        println!("wrote {file}");
    }
    for e in &kernel.events {
        match e {
            KernelEvent::UnsupportedService { name } => {
                println!("  unsupported service/port requested: {name}")
            }
            KernelEvent::UnsupportedCommand {
                service,
                header,
                params,
            } => {
                println!("  unsupported command on {service}: {header:#010x} params {params:x?}")
            }
            KernelEvent::DebugString(s) => println!("  debug: {s}"),
            KernelEvent::Svc { number, args } => println!("  svc {number:#04x} {args:x?}"),
            KernelEvent::Watch {
                tick,
                thread,
                pc,
                lr,
                stack,
                watched,
                address,
                bytes,
            } => {
                let frame = tick / kitsune_hle::gsp::TICKS_PER_FRAME;
                if bytes.is_empty() {
                    println!(
                        "  watch {watched:#010x}: frame {frame} tick {tick} thread {thread} pc={pc:#010x} read"
                    );
                } else {
                    println!(
                        "  watch {watched:#010x}: frame {frame} tick {tick} thread {thread} pc={pc:#010x} wrote {bytes:02x?} at {address:#010x} lr={lr:#x} stack={:x?}",
                        stack
                    )
                }
            }
            KernelEvent::TracePc {
                thread,
                pc,
                regs,
                stack,
            } => {
                println!(
                    "  trace-pc: thread {thread} pc={pc:#010x} regs={regs:x?} stack={stack:x?}"
                )
            }
            KernelEvent::ServiceLog { service, message } => println!("  [{service}] {message}"),
            KernelEvent::ThreadSwitch { from, to } => println!("  switch {from} -> {to}"),
        }
    }
}
