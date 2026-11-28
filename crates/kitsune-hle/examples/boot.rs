//! Runs a decrypted dump's executable on the interpreter with this kernel until the process
//! exits, breaks, hits an unsupported SVC or instruction, deadlocks, or the step limit is reached.
//!
//! Usage: `boot <dump.3ds> [--max-steps N] [--trace-svcs]`

#[path = "../../kitsune-arm/tests/common/mod.rs"]
mod common;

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
    let rom = Some(RomImage::new(
        source.clone(),
        romfs.level3_offset,
        romfs.level3_size,
    ));
    let mut kernel = Kernel::new(KernelConfig::old3ds(system_mode).expect("system mode"));
    kernel.trace_svcs = args.iter().any(|a| a == "--trace-svcs");
    kitsune_hle::register_all(&mut kernel, rom);
    kernel.install(&mut memory).unwrap();
    kernel
        .create_main_thread(&mut memory, entry, STACK_TOP, priority)
        .unwrap();

    println!(
        "{name} ({program_id:016x}), system mode {system_mode}, main thread priority {priority:#x}"
    );
    let stop = match kernel.run(&mut memory, max_steps) {
        Ok(RunOutcome::ProcessExit) => "process exited".to_string(),
        Ok(RunOutcome::Break(r)) => format!("Break({r})"),
        Ok(RunOutcome::StepLimit) => format!("step limit ({max_steps}) reached"),
        Err(e) => format!("stopped: {e}"),
    };
    println!("{stop}");
    println!("open handles: {}", kernel.handles.len());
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
            KernelEvent::ThreadSwitch { from, to } => println!("  switch {from} -> {to}"),
        }
    }
}
