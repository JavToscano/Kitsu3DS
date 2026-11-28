use crate::testprograms::*;
use crate::{Cpu, FlatMemory, Memory, StepEvent, decode};

fn run(words: &[u32]) -> (Cpu, FlatMemory, u32) {
    let mut mem = FlatMemory::new(0x1000);
    mem.load_words(0x400, words).unwrap();
    let mut cpu = Cpu::new(0x400);
    for _ in 0..10_000 {
        if let StepEvent::Svc(n) = cpu.step(&mut mem).unwrap() {
            return (cpu, mem, n);
        }
    }
    panic!("program did not finish");
}

#[test]
fn sum_loop() {
    let (cpu, _, svc) = run(SUM_LOOP);
    assert_eq!(svc, 1);
    assert_eq!(cpu.regs[0], 55);
    assert!(cpu.z, "SUBS reached zero");
}

#[test]
fn shifts() {
    let (c, _, _) = run(SHIFTS);
    assert_eq!(c.regs[1], 0xFF00);
    assert_eq!(c.regs[2], 0xFFFF);
    assert_eq!(c.regs[3], 0x0FFF);
    assert_eq!(c.regs[4], 0xFFFF_FFFF);
    assert_eq!(c.regs[5], 0xFFFF_FFFF);
    assert_eq!(c.regs[6], 0xFF00_00FF);
    assert_eq!(c.regs[9], 16);
}

#[test]
fn memory_access_and_addressing_modes() {
    let (c, m, _) = run(MEMORY);
    assert_eq!(c.regs[2], 0x12);
    assert_eq!(c.regs[3], 0x12);
    assert_eq!(c.regs[7], 0x1234);
    assert_eq!(c.regs[10], 0xFFFF_FF80, "LDRSB sign-extends");
    assert_eq!(m.read_u16(0x10C).unwrap(), 0x1234);
    // `ldr r4,[r0,#8]!` pre-indexes with writeback; `ldr r5,[r0],#4` post-indexes.
    assert_eq!(c.regs[4], 0);
    assert_eq!(c.regs[0], 0x100 + 8 + 4);
}

#[test]
fn push_pop() {
    let (c, m, _) = run(STACK);
    assert_eq!(c.regs[13], 0x200);
    assert_eq!((c.regs[4], c.regs[5]), (4, 5));
    // Lowest register at the lowest address, below the original sp.
    assert_eq!(m.read_u32(0x200 - 12).unwrap(), 4);
    assert_eq!(m.read_u32(0x200 - 8).unwrap(), 5);
}

#[test]
fn call_and_return() {
    // The assembler left a relocation placeholder in the `bl func` word; patch in the resolved
    // branch to `func` (the instruction two words ahead: offset 0 relative to pc+8).
    let mut program = CALL.to_vec();
    program[0] = 0xEB00_0000;
    let (c, _, svc) = run(&program);
    assert_eq!(svc, 2);
    assert_eq!(c.regs[0], 7);
    assert_eq!(
        c.regs[14], 0x404,
        "BL stores the address of the next instruction"
    );
    assert_eq!(c.regs[15], 0x408);
}

#[test]
fn multiplies() {
    let (c, _, _) = run(MULTIPLY);
    assert_eq!(c.regs[2], 42);
    assert_eq!(c.regs[3], 84);
    assert_eq!(
        (c.regs[6], c.regs[7]),
        (0xFFFF_FFFE, 1),
        "UMULL 0xffffffff*2"
    );
    assert_eq!(
        (c.regs[8], c.regs[9]),
        (0xFFFF_FFFE, 0xFFFF_FFFF),
        "SMULL -1*2"
    );
}

#[test]
fn conditional_execution() {
    let (c, _, _) = run(CONDITIONS);
    assert_eq!(c.regs[1], 1, "EQ taken, NE skipped");
    assert_eq!(c.regs[2], 1, "5 < 6 so LT taken");
}

#[test]
fn carry_and_overflow_flags() {
    let (c, _, _) = run(FLAGS);
    assert_eq!(c.regs[1], 0);
    assert_eq!(c.regs[3], 1, "ADC consumed the carry from ADDS");
    assert_eq!(c.regs[5], 0x8000_0000);
    assert!(
        c.v && c.n && !c.z && !c.c,
        "0x7fffffff + 1 overflows signed"
    );
}

#[test]
fn clz() {
    let (c, _, _) = run(CLZ);
    assert_eq!(c.regs[1], 27);
}

#[test]
fn undecodable_words_are_reported_not_guessed() {
    use kitsune_errors::ErrorKind;
    for w in [0xEE00_0A10u32, 0xF57F_F05F, 0xE7F0_00F0 | 0x10] {
        assert_eq!(
            decode(w).unwrap_err().kind(),
            ErrorKind::UnsupportedInstruction,
            "{w:#x}"
        );
    }
}

#[test]
fn faults_and_thumb_are_errors() {
    use kitsune_errors::ErrorKind;
    let mut mem = FlatMemory::new(16);
    let mut cpu = Cpu::new(0x1000);
    assert_eq!(
        cpu.step(&mut mem).unwrap_err().kind(),
        ErrorKind::InvalidMemoryAccess
    );
    cpu.regs[15] = 0;
    cpu.thumb = true;
    assert_eq!(
        cpu.step(&mut mem).unwrap_err().kind(),
        ErrorKind::UnsupportedInstruction
    );
}

#[test]
fn decoder_never_panics_on_any_word_sample() {
    let mut x: u64 = 0x1234_5678_9ABC_DEF1;
    for _ in 0..200_000 {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        let _ = decode(x as u32);
    }
}
