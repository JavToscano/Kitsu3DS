//! Turning a run of the game's ARM instructions into host code.
//!
//! The translated code keeps the game's registers and flags where the interpreter keeps them,
//! in the [`Cpu`], and reaches it through a pointer. What it does for an instruction is what
//! `kitsune_arm::Cpu` does for it, in the same order; an instruction this module does not
//! translate is handed to the interpreter by a call, so a block never has to stop for one.
//!
//! Host registers: x19 is the `Cpu`, x20 the context ([`crate::Ctx`]), w21 a value that must
//! outlive a call, w8-w15 scratch, x16 the address of a helper.

use crate::asm::{Asm, CS, Cond, EQ, MI, NE, Patch, Sh, VS, ZR};
use kitsune_arm::decode::{DpOp, MemKind, MemOffset, Operand2, Shift};
use kitsune_arm::{Condition, Cpu, Decoded, Inst};
use std::mem::offset_of;

/// The block ran to its end.
pub const DONE: u32 = 0;
/// The block stopped early, after an instruction that the next one does not simply follow.
pub const LEFT: u32 = 1;
/// The block stopped after a supervisor call.
pub const SVC: u32 = 2;
/// The block stopped at an instruction that failed; the error is in the context.
pub const FAILED: u32 = 3;

/// What a block returns: how many instructions it ran and why it stopped.
pub const fn outcome(count: u32, why: u32) -> u32 {
    (count << 8) | why
}

/// A memory helper's answers besides "done".
pub const WRITE_FAILED: u32 = 1;
/// The write changed memory that holds code: translated blocks may be stale.
pub const WRITE_CHANGED_CODE: u32 = 2;

/// Offsets of the helpers' addresses in the context.
pub mod helper {
    /// Runs one instruction of the block in the interpreter.
    pub const INTERPRET: u32 = 0;
    /// Reads a byte.
    pub const READ8: u32 = 8;
    /// Reads a halfword.
    pub const READ16: u32 = 16;
    /// Reads a word.
    pub const READ32: u32 = 24;
    /// Writes a byte.
    pub const WRITE8: u32 = 32;
    /// Writes a halfword.
    pub const WRITE16: u32 = 40;
    /// Writes a word.
    pub const WRITE32: u32 = 48;
}

const CPU: u32 = 19;
const CTX: u32 = 20;
const KEPT: u32 = 21;

fn reg(r: u8) -> u32 {
    (offset_of!(Cpu, regs) + 4 * usize::from(r)) as u32
}

const N: u32 = offset_of!(Cpu, n) as u32;
const Z: u32 = offset_of!(Cpu, z) as u32;
const C: u32 = offset_of!(Cpu, c) as u32;
const V: u32 = offset_of!(Cpu, v) as u32;

/// Whether the `Cpu` is laid out as the translated code assumes: the four flags one after the
/// other, starting at a multiple of four.
pub const fn layout_fits() -> bool {
    N.is_multiple_of(4) && Z == N + 1 && C == N + 2 && V == N + 3
}

/// Whether the translator emits host code for `inst` itself.
fn native(inst: &Inst) -> bool {
    match *inst {
        Inst::DataProc {
            rn, rd, operand2, ..
        } => {
            rd != 15
                && rn != 15
                && match operand2 {
                    Operand2::Imm { .. } => true,
                    Operand2::RegImm { rm, .. } => rm != 15,
                    _ => false,
                }
        }
        Inst::LoadStore {
            kind,
            writeback,
            rn,
            rd,
            offset: MemOffset::Imm(_),
            ..
        } => {
            matches!(kind, MemKind::Word | MemKind::Byte | MemKind::Half)
                && rn != 15
                && rd != 15
                && !(writeback && rn == rd)
        }
        Inst::Branch { .. } => true,
        _ => false,
    }
}

/// Whether a block ends after `inst`: it sends execution somewhere else, or may.
pub fn ends_block(inst: &Inst) -> bool {
    match *inst {
        Inst::Branch { .. }
        | Inst::BranchExchange { .. }
        | Inst::BlxImm { .. }
        | Inst::Swi { .. } => true,
        Inst::DataProc { op, rd, .. } => rd == 15 && !op.is_test(),
        Inst::LoadStore { load, rd, .. } => load && rd == 15,
        Inst::Block { load, regs, .. } => load && regs & 0x8000 != 0,
        _ => false,
    }
}

/// Where the carry of a second operand's shift is, for an instruction that sets the flags
/// from it.
enum Carry {
    Unchanged,
    Is(bool),
    /// In w12.
    Computed,
}

/// Code that sits after the block's straight path, reached when something goes wrong.
enum Stub {
    /// A read failed at instruction `index`.
    Failed { from: Patch, index: u32 },
    /// A write at instruction `index` answered something other than "done"; `writeback` is the
    /// base register still to be updated if the write itself went through.
    Wrote {
        from: Patch,
        index: u32,
        writeback: Option<u8>,
    },
}

struct Translator {
    a: Asm,
    /// Where in the arena this code will sit, and where the way out of translated code is.
    base: usize,
    exit: usize,
    pc: u32,
    /// The host's flags are the game's.
    host_valid: bool,
    /// The flags in the `Cpu` are the game's. One of the two always holds.
    stored: bool,
    stubs: Vec<Stub>,
    /// Jumps taken when a helper says to leave with what it returned.
    leaving: Vec<Patch>,
}

impl Translator {
    /// Writes the host's flags to the `Cpu`, if that is where the game's flags are.
    fn flush(&mut self) {
        if self.stored {
            return;
        }
        for (cond, at) in [(MI, N), (EQ, Z), (CS, C), (VS, V)] {
            self.a.cset(9, cond);
            self.a.strb(9, CPU, at);
        }
        self.stored = true;
    }

    /// Makes the host's flags the game's.
    fn load_flags(&mut self) {
        if self.host_valid {
            return;
        }
        // The four flag bytes as one word: N in bit 0, Z in bit 8, C in bit 16, V in bit 24.
        // (In registers of its own: this can come between an instruction's operands and its
        // operation.)
        self.a.ldr(13, CPU, N);
        self.a.lsl(14, 13, 31);
        for (bit, to) in [(8, 30), (16, 29), (24, 28)] {
            self.a.bit(15, 13, bit);
            self.a.orr_shifted(14, 14, 15, Sh::Lsl, to);
        }
        self.a.set_flags(14);
        self.host_valid = true;
    }

    /// Before code that changes the host's flags for its own ends.
    fn clobber(&mut self) {
        self.flush();
        self.host_valid = false;
    }

    fn call(&mut self, helper: u32) {
        self.a.ldr_x(16, CTX, helper);
        self.a.blr(16);
    }

    /// Leaves translated code with `outcome` (flags already in the `Cpu`).
    fn leave(&mut self, outcome: u32) {
        self.a.mov_imm(0, outcome);
        let words = self.exit as i64 - (self.base + self.a.here()) as i64;
        self.a.b(words);
    }

    fn set_pc(&mut self, pc: u32) {
        self.a.mov_imm(9, pc);
        self.a.str(9, CPU, reg(15));
    }

    /// The second operand of a data-processing instruction into w10.
    fn operand2(&mut self, operand2: Operand2, want_carry: bool) -> Carry {
        match operand2 {
            Operand2::Imm { imm8, rotate } => {
                let v = u32::from(imm8).rotate_right(u32::from(rotate) * 2);
                self.a.mov_imm(10, v);
                if rotate == 0 {
                    Carry::Unchanged
                } else {
                    Carry::Is(v >> 31 == 1)
                }
            }
            Operand2::RegImm { rm, shift, amount } => {
                let amount = u32::from(amount);
                if shift == Shift::Ror && amount == 0 {
                    // RRX takes the game's carry in from the top.
                    self.flush();
                    self.a.ldr(10, CPU, reg(rm));
                    self.a.ldrb(11, CPU, C);
                    if want_carry {
                        self.a.bit(12, 10, 0);
                    }
                    self.a.lsr(10, 10, 1);
                    self.a.orr_shifted(10, 10, 11, Sh::Lsl, 31);
                    return Carry::Computed;
                }
                self.a.ldr(10, CPU, reg(rm));
                // The bit that falls out last, and the shift itself.
                let out = match shift {
                    Shift::Lsl if amount == 0 => return Carry::Unchanged,
                    Shift::Lsl => 32 - amount,
                    _ if amount == 0 => 31,
                    _ => amount - 1,
                };
                if want_carry {
                    self.a.bit(12, 10, out);
                }
                match (shift, amount) {
                    (Shift::Lsl, n) => self.a.lsl(10, 10, n),
                    (Shift::Lsr, 0) => self.a.mov_imm(10, 0),
                    (Shift::Lsr, n) => self.a.lsr(10, 10, n),
                    (Shift::Asr, 0) => self.a.asr(10, 10, 31),
                    (Shift::Asr, n) => self.a.asr(10, 10, n),
                    (Shift::Ror, n) => self.a.ror(10, 10, n),
                }
                Carry::Computed
            }
            _ => unreachable!("only immediate and plainly shifted operands are translated"),
        }
    }

    fn data_processing(&mut self, op: DpOp, s: bool, rn: u8, rd: u8, operand2: Operand2) {
        let arithmetic = matches!(
            op,
            DpOp::Add
                | DpOp::Adc
                | DpOp::Sub
                | DpOp::Sbc
                | DpOp::Rsb
                | DpOp::Rsc
                | DpOp::Cmp
                | DpOp::Cmn
        );
        if s && !arithmetic {
            // Only N, Z and perhaps C change: the rest must already be in the `Cpu`.
            self.flush();
        }
        let carry = self.operand2(operand2, s && !arithmetic);
        if !matches!(op, DpOp::Mov | DpOp::Mvn) {
            self.a.ldr(8, CPU, reg(rn));
        }
        match op {
            DpOp::Add | DpOp::Cmn => self.a.add(11, 8, 10, s),
            DpOp::Sub | DpOp::Cmp => self.a.sub(11, 8, 10, s),
            DpOp::Rsb => self.a.sub(11, 10, 8, s),
            DpOp::Adc => {
                self.load_flags();
                self.a.adc(11, 8, 10, s);
            }
            DpOp::Sbc => {
                self.load_flags();
                self.a.sbc(11, 8, 10, s);
            }
            DpOp::Rsc => {
                self.load_flags();
                self.a.sbc(11, 10, 8, s);
            }
            DpOp::And | DpOp::Tst => self.a.and(11, 8, 10),
            DpOp::Eor | DpOp::Teq => self.a.eor(11, 8, 10),
            DpOp::Orr => self.a.orr(11, 8, 10),
            DpOp::Bic => self.a.bic(11, 8, 10),
            DpOp::Mov => self.a.mov(11, 10),
            DpOp::Mvn => self.a.mvn(11, 10),
        }
        if s && arithmetic {
            // The host's addition and subtraction set the flags as the game's do.
            self.host_valid = true;
            self.stored = false;
        } else if s {
            self.a.lsr(13, 11, 31);
            self.a.strb(13, CPU, N);
            self.host_valid = false;
            self.a.cmp_zero(11);
            self.a.cset(13, EQ);
            self.a.strb(13, CPU, Z);
            match carry {
                Carry::Unchanged => {}
                Carry::Is(c) => {
                    self.a.mov_imm(13, u32::from(c));
                    self.a.strb(13, CPU, C);
                }
                Carry::Computed => self.a.strb(12, CPU, C),
            }
        }
        if !op.is_test() {
            self.a.str(11, CPU, reg(rd));
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn transfer(
        &mut self,
        index: u32,
        load: bool,
        kind: MemKind,
        pre: bool,
        up: bool,
        writeback: bool,
        rn: u8,
        rd: u8,
        imm: u16,
    ) {
        self.clobber();
        self.a.ldr(8, CPU, reg(rn));
        // The base moved by the offset, kept across the call for the write-back.
        self.a.add_imm(KEPT, 8, u32::from(imm), !up, false);
        self.a.mov(1, if pre { KEPT } else { 8 });
        self.a.mov_x(0, CTX);
        let width = match kind {
            MemKind::Word => 2,
            MemKind::Half => 1,
            _ => 0,
        };
        if load {
            self.call([helper::READ8, helper::READ16, helper::READ32][width]);
            let from = self.a.tbnz_bit32(0);
            self.stubs.push(Stub::Failed { from, index });
            self.a.str(0, CPU, reg(rd));
        } else {
            self.a.ldr(2, CPU, reg(rd));
            self.call([helper::WRITE8, helper::WRITE16, helper::WRITE32][width]);
            let from = self.a.cbnz(0);
            self.stubs.push(Stub::Wrote {
                from,
                index,
                writeback: writeback.then_some(rn),
            });
        }
        if writeback {
            self.a.str(KEPT, CPU, reg(rn));
        }
    }

    fn branch(&mut self, index: u32, cond: Condition, link: bool, offset: i32) {
        let pc = self.pc.wrapping_add(4 * index);
        let skip = (cond != Condition::Al).then(|| {
            self.flush();
            self.load_flags();
            self.a.b_cond(cond as Cond ^ 1)
        });
        self.flush();
        if link {
            self.a.mov_imm(9, pc.wrapping_add(4));
            self.a.str(9, CPU, reg(14));
        }
        self.set_pc(pc.wrapping_add(8).wrapping_add(offset as u32) & !3);
        self.leave(outcome(index + 1, DONE));
        if let Some(skip) = skip {
            self.a.land(skip);
            self.set_pc(pc.wrapping_add(4));
            self.leave(outcome(index + 1, DONE));
        }
    }

    fn instruction(&mut self, index: u32, d: Decoded) {
        if !native(&d.inst) {
            // The interpreter looks at the condition itself.
            self.clobber();
            self.a.mov_x(0, CPU);
            self.a.mov_x(1, CTX);
            self.a.mov_imm(2, index);
            self.call(helper::INTERPRET);
            let from = self.a.cbnz(0);
            self.leaving.push(from);
            return;
        }
        if let Inst::Branch { link, offset } = d.inst {
            return self.branch(index, d.cond, link, offset);
        }
        let skip = (d.cond != Condition::Al).then(|| {
            self.flush();
            self.load_flags();
            self.a.b_cond(d.cond as Cond ^ 1)
        });
        match d.inst {
            Inst::DataProc {
                op,
                set_flags,
                rn,
                rd,
                operand2,
            } => self.data_processing(op, set_flags, rn, rd, operand2),
            Inst::LoadStore {
                load,
                kind,
                pre,
                up,
                writeback,
                rn,
                rd,
                offset: MemOffset::Imm(imm),
                ..
            } => self.transfer(index, load, kind, pre, up, writeback, rn, rd, imm),
            _ => unreachable!("not an instruction the translator emits"),
        }
        if let Some(skip) = skip {
            // Both ways into what follows must agree on where the flags are.
            self.flush();
            self.a.land(skip);
        }
    }

    fn finish(mut self, count: u32, ended_by_branch: bool) -> Vec<u32> {
        if !ended_by_branch {
            self.flush();
            self.set_pc(self.pc.wrapping_add(4 * count));
            self.leave(outcome(count, DONE));
        }
        for from in std::mem::take(&mut self.leaving) {
            self.a.land(from);
        }
        // A helper's answer is the block's.
        let words = self.exit as i64 - (self.base + self.a.here()) as i64;
        self.a.b(words);
        for stub in std::mem::take(&mut self.stubs) {
            let (from, index) = match stub {
                Stub::Failed { from, index } => (from, index),
                Stub::Wrote {
                    from,
                    index,
                    writeback,
                } => {
                    self.a.land(from);
                    // Compare the answer with "changed code".
                    self.a
                        .add_imm(ZR, 0, crate::translate::WRITE_CHANGED_CODE, true, true);
                    let failed = self.a.b_cond(NE);
                    if let Some(rn) = writeback {
                        self.a.str(KEPT, CPU, reg(rn));
                    }
                    self.set_pc(self.pc.wrapping_add(4 * (index + 1)));
                    self.leave(outcome(index + 1, LEFT));
                    (failed, index)
                }
            };
            self.a.land(from);
            self.set_pc(self.pc.wrapping_add(4 * index));
            self.leave(outcome(index, FAILED));
        }
        self.a.code
    }
}

/// Host code for the ARM instructions `insts`, the first of which is at `pc`. The code will sit
/// at instruction `base` of the arena, whose way out of translated code is at `exit`.
pub fn translate(pc: u32, insts: &[Decoded], base: usize, exit: usize) -> Vec<u32> {
    let mut t = Translator {
        a: Asm::default(),
        base,
        exit,
        pc,
        host_valid: false,
        stored: true,
        stubs: Vec::new(),
        leaving: Vec::new(),
    };
    for (index, d) in insts.iter().enumerate() {
        t.instruction(index as u32, *d);
    }
    let ended =
        matches!(insts.last(), Some(d) if matches!(d.inst, Inst::Branch { .. }) && native(&d.inst));
    t.finish(insts.len() as u32, ended)
}
