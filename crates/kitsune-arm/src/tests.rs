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
    for w in [0xEE00_0000u32, 0xF57F_F05F, 0xE7F0_00F0 | 0x10] {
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

#[test]
fn extend_instructions() {
    let (c, _, _) = run(EXTEND);
    assert_eq!(c.regs[0], 0x8081_FF7F);
    assert_eq!(c.regs[1], 0x7F, "SXTB of 0x7f");
    assert_eq!(c.regs[2], 0xFF, "UXTB ror 8");
    assert_eq!(c.regs[3], 0xFFFF_FFFF, "SXTB ror 8 sign-extends 0xff");
    assert_eq!(c.regs[4], 0xFFFF_FF7F, "SXTH of 0xff7f");
    assert_eq!(c.regs[5], 0x8081, "UXTH ror 16");
    assert_eq!(c.regs[7], 0x10 + 0x7F, "SXTAB adds");
    assert_eq!(c.regs[8], 0x10 + 0x8081, "UXTAH adds");
    assert_eq!(c.regs[9], 0x0081_007F, "UXTB16");
    assert_eq!(
        c.regs[10], 0xFF81_007F,
        "SXTB16 sign-extends each byte into a halfword"
    );
}

#[test]
fn byte_reversal() {
    let (c, _, _) = run(REV);
    assert_eq!(c.regs[1], 0x1234_5678);
    assert_eq!(c.regs[2], 0x5678_1234, "REV16 swaps within halfwords");
    assert_eq!(c.regs[4], 0xFFFF_8000, "REVSH sign-extends");
}

#[test]
fn pack_halfwords() {
    let (c, _, _) = run(PKH);
    assert_eq!(c.regs[2], 0x4444_2222, "PKHBT");
    assert_eq!(c.regs[3], 0x1111_3333, "PKHTB");
}

#[test]
fn saturation_sets_q() {
    let (c, _, _) = run(SATURATE);
    assert_eq!(c.regs[1], 255, "USAT clamps 300 to 8 bits");
    assert_ne!(c.regs[9] & (1 << 27), 0, "Q flag visible through MRS");
    assert!(c.q);
    assert_eq!(c.regs[4], 0xFFFF_FF9C, "SSAT keeps -100");
    assert_eq!(c.regs[6], 127, "SSAT clamps 200");
    assert_eq!(c.regs[7], 0, "USAT clamps negatives to 0");
}

#[test]
fn dsp_multiplies() {
    let (c, _, _) = run(DSP);
    assert_eq!(c.regs[2] as i32, -14, "SMULBB");
    assert_eq!(c.regs[3], 15, "SMULTT");
    assert_eq!(c.regs[4] as i32, -10, "SMULBT");
    assert_eq!(c.regs[6], 86, "SMLABB");
    assert_eq!(c.regs[7], 101, "SMLAD");
    assert_eq!(c.regs[8] as i32, -29, "SMUSD");
    assert_eq!(
        (c.regs[12], c.regs[9]),
        (0, 2),
        "UMAAL: 0xffffffff*2 + 1 + 1 = 0x2_0000_0000"
    );
    assert!(!c.q);
}

#[test]
fn exclusive_monitor() {
    let (c, m, _) = run(EXCLUSIVE);
    assert_eq!(c.regs[2], 0);
    assert_eq!(c.regs[3], 0, "first STREX succeeds");
    assert_eq!(c.regs[4], 1, "second STREX fails: monitor was cleared");
    assert_eq!(c.regs[5], 42);
    assert_eq!(c.regs[6], 1, "STREX after CLREX fails");
    assert_eq!(c.regs[7], 42);
    assert_eq!(c.regs[8], 0, "STREXB succeeds after LDREXB");
    assert_eq!(m.read_u32(0x100).unwrap(), 42);
}

#[test]
fn cp15_and_status_registers() {
    let mut mem = FlatMemory::new(0x1000);
    mem.load_words(0x400, SYSTEM).unwrap();
    let mut cpu = Cpu::new(0x400);
    cpu.tls = 0x1234_5000;
    while !matches!(cpu.step(&mut mem).unwrap(), StepEvent::Svc(_)) {}
    assert_eq!(cpu.regs[0], 0x1234_5000, "thread id register");
    assert_eq!(
        cpu.regs[3], 0xF000_0010,
        "NZCV written by MSR, user mode bits in MRS"
    );
    assert!(cpu.n && cpu.z && cpu.c && cpu.v);
}

#[test]
fn unaligned_exclusive_and_privileged_msr_are_errors() {
    use kitsune_errors::ErrorKind;
    let mut mem = FlatMemory::new(0x1000);
    // ldrex r2, [r0] with r0 = 2; msr cpsr_c, r0.
    mem.load_words(0, &[0xE190_2F9F, 0xE121_F000]).unwrap();
    let mut cpu = Cpu::new(0);
    cpu.regs[0] = 2;
    assert_eq!(
        cpu.step(&mut mem).unwrap_err().kind(),
        ErrorKind::InvalidMemoryAccess
    );
    cpu.regs[15] = 4;
    assert_eq!(
        cpu.step(&mut mem).unwrap_err().kind(),
        ErrorKind::UnsupportedInstruction
    );
}

fn f(c: &Cpu, i: usize) -> f32 {
    f32::from_bits(c.vfp.s[i])
}

fn d(c: &Cpu, i: usize) -> f64 {
    f64::from_bits((u64::from(c.vfp.s[2 * i + 1]) << 32) | u64::from(c.vfp.s[2 * i]))
}

#[test]
fn vfp_single_arithmetic() {
    let (c, _, _) = run(VFP_ARITH);
    assert_eq!((f(&c, 0), f(&c, 1)), (2.0, 3.0));
    assert_eq!(f(&c, 2), 5.0, "vadd");
    assert_eq!(f(&c, 3), 1.0, "vsub");
    assert_eq!(f(&c, 4), 6.0, "vmul");
    assert_eq!(f(&c, 5), 1.5, "vdiv");
    assert_eq!(f(&c, 6), -2.0, "vneg");
    assert_eq!(f(&c, 7), 2.0, "vabs");
    assert_eq!(f(&c, 8), 6.0f32.sqrt(), "vsqrt");
    assert_eq!(f(&c, 9), 8.0, "vmla: 2 + 2*3");
    assert_eq!(f(&c, 10), -5.0, "vmls: 1 - 2*3");
    assert_eq!(f(&c, 11), -6.0, "vnmul");
    assert_eq!(f(&c, 12), -8.0, "vnmla: -(2 + 2*3)");
    assert_eq!(f(&c, 13), 4.0, "vnmls: -2 + 2*3");
}

#[test]
fn vfp_memory_and_block_transfers() {
    let (c, m, _) = run(VFP_MEMORY);
    assert_eq!(f(&c, 1), 2.0, "vstr/vldr round trip");
    assert_eq!(m.read_u32(0x108).unwrap(), 2.0f32.to_bits());
    assert_eq!(d(&c, 2), 1.5, "vpush/vpop moves a double through the stack");
    assert_eq!(c.regs[13], 0x200, "sp restored");
    assert_eq!((f(&c, 8), f(&c, 9)), (2.0, 2.0), "vstmia then vldmia");
    assert_eq!(c.regs[0], 0x108, "vldmia r0! writes back");
    assert_eq!(
        u64::from(c.regs[7]) << 32 | u64::from(c.regs[6]),
        1.5f64.to_bits(),
        "vmov r6, r7, d2"
    );
}

#[test]
fn vfp_double_precision_and_conversions() {
    let (c, _, _) = run(VFP_DOUBLE);
    assert_eq!(d(&c, 0), 1.5);
    assert_eq!(d(&c, 2), 3.0);
    assert_eq!(d(&c, 3), 9.0);
    assert_eq!(f(&c, 8), 9.0, "vcvt.f32.f64");
    assert_eq!(d(&c, 7), 9.0, "vcvt.f64.f32");
    assert_eq!(
        u64::from(c.regs[5]) << 32 | u64::from(c.regs[4]),
        9.0f64.to_bits()
    );
    assert_eq!(d(&c, 5), 3.0, "vsqrt.f64");
    assert_eq!(d(&c, 6), 6.0, "vdiv.f64");
}

#[test]
fn vfp_compare_convert_and_flags() {
    let (c, _, _) = run(VFP_COMPARE_CONVERT);
    assert_eq!(f(&c, 1), 3.0);
    assert_eq!(f(&c, 3), -5.0);
    assert_eq!(c.regs[5] as i32, -5, "vcvt.s32.f32");
    assert_eq!(c.regs[6], 0, "vcvt.u32.f32 saturates negatives to 0");
    let nzcv = |r: u32| (r >> 28) & 0xF;
    assert_eq!(nzcv(c.regs[7]), 0b0010, "3.0 > -5.0: C");
    assert_eq!(nzcv(c.regs[8]), 0b1000, "-5.0 < 3.0: N");
    assert_eq!(nzcv(c.regs[9]), 0b0110, "equal: Z and C");
    assert_eq!(c.vfp.s[7], 0x7FC0_0000, "0/0 gives the default NaN");
    assert_eq!(nzcv(c.regs[10]), 0b0011, "unordered: C and V");
    assert_ne!(c.regs[11] & 1, 0, "0/0 sets IOC in FPSCR");
    assert_eq!(
        c.regs[11] >> 28,
        0b0011,
        "FPSCR flags reflect the last compare"
    );
}

#[test]
fn vfp_nan_propagation_flush_to_zero_and_modes() {
    let mut mem = FlatMemory::new(0x1000);
    // vadd.f32 s2, s0, s1
    mem.load_words(0, &[0xEE30_1A20]).unwrap();
    let step = |setup: &dyn Fn(&mut Cpu)| {
        let mut cpu = Cpu::new(0);
        setup(&mut cpu);
        let mut m = mem.clone();
        let r = cpu.step(&mut m);
        (cpu, r)
    };
    // A signalling NaN operand is quieted, propagated and raises IOC.
    let (cpu, r) = step(&|c| {
        c.vfp.s[0] = 0x7F80_0001;
        c.vfp.s[1] = 1.0f32.to_bits();
    });
    r.unwrap();
    assert_eq!(cpu.vfp.s[2], 0x7FC0_0001);
    assert_eq!(cpu.vfp.fpscr & 1, 1);
    // Default-NaN mode replaces the payload.
    let (cpu, _) = step(&|c| {
        c.vfp.fpscr = 1 << 25;
        c.vfp.s[0] = 0x7FC0_1234;
    });
    assert_eq!(cpu.vfp.s[2], 0x7FC0_0000);
    // Flush-to-zero turns a denormal result into zero.
    let (cpu, _) = step(&|c| {
        c.vfp.fpscr = 1 << 24;
        c.vfp.s[0] = 0x0000_0001;
        c.vfp.s[1] = 0x0000_0001;
    });
    assert_eq!(cpu.vfp.s[2], 0);
    assert_ne!(cpu.vfp.fpscr & 0x80, 0, "denormal input sets IDC");
    // Without FZ the denormal sum is kept.
    let (cpu, _) = step(&|c| {
        c.vfp.s[0] = 0x0000_0001;
        c.vfp.s[1] = 0x0000_0001;
    });
    assert_eq!(cpu.vfp.s[2], 2);
    // Unsupported modes are errors, not silent approximations.
    let (_, r) = step(&|c| c.vfp.fpscr = 1 << 22);
    assert_eq!(
        r.unwrap_err().kind(),
        kitsune_errors::ErrorKind::UnsupportedInstruction
    );
    let (_, r) = step(&|c| c.vfp.fpexc = 0);
    assert_eq!(
        r.unwrap_err().kind(),
        kitsune_errors::ErrorKind::UnsupportedInstruction
    );
}
