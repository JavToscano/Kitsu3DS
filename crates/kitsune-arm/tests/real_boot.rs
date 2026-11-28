//! Runs the real executable of a decrypted dump kept privately in `tests/local/` (git-ignored).
//! Skipped (with a message) when no dump exists; a pass without the dump proves nothing.
//!
//! The expected step count is a golden value recorded from this implementation. It has not been
//! checked against hardware or another emulator; it detects unintended behaviour drift.

mod common;

use common::{Process, STACK_TOP, TLS_BASE, load_process};
use kitsune_arm::{Cpu, StepEvent};
use std::path::PathBuf;

fn local_dump() -> Option<PathBuf> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/local");
    std::fs::read_dir(dir)
        .ok()?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|e| e == "3ds"))
}

#[test]
fn real_startup_runs_to_the_first_supervisor_call() {
    let Some(path) = local_dump() else {
        eprintln!("SKIPPED: no .3ds in tests/local/");
        return;
    };
    let Process {
        entry,
        mut memory,
        program_id,
        ..
    } = load_process(&path);
    if program_id != 0x0004_0000_0011_C400 {
        eprintln!("SKIPPED: golden values are for Pokemon Omega Ruby (USA)");
        return;
    }
    let mut cpu = Cpu::new(entry);
    cpu.regs[13] = STACK_TOP;
    cpu.tls = TLS_BASE;
    for step in 0..1_000_000u64 {
        match cpu
            .step(&mut memory)
            .unwrap_or_else(|e| panic!("step {step}: {e}"))
        {
            StepEvent::Executed => {}
            StepEvent::Svc(n) => {
                assert_eq!(n, 0x21, "CreateAddressArbiter is the first call");
                assert_eq!(step, 389_466, "instruction count before the first svc");
                assert_eq!(cpu.regs[15], 0x0010_E254);
                return;
            }
        }
    }
    panic!("no supervisor call within the step budget");
}
