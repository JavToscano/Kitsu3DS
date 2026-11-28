//! Reference interpreter for the implemented ARM-mode subset.
//!
//! Timing is not modelled yet. Behaviours the architecture leaves unpredictable (writeback with
//! `rd == rn` on loads, PC as a multiply operand, ...) return `UnsupportedInstruction` instead of
//! picking an arbitrary result.

use crate::decode::{Condition, DpOp, Inst, MemKind, MemOffset, Operand2, Shift, decode};
use crate::memory::Memory;
use kitsune_errors::{ErrorKind, KitsuneError, Result};

/// What a successful step did besides executing an instruction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepEvent {
    /// An ordinary instruction (or a skipped conditional one).
    Executed,
    /// A supervisor call with the given 24-bit immediate; `pc` already points after it.
    Svc(u32),
}

/// ARM11 user-visible CPU state. `regs[15]` is the address of the next instruction to execute.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Cpu {
    /// General registers r0-r15.
    pub regs: [u32; 16],
    /// Negative flag.
    pub n: bool,
    /// Zero flag.
    pub z: bool,
    /// Carry flag.
    pub c: bool,
    /// Overflow flag.
    pub v: bool,
    /// Thumb state (the interpreter does not execute Thumb yet).
    pub thumb: bool,
}

fn unsupported(why: &str, pc: u32) -> KitsuneError {
    KitsuneError::new(ErrorKind::UnsupportedInstruction, why.to_string())
        .with_context("pc", format!("{pc:#010x}"))
}

fn add_with_carry(a: u32, b: u32, carry_in: bool) -> (u32, bool, bool) {
    let wide = u64::from(a) + u64::from(b) + u64::from(carry_in);
    let result = wide as u32;
    let carry = wide > u64::from(u32::MAX);
    let overflow = ((a ^ result) & (b ^ result)) >> 31 != 0;
    (result, carry, overflow)
}

impl Cpu {
    /// Creates a CPU at `pc` with all other state zero.
    pub fn new(pc: u32) -> Self {
        let mut cpu = Self::default();
        cpu.regs[15] = pc;
        cpu
    }

    fn passes(&self, cond: Condition) -> bool {
        match cond {
            Condition::Eq => self.z,
            Condition::Ne => !self.z,
            Condition::Cs => self.c,
            Condition::Cc => !self.c,
            Condition::Mi => self.n,
            Condition::Pl => !self.n,
            Condition::Vs => self.v,
            Condition::Vc => !self.v,
            Condition::Hi => self.c && !self.z,
            Condition::Ls => !self.c || self.z,
            Condition::Ge => self.n == self.v,
            Condition::Lt => self.n != self.v,
            Condition::Gt => !self.z && self.n == self.v,
            Condition::Le => self.z || self.n != self.v,
            Condition::Al => true,
        }
    }

    /// Reads a register as an instruction operand: r15 reads as the instruction address plus
    /// `pc_bias` (8, or 12 when a register-specified shift is used).
    fn read(&self, r: u8, pc_bias: u32) -> u32 {
        if r == 15 {
            self.regs[15].wrapping_add(pc_bias)
        } else {
            self.regs[usize::from(r)]
        }
    }

    fn set_nz(&mut self, value: u32) {
        self.n = value >> 31 != 0;
        self.z = value == 0;
    }

    fn shift_imm(&self, kind: Shift, v: u32, amount: u32) -> (u32, bool) {
        match kind {
            Shift::Lsl if amount == 0 => (v, self.c),
            Shift::Lsl => (v << amount, (v >> (32 - amount)) & 1 == 1),
            Shift::Lsr => {
                let a = if amount == 0 { 32 } else { amount };
                if a == 32 {
                    (0, v >> 31 == 1)
                } else {
                    (v >> a, (v >> (a - 1)) & 1 == 1)
                }
            }
            Shift::Asr => {
                let a = if amount == 0 { 32 } else { amount };
                if a == 32 {
                    (((v as i32) >> 31) as u32, v >> 31 == 1)
                } else {
                    (((v as i32) >> a) as u32, (v >> (a - 1)) & 1 == 1)
                }
            }
            Shift::Ror if amount == 0 => ((u32::from(self.c) << 31) | (v >> 1), v & 1 == 1), // RRX
            Shift::Ror => (v.rotate_right(amount), (v >> (amount - 1)) & 1 == 1),
        }
    }

    fn shift_reg(&self, kind: Shift, v: u32, amount: u32) -> (u32, bool) {
        if amount == 0 {
            return (v, self.c);
        }
        match kind {
            Shift::Lsl if amount < 32 => (v << amount, (v >> (32 - amount)) & 1 == 1),
            Shift::Lsl if amount == 32 => (0, v & 1 == 1),
            Shift::Lsl => (0, false),
            Shift::Lsr if amount < 32 => (v >> amount, (v >> (amount - 1)) & 1 == 1),
            Shift::Lsr if amount == 32 => (0, v >> 31 == 1),
            Shift::Lsr => (0, false),
            Shift::Asr if amount < 32 => {
                (((v as i32) >> amount) as u32, (v >> (amount - 1)) & 1 == 1)
            }
            Shift::Asr => (((v as i32) >> 31) as u32, v >> 31 == 1),
            Shift::Ror => {
                let a = amount & 31;
                if a == 0 {
                    (v, v >> 31 == 1)
                } else {
                    (v.rotate_right(a), (v >> (a - 1)) & 1 == 1)
                }
            }
        }
    }

    /// Branch to `target`. With `interwork`, bit 0 selects Thumb state.
    fn branch(&mut self, next_pc: &mut u32, target: u32, interwork: bool) {
        if interwork {
            self.thumb = target & 1 == 1;
            *next_pc = target & !1;
        } else {
            *next_pc = target & !3;
        }
    }

    fn write_reg(&mut self, next_pc: &mut u32, rd: u8, value: u32, interwork: bool) {
        if rd == 15 {
            self.branch(next_pc, value, interwork);
        } else {
            self.regs[usize::from(rd)] = value;
        }
    }

    /// Executes one instruction.
    pub fn step(&mut self, mem: &mut dyn Memory) -> Result<StepEvent> {
        let pc = self.regs[15];
        if self.thumb {
            return Err(unsupported("Thumb execution is not implemented yet", pc));
        }
        let word = mem.read_u32(pc)?;
        let decoded = decode(word).map_err(|e| e.with_context("pc", format!("{pc:#010x}")))?;
        if !self.passes(decoded.cond) {
            self.regs[15] = pc.wrapping_add(4);
            return Ok(StepEvent::Executed);
        }
        let mut next_pc = pc.wrapping_add(4);
        let mut event = StepEvent::Executed;
        match decoded.inst {
            Inst::DataProc {
                op,
                set_flags,
                rn,
                rd,
                operand2,
            } => {
                self.exec_dp(&mut next_pc, op, set_flags, rn, rd, operand2)?;
            }
            Inst::Mul {
                accumulate,
                set_flags,
                rd,
                rn,
                rs,
                rm,
            } => {
                if [rd, rm, rs].contains(&15) || (accumulate && rn == 15) {
                    return Err(unsupported("PC used as a multiply operand", pc));
                }
                let mut r = self.regs[usize::from(rm)].wrapping_mul(self.regs[usize::from(rs)]);
                if accumulate {
                    r = r.wrapping_add(self.regs[usize::from(rn)]);
                }
                self.regs[usize::from(rd)] = r;
                if set_flags {
                    self.set_nz(r);
                }
            }
            Inst::MulLong {
                signed,
                accumulate,
                set_flags,
                rd_hi,
                rd_lo,
                rs,
                rm,
            } => {
                if [rd_hi, rd_lo, rm, rs].contains(&15) || rd_hi == rd_lo {
                    return Err(unsupported("unpredictable long multiply operands", pc));
                }
                let (a, b) = (self.regs[usize::from(rm)], self.regs[usize::from(rs)]);
                let mut r = if signed {
                    (i64::from(a as i32) * i64::from(b as i32)) as u64
                } else {
                    u64::from(a) * u64::from(b)
                };
                if accumulate {
                    let acc = (u64::from(self.regs[usize::from(rd_hi)]) << 32)
                        | u64::from(self.regs[usize::from(rd_lo)]);
                    r = r.wrapping_add(acc);
                }
                self.regs[usize::from(rd_lo)] = r as u32;
                self.regs[usize::from(rd_hi)] = (r >> 32) as u32;
                if set_flags {
                    self.n = r >> 63 != 0;
                    self.z = r == 0;
                }
            }
            Inst::Clz { rd, rm } => {
                if rd == 15 || rm == 15 {
                    return Err(unsupported("PC used with CLZ", pc));
                }
                self.regs[usize::from(rd)] = self.regs[usize::from(rm)].leading_zeros();
            }
            Inst::LoadStore {
                load,
                kind,
                pre,
                up,
                writeback,
                unprivileged: _,
                rn,
                rd,
                offset,
            } => {
                self.exec_single(
                    mem,
                    &mut next_pc,
                    load,
                    kind,
                    pre,
                    up,
                    writeback,
                    rn,
                    rd,
                    offset,
                )?;
            }
            Inst::Block {
                load,
                pre,
                up,
                user,
                writeback,
                rn,
                regs,
            } => {
                self.exec_block(mem, &mut next_pc, load, pre, up, user, writeback, rn, regs)?;
            }
            Inst::Branch { link, offset } => {
                if link {
                    self.regs[14] = pc.wrapping_add(4);
                }
                let target = pc.wrapping_add(8).wrapping_add(offset as u32);
                self.branch(&mut next_pc, target, false);
            }
            Inst::BranchExchange { link, rm } => {
                let target = self.read(rm, 8);
                if link {
                    self.regs[14] = pc.wrapping_add(4);
                }
                self.branch(&mut next_pc, target, true);
            }
            Inst::BlxImm { offset } => {
                self.regs[14] = pc.wrapping_add(4);
                let target = pc.wrapping_add(8).wrapping_add(offset as u32);
                self.thumb = true;
                next_pc = target & !1;
            }
            Inst::Swi { imm } => event = StepEvent::Svc(imm),
            Inst::Hint { .. } => {}
        }
        self.regs[15] = next_pc;
        Ok(event)
    }

    fn exec_dp(
        &mut self,
        next_pc: &mut u32,
        op: DpOp,
        s: bool,
        rn: u8,
        rd: u8,
        op2: Operand2,
    ) -> Result<()> {
        let pc = self.regs[15];
        let bias = if matches!(op2, Operand2::RegReg { .. }) {
            12
        } else {
            8
        };
        let a = self.read(rn, bias);
        let (b, shifter_carry) = match op2 {
            Operand2::Imm { imm8, rotate } => {
                let v = u32::from(imm8).rotate_right(u32::from(rotate) * 2);
                (v, if rotate == 0 { self.c } else { v >> 31 == 1 })
            }
            Operand2::RegImm { rm, shift, amount } => {
                self.shift_imm(shift, self.read(rm, 8), u32::from(amount))
            }
            Operand2::RegReg { rm, shift, rs } => {
                self.shift_reg(shift, self.read(rm, 12), self.read(rs, 12) & 0xFF)
            }
        };
        if rd == 15 && s && !op.is_test() {
            return Err(unsupported(
                "exception return through SPSR is not implemented",
                pc,
            ));
        }
        let c = self.c;
        let (result, flags): (u32, Option<(bool, bool)>) = match op {
            DpOp::And | DpOp::Tst => (a & b, None),
            DpOp::Eor | DpOp::Teq => (a ^ b, None),
            DpOp::Orr => (a | b, None),
            DpOp::Bic => (a & !b, None),
            DpOp::Mov => (b, None),
            DpOp::Mvn => (!b, None),
            DpOp::Add | DpOp::Cmn => arith(a, b, false),
            DpOp::Adc => arith(a, b, c),
            DpOp::Sub | DpOp::Cmp => arith(a, !b, true),
            DpOp::Sbc => arith(a, !b, c),
            DpOp::Rsb => arith(b, !a, true),
            DpOp::Rsc => arith(b, !a, c),
        };
        if s {
            self.set_nz(result);
            match flags {
                Some((carry, overflow)) => {
                    self.c = carry;
                    self.v = overflow;
                }
                None => self.c = shifter_carry,
            }
        }
        if !op.is_test() {
            // Data-processing writes to PC do not interwork on ARMv6.
            self.write_reg(next_pc, rd, result, false);
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn exec_single(
        &mut self,
        mem: &mut dyn Memory,
        next_pc: &mut u32,
        load: bool,
        kind: MemKind,
        pre: bool,
        up: bool,
        writeback: bool,
        rn: u8,
        rd: u8,
        offset: MemOffset,
    ) -> Result<()> {
        let pc = self.regs[15];
        if writeback && rn == 15 {
            return Err(unsupported("writeback with PC as base", pc));
        }
        if load && writeback && rn == rd {
            return Err(unsupported(
                "load with writeback to its own base is unpredictable",
                pc,
            ));
        }
        let base = self.read(rn, 8);
        let off = match offset {
            MemOffset::Imm(i) => u32::from(i),
            MemOffset::Reg { rm, shift, amount } => {
                self.shift_imm(shift, self.read(rm, 8), u32::from(amount)).0
            }
        };
        let moved = if up {
            base.wrapping_add(off)
        } else {
            base.wrapping_sub(off)
        };
        let addr = if pre { moved } else { base };

        if kind == MemKind::Double {
            if !rd.is_multiple_of(2) || rd >= 14 {
                return Err(unsupported("LDRD/STRD need an even register below r14", pc));
            }
            if load {
                let lo = mem.read_u32(addr)?;
                let hi = mem.read_u32(addr.wrapping_add(4))?;
                self.regs[usize::from(rd)] = lo;
                self.regs[usize::from(rd) + 1] = hi;
            } else {
                mem.write_u32(addr, self.regs[usize::from(rd)])?;
                mem.write_u32(addr.wrapping_add(4), self.regs[usize::from(rd) + 1])?;
            }
        } else if load {
            let value = match kind {
                MemKind::Word => mem.read_u32(addr)?,
                MemKind::Byte => u32::from(mem.read_u8(addr)?),
                MemKind::Half => u32::from(mem.read_u16(addr)?),
                MemKind::SignedByte => i32::from(mem.read_u8(addr)? as i8) as u32,
                MemKind::SignedHalf => i32::from(mem.read_u16(addr)? as i16) as u32,
                MemKind::Double => unreachable!("handled above"),
            };
            if rd == 15 && kind != MemKind::Word {
                return Err(unsupported("narrow load into PC is unpredictable", pc));
            }
            self.write_reg(next_pc, rd, value, true);
        } else {
            if rd == 15 {
                return Err(unsupported(
                    "storing PC has an implementation-defined value",
                    pc,
                ));
            }
            let v = self.regs[usize::from(rd)];
            match kind {
                MemKind::Word => mem.write_u32(addr, v)?,
                MemKind::Byte => mem.write_u8(addr, v as u8)?,
                MemKind::Half => mem.write_u16(addr, v as u16)?,
                _ => return Err(unsupported("signed stores do not exist", pc)),
            }
        }
        if writeback {
            self.regs[usize::from(rn)] = moved;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn exec_block(
        &mut self,
        mem: &mut dyn Memory,
        next_pc: &mut u32,
        load: bool,
        pre: bool,
        up: bool,
        user: bool,
        writeback: bool,
        rn: u8,
        regs: u16,
    ) -> Result<()> {
        let pc = self.regs[15];
        if user {
            return Err(unsupported("LDM/STM with the S bit is not implemented", pc));
        }
        if rn == 15 {
            return Err(unsupported("PC as block-transfer base", pc));
        }
        if regs == 0 {
            return Err(unsupported("empty register list is unpredictable", pc));
        }
        if !load && regs & (1 << 15) != 0 {
            return Err(unsupported(
                "storing PC has an implementation-defined value",
                pc,
            ));
        }
        let n = regs.count_ones() * 4;
        let base = self.regs[usize::from(rn)];
        let (start, new_base) = match (up, pre) {
            (true, false) => (base, base.wrapping_add(n)),
            (true, true) => (base.wrapping_add(4), base.wrapping_add(n)),
            (false, false) => (base.wrapping_sub(n).wrapping_add(4), base.wrapping_sub(n)),
            (false, true) => (base.wrapping_sub(n), base.wrapping_sub(n)),
        };
        let mut addr = start;
        if load {
            let mut values = [0u32; 16];
            for r in (0..16).filter(|r| regs & (1 << r) != 0) {
                values[r] = mem.read_u32(addr)?;
                addr = addr.wrapping_add(4);
            }
            for r in (0..15).filter(|r| regs & (1 << r) != 0) {
                self.regs[r] = values[r];
            }
            if writeback && regs & (1 << rn) == 0 {
                self.regs[usize::from(rn)] = new_base;
            }
            if regs & (1 << 15) != 0 {
                self.branch(next_pc, values[15], true);
            }
        } else {
            for r in (0..16).filter(|r| regs & (1 << r) != 0) {
                mem.write_u32(addr, self.regs[r])?;
                addr = addr.wrapping_add(4);
            }
            if writeback {
                self.regs[usize::from(rn)] = new_base;
            }
        }
        Ok(())
    }
}

fn arith(a: u32, b: u32, carry_in: bool) -> (u32, Option<(bool, bool)>) {
    let (r, c, v) = add_with_carry(a, b, carry_in);
    (r, Some((c, v)))
}
