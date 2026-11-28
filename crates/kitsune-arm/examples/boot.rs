//! Exploration tool: maps a decrypted dump's executable like the 3DS loader would and runs the
//! interpreter until the first supervisor call or error. This is NOT a kernel: with
//! `--fake-svc` every SVC just returns 0 so you can see how far the code gets.
//!
//! Usage: `boot <dump.3ds> [--max-steps N] [--fake-svc]`

use kitsune_arm::{Cpu, StepEvent};
#[path = "../tests/common/mod.rs"]
mod common;

use common::{Process, STACK_TOP, TLS_BASE, load_process};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let path = args
        .get(1)
        .expect("usage: boot <dump.3ds> [--max-steps N] [--fake-svc]");
    let fake_svc = args.iter().any(|a| a == "--fake-svc");
    let max_steps: u64 = args
        .iter()
        .position(|a| a == "--max-steps")
        .and_then(|i| args.get(i + 1))
        .and_then(|v| v.parse().ok())
        .unwrap_or(50_000_000);

    let Process {
        name,
        program_id,
        entry,
        mut memory,
        ..
    } = load_process(std::path::Path::new(path));
    let mem = &mut memory;
    println!("{name} ({program_id:016x})");
    for r in mem.regions() {
        println!(
            "  {:#010x}-{:#010x} {}",
            r.start,
            r.start as u64 + r.size,
            r.perm
        );
    }

    let mut cpu = Cpu::new(entry);
    cpu.regs[13] = STACK_TOP;
    cpu.tls = TLS_BASE;
    let mut recent = std::collections::VecDeque::new();
    let mut svcs = 0u32;
    for step in 0..max_steps {
        recent.push_back(cpu.regs[15]);
        if recent.len() > 6 {
            recent.pop_front();
        }
        match cpu.step(mem) {
            Ok(StepEvent::Executed) => {}
            Ok(StepEvent::Svc(n)) => {
                svcs += 1;
                println!(
                    "step {step}: svc {n:#04x} at {:#010x}  r0={:#x} r1={:#x} r2={:#x} r3={:#x}",
                    cpu.regs[15].wrapping_sub(4),
                    cpu.regs[0],
                    cpu.regs[1],
                    cpu.regs[2],
                    cpu.regs[3]
                );
                if !fake_svc || svcs >= 200 {
                    break;
                }
                cpu.regs[0] = 0;
            }
            Err(e) => {
                println!("step {step}: STOPPED: {e}");
                println!("  recent pcs: {:x?}", recent);
                println!("  regs: {:x?}", cpu.regs);
                return;
            }
        }
        if step + 1 == max_steps {
            println!(
                "reached the step limit ({max_steps}) at pc={:#010x}",
                cpu.regs[15]
            );
        }
    }
    println!(
        "final pc={:#010x} sp={:#010x} lr={:#010x}",
        cpu.regs[15], cpu.regs[13], cpu.regs[14]
    );
}
