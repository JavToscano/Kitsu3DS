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
fn faults_and_undecodable_thumb_are_errors() {
    use kitsune_errors::ErrorKind;
    let mut mem = FlatMemory::new(16);
    let mut cpu = Cpu::new(0x1000);
    assert_eq!(
        cpu.step(&mut mem).unwrap_err().kind(),
        ErrorKind::InvalidMemoryAccess
    );
    cpu.regs[15] = 0;
    cpu.thumb = true;
    mem.write_u16(0, 0xDE00).unwrap(); // UDF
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

// ---- Thumb ----

const THUMB_BASE: u32 = 0x800;

/// Runs Thumb halfwords entered from ARM state: `add r0, pc, #1; bx r0` jumps to the first
/// halfword, placed at `THUMB_BASE + 8`. Stops at the first `svc`.
fn run_thumb(halves: &[u16]) -> (Cpu, FlatMemory, u32) {
    let mut mem = FlatMemory::new(0x1000);
    mem.load_words(THUMB_BASE, &[0xE28F_0001, 0xE12F_FF10])
        .unwrap();
    for (i, h) in halves.iter().enumerate() {
        mem.write_u16(THUMB_BASE + 8 + 2 * i as u32, *h).unwrap();
    }
    let mut cpu = Cpu::new(THUMB_BASE);
    cpu.regs[13] = 0x300;
    for _ in 0..10_000 {
        if let StepEvent::Svc(n) = cpu.step(&mut mem).unwrap() {
            return (cpu, mem, n);
        }
    }
    panic!("program did not finish");
}

use crate::thumb_programs::*;

#[test]
fn bx_enters_thumb_state() {
    let (c, _, svc) = run_thumb(T_ALU);
    assert!(c.thumb);
    assert_eq!(svc, 0);
    assert_eq!(c.regs[15], THUMB_BASE + 8 + 2 * T_ALU.len() as u32);
}

#[test]
fn thumb_alu_with_flag_setting() {
    let (c, _, _) = run_thumb(T_ALU);
    assert_eq!(c.regs[3], 0x3C);
    assert_eq!(c.regs[4], 0xFC, "ORRS");
    assert_eq!(c.regs[5], 0xCC, "EORS");
    assert_eq!(c.regs[6], 0xC3, "BICS");
    assert_eq!(c.regs[7], 360, "MULS");
    assert_eq!(c.regs[2], 0x30, "ANDS");
    assert_eq!(
        (c.regs[0], c.regs[1]),
        (0xFFFF_FFFF, 0xFFFF_FFFF),
        "MVNS, ASRS"
    );
}

#[test]
fn thumb_shifts_negation_and_carry() {
    let (c, _, _) = run_thumb(T_ALU2);
    assert_eq!(c.regs[1], 0xFFFF_FFFB, "NEGS");
    assert_eq!(c.regs[2], 16, "LSLS by register");
    assert_eq!(c.regs[3], 0x10, "LSRS by register");
    assert_eq!(c.regs[4], 4, "RORS by register");
    assert_eq!(c.regs[6], 0x100);
    assert_eq!(c.regs[7], 0, "ADCS used the cleared carry");
}

#[test]
fn thumb_branches_and_loops() {
    let (c, _, _) = run_thumb(T_BRANCH);
    assert_eq!(c.regs[0], 55);
    assert_eq!(c.regs[2], 1, "BNE not taken when equal");
    assert_eq!(c.regs[3], 0, "unconditional B skips the next instruction");
}

#[test]
fn thumb_loads_and_stores() {
    let (c, m, _) = run_thumb(T_MEMORY);
    assert_eq!(c.regs[2], 16, "r2 was reused as the LDRSB offset register");
    assert_eq!(c.regs[3], 0xFFFF_FF80, "LDRSB with a register offset");
    assert_eq!(c.regs[5], 0x12, "register-offset STR/LDR");
    assert_eq!(c.regs[7], 0x34, "STRH/LDRH");
    assert_eq!(c.regs[1], 0x300, "MOV Rd, SP");
    assert_eq!(m.read_u16(0x10C).unwrap(), 0x34);
    assert_eq!(m.read_u32(0x108).unwrap(), 0x12);
}

#[test]
fn thumb_stack_and_block_transfers() {
    let (c, m, _) = run_thumb(T_STACK);
    assert_eq!(c.regs[13], 0x200);
    assert_eq!((c.regs[4], c.regs[5]), (4, 5), "PUSH/POP");
    assert_eq!(m.read_u32(0x1F8).unwrap(), 4);
    assert_eq!(m.read_u32(0x1FC).unwrap(), 5);
    assert_eq!((c.regs[6], c.regs[7]), (7, 8), "STMIA/LDMIA");
    assert_eq!(c.regs[1], 0x408, "LDMIA writes back");
}

#[test]
fn thumb_high_registers() {
    let (c, _, _) = run_thumb(T_HI);
    assert_eq!((c.regs[1], c.regs[2], c.regs[8]), (5, 10, 10));
    assert!(c.z, "CMP r8, r3 was equal");
}

#[test]
fn thumb_extend_and_reverse() {
    let (c, _, _) = run_thumb(T_EXTEND);
    assert_eq!(c.regs[1], 0xFFFF_FFFF, "SXTB");
    assert_eq!(c.regs[2], 0xFF, "UXTB");
    assert_eq!((c.regs[3], c.regs[4]), (0x7FFF, 0x7FFF), "SXTH, UXTH");
    assert_eq!(c.regs[6], 0x3412_0000, "REV");
    assert_eq!(c.regs[7], 0x0000_3412, "REV16");
}

#[test]
fn thumb_literal_loads_use_the_aligned_pc() {
    // The disassembler does not emit the literal pool, so splice it in after the branch.
    let mut p = T_LITERAL[..4].to_vec();
    p.extend_from_slice(&[0x5678, 0x1234, 0xDEF0, 0x9ABC]);
    p.extend_from_slice(&T_LITERAL[4..]);
    let (c, _, _) = run_thumb(&p);
    assert_eq!(c.regs[0], 0x1234_5678);
    assert_eq!(c.regs[1], 0x9ABC_DEF0);
    assert_eq!(
        c.regs[2],
        THUMB_BASE + 8 + 8,
        "ADR gives the address of the literal"
    );
}

#[test]
fn thumb_bl_and_bx_return() {
    // bl +4 ; svc #2 ; nop ; movs r0,#7 ; bx lr
    let (c, _, svc) = run_thumb(&[0xF000, 0xF802, 0xDF02, 0xBF00, 0x2007, 0x4770]);
    assert_eq!((svc, c.regs[0]), (2, 7));
    assert_eq!(
        c.regs[14],
        THUMB_BASE + 8 + 4 + 1,
        "LR holds the return address with bit 0 set"
    );
}

#[test]
fn thumb_push_lr_pop_pc_returns_in_thumb_state() {
    // movs r4,#0x99 ; bl +4 ; svc #4 ; nop ; push {r4,lr} ; movs r4,#3 ; movs r0,#5 ; pop {r4,pc}
    let program = [
        0x2499u16, 0xF000, 0xF802, 0xDF04, 0xBF00, 0xB510, 0x2403, 0x2005, 0xBD10,
    ];
    let (c, _, svc) = run_thumb(&program);
    assert_eq!(svc, 4);
    assert_eq!(c.regs[0], 5);
    assert_eq!(c.regs[4], 0x99, "POP restored r4");
    assert!(c.thumb);
}

#[test]
fn thumb_blx_switches_to_arm_and_back() {
    // blx +4 (to ARM) ; svc #3 ; nop ; ARM: mov r0,#9 ; bx lr
    let (c, _, svc) = run_thumb(&[
        0xF000, 0xE802, 0xDF03, 0xBF00, 0x0009, 0xE3A0, 0xFF1E, 0xE12F,
    ]);
    assert_eq!((svc, c.regs[0]), (3, 9));
    assert!(c.thumb, "BX LR with bit 0 set returns to Thumb");
}

#[test]
fn thumb_decoder_rejects_what_it_does_not_implement() {
    use crate::thumb::decode_thumb;
    use kitsune_errors::ErrorKind;
    for hw in [
        0xDE00u16, 0xBE00, 0xB672, 0xB650, 0xBF08, 0xB400, 0xC000, 0xE800, 0xF800,
    ] {
        assert_eq!(
            decode_thumb(hw, None).unwrap_err().kind(),
            ErrorKind::UnsupportedInstruction,
            "{hw:#06x}"
        );
    }
    // BL prefix needs its suffix.
    assert!(decode_thumb(0xF000, None).is_err());
    assert!(decode_thumb(0xF000, Some(0x1234)).is_err());
    // Every halfword decodes or errors without panicking.
    for hw in 0..=u16::MAX {
        let _ = decode_thumb(hw, Some(0xF800));
        let _ = decode_thumb(hw, Some(0xE800));
    }
}

fn ge(cpsr: u32) -> u32 {
    (cpsr >> 16) & 0xF
}

#[test]
fn parallel_16_bit_add_and_subtract() {
    let (c, _, _) = run(PAR16);
    assert_eq!(
        (c.regs[2], ge(c.regs[8])),
        (0x0008_0005, 0b1111),
        "SADD16: -2+7, 3+5"
    );
    assert_eq!(
        (c.regs[3], ge(c.regs[9])),
        (0x0008_0005, 0b0011),
        "UADD16: carry only in the low lane"
    );
    assert_eq!(c.regs[4], 0x0008_0005, "QADD16");
    assert_eq!(c.regs[5], 0x0004_0002, "SHADD16 halves each lane");
    assert_eq!(
        (c.regs[6], ge(c.regs[10])),
        (0xFFFE_FFF7, 0b0011),
        "USUB16: the high lane borrows"
    );
    assert_eq!(
        c.regs[7], 0x0000_FFF7,
        "UQSUB16 clamps the borrowed lane to 0"
    );
}

#[test]
fn parallel_exchange_forms() {
    let (c, _, _) = run(PAR_CROSS);
    assert_eq!(
        (c.regs[2], ge(c.regs[8])),
        (0x000A_FFF9, 0b1100),
        "SASX: lo = a.lo - b.hi, hi = a.hi + b.lo"
    );
    assert_eq!(
        (c.regs[3], ge(c.regs[9])),
        (0xFFFC_0003, 0b0011),
        "SSAX: lo = a.lo + b.hi, hi = a.hi - b.lo"
    );
    assert_eq!((c.regs[5], ge(c.regs[10])), (0x000A_FFF9, 0b0011), "UASX");
    assert_eq!((c.regs[6], ge(c.regs[11])), (0xFFFC_0003, 0b0011), "USAX");
}

#[test]
fn parallel_8_bit_select_and_sum_of_differences() {
    let (c, _, _) = run(PAR8);
    assert_eq!(
        (c.regs[2], ge(c.regs[8])),
        (0x8180_0200, 0b0111),
        "SADD8 wraps; GE is the unwrapped sign"
    );
    assert_eq!(
        c.regs[3], 0x017F_01FF,
        "SEL takes bytes 0-2 from Rn (GE set) and byte 3 from Rm"
    );
    assert_eq!(c.regs[4], 0x817F_0200, "QADD8 saturates 127+1");
    assert_eq!(c.regs[5], 0x8180_02FF, "UQADD8 saturates 255+1");
    assert_eq!(c.regs[6], 127 + 126 + 254, "USAD8");
    assert_eq!(
        (c.regs[7], ge(c.regs[9])),
        (0x8180_0200, 0b0001),
        "UADD8: only byte 0 carries"
    );
    assert_eq!(
        (c.regs[10], ge(c.regs[11])),
        (0x7F7E_00FE, 0b1111),
        "USUB8 never borrows here"
    );
}

#[test]
fn most_significant_word_multiplies() {
    let (c, _, _) = run(MULHIGH);
    assert_eq!(c.regs[3], 1, "SMMUL: (2^30 * 4) >> 32");
    assert_eq!(c.regs[4], 1, "SMMULR");
    assert_eq!(c.regs[5], 11, "SMMLA adds Ra");
    assert_eq!(c.regs[6], 9, "SMMLS subtracts the product from Ra");
    assert_eq!(
        c.regs[8], 0xFFFF_FFFF,
        "negative products keep the arithmetic shift"
    );
}

#[test]
fn dual_multiply_accumulate_long() {
    let (c, _, _) = run(DUALLONG);
    assert_eq!(
        (c.regs[6], c.regs[7]),
        (101, 0),
        "SMLALD: -14 + 15 added to 100"
    );
    assert_eq!(
        (c.regs[8], c.regs[9]),
        (71, 0),
        "SMLSLD: -14 - 15 added to 100"
    );
    assert_eq!(
        (c.regs[10], c.regs[11]),
        (1, 0xFFFF_FFFF),
        "64-bit accumulation carries into RdHi"
    );
}

#[test]
fn parallel_helper_is_exact_over_all_lane_values() {
    use crate::cpu::parallel as par;
    use crate::decode::{ParKind, ParOp};
    // Cross-check the lane arithmetic against a straightforward per-byte reference.
    for x in (0..=255u32).step_by(5) {
        for y in (0..=255u32).step_by(7) {
            let (a, b) = (x * 0x0101_0101, y * 0x0101_0101);
            let (r, ge) = par(ParKind::Unsigned, ParOp::Add8, a, b);
            let want = ((x + y) & 0xFF) * 0x0101_0101;
            assert_eq!(r, want, "UADD8 {x}+{y}");
            assert_eq!(ge, Some(if x + y >= 256 { 0xF } else { 0 }));
            let (r, _) = par(ParKind::UnsignedSat, ParOp::Sub8, a, b);
            assert_eq!(r, x.saturating_sub(y) * 0x0101_0101, "UQSUB8 {x}-{y}");
            let (r, _) = par(ParKind::UnsignedHalf, ParOp::Add8, a, b);
            assert_eq!(r, ((x + y) >> 1) * 0x0101_0101, "UHADD8 {x}+{y}");
        }
    }
}

#[test]
fn run_until_pc_stops_when_the_next_instruction_is_the_target() {
    let mut mem = FlatMemory::new(0x1000);
    // loop: add r0, r0, #1; add r1, r1, #2; b loop
    mem.load_words(0x400, &[0xE280_0001, 0xE281_1002, 0xEAFF_FFFC])
        .unwrap();
    let mut cpu = Cpu::new(0x400);
    let mut cache = crate::DecodeCache::default();
    // Already at the target: it still runs once round the loop before stopping there.
    let (done, outcome) = cpu.run_until_pc(&mut mem, &mut cache, 100, 0x400);
    assert_eq!((done, outcome.unwrap()), (3, None));
    assert_eq!((cpu.regs[15], cpu.regs[0], cpu.regs[1]), (0x400, 1, 2));
    // The limit wins when the target is further away.
    let (done, outcome) = cpu.run_until_pc(&mut mem, &mut cache, 2, 0x400);
    assert_eq!((done, outcome.unwrap()), (2, None));
    assert_eq!(cpu.regs[15], 0x408);
}

/// The by-address cache must not outlive the code it was filled from, nor mix up two
/// addresses that land on the same entry.
#[test]
fn the_by_address_cache_follows_code_that_changes() {
    use kitsune_memory::{AddressSpace, Perm};
    let rwx = Perm::RW | Perm::X;
    let mut mem = AddressSpace::new();
    // MOV r0, #1; SVC 0
    let first = [0xE3A0_0001u32, 0xEF00_0000];
    let bytes = |words: &[u32]| -> Vec<u8> { words.iter().flat_map(|w| w.to_le_bytes()).collect() };
    mem.map_bytes(0x0010_0000, 0x1000, &bytes(&first), rwx)
        .unwrap();
    // The same entry of the cache, a megabyte further: MOV r0, #7; SVC 0
    mem.map_bytes(
        0x0020_0000,
        0x1000,
        &bytes(&[0xE3A0_0007, 0xEF00_0000]),
        rwx,
    )
    .unwrap();
    let mut cache = crate::DecodeCache::default();
    let mut run_at = |mem: &mut AddressSpace, pc: u32| {
        let mut cpu = Cpu::new(pc);
        let (done, outcome) = cpu.run_steps(mem, &mut cache, 10);
        assert_eq!((done, outcome.unwrap()), (2, Some(0)));
        cpu.regs[0]
    };
    assert_eq!(run_at(&mut mem, 0x0010_0000), 1);
    assert_eq!(run_at(&mut mem, 0x0010_0000), 1, "from the cache");
    assert_eq!(
        run_at(&mut mem, 0x0020_0000),
        7,
        "same entry, other address"
    );
    assert_eq!(run_at(&mut mem, 0x0010_0000), 1);
    // The guest rewrites its own instruction: MOV r0, #2
    mem.write_u32(0x0010_0000, 0xE3A0_0002).unwrap();
    assert_eq!(
        run_at(&mut mem, 0x0010_0000),
        2,
        "the old instruction is gone"
    );
    assert_eq!(run_at(&mut mem, 0x0020_0000), 7);
}

/// The integer a conversion to double precision reads can sit in any single-precision
/// register, also those past the fifteenth.
#[test]
fn vfp_integer_in_a_high_single_register_converts_to_double() {
    // mov r0, #7; vmov s31, r0; vcvt.f64.s32 d0, s31; svc 1
    let (c, _, _) = run(&[0xE3A0_0007, 0xEE0F_0A90, 0xEEB8_0BEF, 0xEF00_0001]);
    assert_eq!(d(&c, 0), 7.0);
}
