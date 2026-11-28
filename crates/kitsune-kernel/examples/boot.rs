//! Runs a decrypted dump's executable on the interpreter with this kernel, until the process
//! exits, breaks, hits an unsupported SVC or instruction, or the step limit is reached.
//!
//! Usage: `boot <dump.3ds> [--max-steps N] [--trace-svcs]`

#[path = "../../kitsune-arm/tests/common/mod.rs"]
mod common;

use common::{Process, STACK_TOP, TLS_BASE, load_process};
use kitsune_arm::{Cpu, StepEvent};
use kitsune_kernel::{Kernel, KernelConfig, KernelEvent, SvcOutcome};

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
    } = load_process(std::path::Path::new(path));
    let mut kernel = Kernel::new(KernelConfig::old3ds(system_mode).expect("system mode"));
    kernel.trace_svcs = args.iter().any(|a| a == "--trace-svcs");
    kernel.install(&mut memory).unwrap();

    println!("{name} ({program_id:016x}), system mode {system_mode}");
    let mut cpu = Cpu::new(entry);
    cpu.regs[13] = STACK_TOP;
    cpu.tls = TLS_BASE;

    let mut svcs = 0u64;
    let mut stop = String::from("step limit reached");
    for step in 0..max_steps {
        match cpu.step(&mut memory) {
            Ok(StepEvent::Executed) => {}
            Ok(StepEvent::Svc(n)) => {
                svcs += 1;
                match kernel.svc(n, &mut cpu, &mut memory) {
                    Ok(SvcOutcome::Continue) => {}
                    Ok(SvcOutcome::Exit) => {
                        stop = format!("ExitProcess at step {step}");
                        break;
                    }
                    Ok(SvcOutcome::Break(r)) => {
                        stop = format!("Break({r}) at step {step}, pc={:#010x}", cpu.regs[15]);
                        break;
                    }
                    Err(e) => {
                        stop = format!("kernel stopped at step {step}: {e}");
                        break;
                    }
                }
            }
            Err(e) => {
                stop = format!("CPU stopped at step {step}: {e}\n  regs: {:x?}", cpu.regs);
                break;
            }
        }
    }
    println!("{stop}");
    println!(
        "svcs handled: {svcs}, open handles: {}",
        kernel.handles.len()
    );
    for e in &kernel.events {
        match e {
            KernelEvent::UnsupportedService { name } => {
                println!("  unsupported service/port requested: {name}")
            }
            KernelEvent::UnsupportedCommand { service, header } => {
                println!("  unsupported command on {service}: {header:#010x}")
            }
            KernelEvent::DebugString(s) => println!("  debug: {s}"),
            KernelEvent::Svc { number, args } => println!("  svc {number:#04x} {args:x?}"),
        }
    }
}
