//! Reference interpreter for the implemented ARM-mode subset.
//!
//! Timing is not modelled yet. Behaviours the architecture leaves unpredictable (writeback with
//! `rd == rn` on loads, PC as a multiply operand, ...) return `UnsupportedInstruction` instead of
//! picking an arbitrary result.

use crate::Decoded;
use crate::decode::{
    Condition, DpOp, DualMulOp, ExSize, ExtKind, HalfMulOp, Inst, MemKind, MemOffset, Operand2,
    ParKind, ParOp, RevOp, SatArithOp, Shift, decode,
};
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
///
/// The fields are laid out in the order written: translated code (`kitsune-jit`) reads and
/// writes them by their offsets.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[repr(C)]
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
    /// Sticky saturation flag (Q).
    pub q: bool,
    /// Greater-than-or-equal flags GE[3:0] (set by parallel arithmetic, not yet implemented).
    pub ge: u8,
    /// Value read by `MRC p15, 0, Rt, c13, c0, 3` (the kernel sets it per thread).
    pub tls: u32,
    /// Local exclusive monitor: address and size in bytes of the last `LDREX*`.
    pub exclusive: Option<(u32, u8)>,
    /// VFP register file and control registers.
    pub vfp: crate::vfp::Vfp,
}

kitsune_memory::impl_state!(Cpu {
    regs,
    n,
    z,
    c,
    v,
    thumb,
    q,
    ge,
    tls,
    exclusive,
    vfp
});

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

/// Decoding is a pure function of the instruction bits, so decoded instructions are cached in
/// small direct-mapped tables (programs run the same code over and over). One cache serves every
/// thread of a process.
pub struct DecodeCache {
    arm: Vec<Option<(u32, Decoded)>>,
    thumb: Vec<Option<(u64, (Decoded, u8))>>,
    /// Instructions by address, each valid while the memory's code epoch is the one it was
    /// stored under; saves fetching and hashing the instruction word.
    by_pc: Vec<Option<Slot>>,
    epoch: u64,
    /// When set, the number of times each address was executed (a debugging aid).
    pub coverage: Option<std::collections::HashMap<u32, u64>>,
    /// Program counters to record when executed (a debugging aid). The hit is recorded by the
    /// interpreter itself, so tracing does not change the execution granularity.
    pub trace_pcs: Vec<u32>,
    /// Traced program-counter hits gathered since the last drain.
    pub trace_hits: Vec<TraceHit>,
}

/// A traced program counter that executed, with the CPU state on entry.
#[derive(Debug, Clone)]
pub struct TraceHit {
    /// The traced program counter.
    pub pc: u32,
    /// Link register on entry.
    pub lr: u32,
    /// Stack pointer on entry.
    pub sp: u32,
    /// General-purpose registers on entry.
    pub regs: [u32; 16],
    /// The first words at the stack pointer, to read return addresses from.
    pub stack: Vec<u32>,
}

const DECODE_CACHE: usize = 1 << 14;
/// Entries of the by-address cache. ARM instructions are indexed by word, so two of them share
/// an entry only when they are a megabyte apart; a game's code is several megabytes of which a
/// few hundred kilobytes run in any one scene.
const PC_CACHE: usize = 1 << 18;

/// One instruction of the by-address cache.
#[derive(Clone, Copy)]
struct Slot {
    /// Address of the instruction, with bit 0 set in Thumb state.
    tag: u32,
    /// The code epoch it was stored under (its low 31 bits) above one bit that is set when the
    /// instruction is four bytes long.
    stamp: u32,
    decoded: Decoded,
}

/// Where the instruction at `pc` lives in the by-address cache. Thumb instructions take the
/// upper half first, away from where ARM code of the same region lands.
#[inline(always)]
fn pc_slot(pc: u32, thumb: bool) -> usize {
    let index = if thumb {
        (pc >> 1) ^ (PC_CACHE as u32 >> 1)
    } else {
        pc >> 2
    };
    (index as usize) & (PC_CACHE - 1)
}

/// The stamp of an instruction `size` bytes long stored under `epoch`.
#[inline(always)]
fn stamp(epoch: u64, size: u8) -> u32 {
    ((epoch as u32) << 1) | u32::from(size == 4)
}

impl Default for DecodeCache {
    fn default() -> Self {
        Self {
            arm: vec![None; DECODE_CACHE],
            thumb: vec![None; DECODE_CACHE],
            by_pc: vec![None; PC_CACHE],
            epoch: u64::MAX,
            coverage: None,
            trace_pcs: Vec::new(),
            trace_hits: Vec::new(),
        }
    }
}

fn arm_slot(word: u32) -> usize {
    ((word ^ (word >> 14) ^ (word >> 7)) as usize) & (DECODE_CACHE - 1)
}

fn thumb_slot(key: u64) -> usize {
    ((key ^ (key >> 13) ^ (key >> 29)) as usize) & (DECODE_CACHE - 1)
}

/// For each condition (in encoding order), the set of flag combinations `n << 3 | z << 2 | c << 1
/// | v` that satisfy it, as a bit mask.
const CONDITION_ROWS: [u16; 15] = {
    let mut rows = [0u16; 15];
    let mut flags = 0;
    while flags < 16 {
        let (n, z, c, v) = (
            flags & 8 != 0,
            flags & 4 != 0,
            flags & 2 != 0,
            flags & 1 != 0,
        );
        let pass = [
            z,
            !z,
            c,
            !c,
            n,
            !n,
            v,
            !v,
            c && !z,
            !c || z,
            n == v,
            n != v,
            !z && n == v,
            z || n != v,
            true,
        ];
        let mut k = 0;
        while k < 15 {
            if pass[k] {
                rows[k] |= 1 << flags;
            }
            k += 1;
        }
        flags += 1;
    }
    rows
};

thread_local! {
    /// Used by [`Cpu::step`], for callers that do not keep a [`DecodeCache`] of their own.
    static SHARED: std::cell::RefCell<DecodeCache> = std::cell::RefCell::new(DecodeCache::default());
}

impl Cpu {
    /// Creates a CPU at `pc` with all other state zero.
    pub fn new(pc: u32) -> Self {
        let mut cpu = Self::default();
        cpu.regs[15] = pc;
        cpu
    }

    #[inline(always)]
    fn passes(&self, cond: Condition) -> bool {
        // One table lookup instead of a branch per condition: bit `nzcv` of the condition's row.
        let nzcv = (u32::from(self.n) << 3)
            | (u32::from(self.z) << 2)
            | (u32::from(self.c) << 1)
            | u32::from(self.v);
        (CONDITION_ROWS[cond as usize] >> nzcv) & 1 != 0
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

    #[inline]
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
        }
        *next_pc = target & if self.thumb { !1 } else { !3 };
    }

    fn write_reg(&mut self, next_pc: &mut u32, rd: u8, value: u32, interwork: bool) {
        if rd == 15 {
            self.branch(next_pc, value, interwork);
        } else {
            self.regs[usize::from(rd)] = value;
        }
    }

    fn bias(&self) -> u32 {
        if self.thumb { 4 } else { 8 }
    }

    /// Value written to LR by a branch with link: the next instruction, with bit 0 set in Thumb.
    fn link_address(&self, pc: u32, size: u32) -> u32 {
        if self.thumb {
            pc.wrapping_add(size) | 1
        } else {
            pc.wrapping_add(4)
        }
    }

    /// Executes one instruction.
    pub fn step<M: Memory + ?Sized>(&mut self, mem: &mut M) -> Result<StepEvent> {
        SHARED.with(|c| self.step_with(mem, &mut c.borrow_mut()))
    }

    /// Executes up to `limit` instructions, stopping early after a supervisor call. Returns the
    /// number of instructions executed (a supervisor call counts as one) and the call's number if
    /// that is why it stopped.
    pub fn run_steps<M: Memory + ?Sized>(
        &mut self,
        mem: &mut M,
        cache: &mut DecodeCache,
        limit: u64,
    ) -> (u64, Result<Option<u32>>) {
        let mut done = 0;
        // With no debugging aid active and a memory that can tell when code changes, most
        // instructions come straight from the by-address cache: the loop below does only that,
        // and leaves everything else to `step_with`.
        let plain =
            cache.trace_pcs.is_empty() && cache.coverage.is_none() && !mem.wants_cpu_state();
        while plain && done < limit {
            let pc = self.regs[15];
            match self.step_cached(mem, cache, pc) {
                Ok(StepEvent::Executed) => done += 1,
                Ok(StepEvent::Svc(n)) => return (done + 1, Ok(Some(n))),
                Err(e) => return (done, Err(e)),
            }
        }
        while done < limit {
            match self.step_with(mem, cache) {
                Ok(StepEvent::Executed) => done += 1,
                Ok(StepEvent::Svc(n)) => return (done + 1, Ok(Some(n))),
                Err(e) => return (done, Err(e)),
            }
        }
        (done, Ok(None))
    }

    /// Like [`Cpu::run_steps`], also stopping as soon as the next instruction is the one at
    /// `target` (after at least one instruction). The caller tells the two apart by the PC.
    pub fn run_until_pc<M: Memory + ?Sized>(
        &mut self,
        mem: &mut M,
        cache: &mut DecodeCache,
        limit: u64,
        target: u32,
    ) -> (u64, Result<Option<u32>>) {
        let mut done = 0;
        let plain =
            cache.trace_pcs.is_empty() && cache.coverage.is_none() && !mem.wants_cpu_state();
        while done < limit {
            let step = if plain {
                self.step_cached(mem, cache, self.regs[15])
            } else {
                self.step_with(mem, cache)
            };
            match step {
                Ok(StepEvent::Executed) => done += 1,
                Ok(StepEvent::Svc(n)) => return (done + 1, Ok(Some(n))),
                Err(e) => return (done, Err(e)),
            }
            if self.regs[15] == target {
                break;
            }
        }
        (done, Ok(None))
    }

    /// Executes the instruction at `pc`, the current one, straight from the by-address cache
    /// when it is there and the code has not changed since; through [`Cpu::step_with`]
    /// otherwise. Only for when no debugging aid is active.
    #[inline(always)]
    fn step_cached<M: Memory + ?Sized>(
        &mut self,
        mem: &mut M,
        cache: &mut DecodeCache,
        pc: u32,
    ) -> Result<StepEvent> {
        match (cache.by_pc[pc_slot(pc, self.thumb)], mem.code_epoch()) {
            (Some(slot), Some(epoch))
                if slot.tag == (pc | u32::from(self.thumb))
                    && slot.stamp >> 1 == (epoch as u32) << 1 >> 1
                    && epoch == cache.epoch =>
            {
                // In ARM state the next address does not have to wait for the cache entry.
                if self.thumb {
                    self.execute(mem, pc, slot.decoded, 2 + 2 * (slot.stamp & 1) as u8)
                } else {
                    self.execute(mem, pc, slot.decoded, 4)
                }
            }
            _ => self.step_with(mem, cache),
        }
    }

    /// Like [`Cpu::step`], decoding through `cache`.
    pub fn step_with<M: Memory + ?Sized>(
        &mut self,
        mem: &mut M,
        cache: &mut DecodeCache,
    ) -> Result<StepEvent> {
        let pc = self.regs[15];
        if !cache.trace_pcs.is_empty() && cache.trace_pcs.contains(&pc) {
            let sp = self.regs[13];
            let stack = (0..96u32)
                .map(|i| mem.read_u32(sp.wrapping_add(i * 4)).unwrap_or(0))
                .collect();
            cache.trace_hits.push(TraceHit {
                pc,
                lr: self.regs[14],
                sp,
                regs: self.regs,
                stack,
            });
        }
        mem.note_cpu_state(pc, self.regs[14], self.regs[13]);
        if let Some(c) = cache.coverage.as_mut() {
            *c.entry(pc).or_default() += 1;
        }
        let epoch = mem.code_epoch();
        let tag = pc | u32::from(self.thumb);
        let pc_slot = pc_slot(pc, self.thumb);
        if let Some(e) = epoch {
            if cache.epoch != e {
                // Entries of older epochs are told apart by their stamps; those only hold the
                // epoch's low bits, so the table is emptied when the higher ones change.
                if (cache.epoch ^ e) >> 31 != 0 {
                    cache.by_pc.fill(None);
                }
                cache.epoch = e;
            } else if let Some(slot) = cache.by_pc[pc_slot]
                && slot.tag == tag
                && slot.stamp >> 1 == (e as u32) << 1 >> 1
            {
                return self.execute(mem, pc, slot.decoded, 2 + 2 * (slot.stamp & 1) as u8);
            }
        }
        let (decoded, size) = if self.thumb {
            let hw = mem.fetch_u16(pc)?;
            let second = if crate::thumb::is_pair_prefix(hw) {
                mem.fetch_u16(pc.wrapping_add(2)).ok()
            } else {
                None
            };
            let key = u64::from(hw)
                | (u64::from(second.unwrap_or(0)) << 16)
                | (u64::from(second.is_some()) << 32);
            let slot = thumb_slot(key);
            match cache.thumb[slot] {
                Some((k, hit)) if k == key => hit,
                _ => {
                    let d = crate::thumb::decode_thumb(hw, second)
                        .map_err(|e| e.with_context("pc", format!("{pc:#010x}")))?;
                    cache.thumb[slot] = Some((key, d));
                    d
                }
            }
        } else {
            let word = mem.fetch_u32(pc)?;
            let slot = arm_slot(word);
            match cache.arm[slot] {
                Some((w, hit)) if w == word => (hit, 4),
                _ => {
                    let d =
                        decode(word).map_err(|e| e.with_context("pc", format!("{pc:#010x}")))?;
                    cache.arm[slot] = Some((word, d));
                    (d, 4)
                }
            }
        };
        if let Some(e) = epoch {
            cache.by_pc[pc_slot] = Some(Slot {
                tag,
                stamp: stamp(e, size),
                decoded,
            });
        }
        self.execute(mem, pc, decoded, size)
    }

    /// Executes one already-decoded ARM-state instruction that was fetched from `pc`, as
    /// [`Cpu::step`] would: for a caller that keeps decoded instructions itself.
    pub fn execute_decoded<M: Memory + ?Sized>(
        &mut self,
        mem: &mut M,
        pc: u32,
        decoded: Decoded,
    ) -> Result<StepEvent> {
        self.execute(mem, pc, decoded, 4)
    }

    /// Executes one already-decoded instruction that was fetched from `pc`.
    #[inline(always)]
    fn execute<M: Memory + ?Sized>(
        &mut self,
        mem: &mut M,
        pc: u32,
        decoded: Decoded,
        size: u8,
    ) -> Result<StepEvent> {
        let size = u32::from(size);
        // Most instructions are unconditional; those skip packing the flags.
        if decoded.cond != Condition::Al && !self.passes(decoded.cond) {
            self.regs[15] = pc.wrapping_add(size);
            return Ok(StepEvent::Executed);
        }
        let mut next_pc = pc.wrapping_add(size);
        let bias = self.bias();
        let mut event = StepEvent::Executed;
        match decoded.inst {
            Inst::DataProc {
                op,
                set_flags,
                rn,
                rd,
                operand2,
            } => {
                // The common shapes (no PC involved, immediate or plainly shifted register) are
                // done here; the rest takes the general route.
                let fast = match operand2 {
                    Operand2::Imm { imm8, rotate } if rd != 15 && rn != 15 => {
                        let v = u32::from(imm8).rotate_right(u32::from(rotate) * 2);
                        Some((v, if rotate == 0 { self.c } else { v >> 31 == 1 }))
                    }
                    Operand2::RegImm { rm, shift, amount } if rd != 15 && rn != 15 && rm != 15 => {
                        let v = self.regs[usize::from(rm)];
                        Some(if amount == 0 && shift == Shift::Lsl {
                            (v, self.c)
                        } else {
                            self.shift_imm(shift, v, u32::from(amount))
                        })
                    }
                    _ => None,
                };
                match fast {
                    Some((b, shifter_carry)) => {
                        let a = self.regs[usize::from(rn)];
                        let c = self.c;
                        let (x, y, carry_in) = match op {
                            DpOp::Add | DpOp::Cmn => (a, b, false),
                            DpOp::Adc => (a, b, c),
                            DpOp::Sub | DpOp::Cmp => (a, !b, true),
                            DpOp::Sbc => (a, !b, c),
                            DpOp::Rsb => (b, !a, true),
                            DpOp::Rsc => (b, !a, c),
                            _ => (0, 0, false),
                        };
                        let (sum, carry, overflow) = add_with_carry(x, y, carry_in);
                        let (result, arithmetic) = match op {
                            DpOp::And | DpOp::Tst => (a & b, false),
                            DpOp::Eor | DpOp::Teq => (a ^ b, false),
                            DpOp::Orr => (a | b, false),
                            DpOp::Bic => (a & !b, false),
                            DpOp::Mov => (b, false),
                            DpOp::Mvn => (!b, false),
                            _ => (sum, true),
                        };
                        if set_flags {
                            self.set_nz(result);
                            if arithmetic {
                                self.c = carry;
                                self.v = overflow;
                            } else {
                                self.c = shifter_carry;
                            }
                        }
                        if !op.is_test() {
                            self.regs[usize::from(rd)] = result;
                        }
                    }
                    None => self.exec_dp(&mut next_pc, op, set_flags, rn, rd, operand2)?,
                }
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
                offset: MemOffset::Imm(imm),
            } if matches!(kind, MemKind::Word | MemKind::Byte | MemKind::Half)
                && rn != 15
                && rd != 15
                && !(writeback && rn == rd) =>
            {
                // Unsigned access at a constant offset from a register: the bulk of all
                // transfers.
                let base = self.regs[usize::from(rn)];
                let moved = if up {
                    base.wrapping_add(u32::from(imm))
                } else {
                    base.wrapping_sub(u32::from(imm))
                };
                let addr = if pre { moved } else { base };
                if load {
                    self.regs[usize::from(rd)] = match kind {
                        MemKind::Word => mem.read_u32(addr)?,
                        MemKind::Byte => u32::from(mem.read_u8(addr)?),
                        _ => u32::from(mem.read_u16(addr)?),
                    };
                } else {
                    let value = self.regs[usize::from(rd)];
                    match kind {
                        MemKind::Word => mem.write_u32(addr, value)?,
                        MemKind::Byte => mem.write_u8(addr, value as u8)?,
                        _ => mem.write_u16(addr, value as u16)?,
                    }
                }
                if writeback {
                    self.regs[usize::from(rn)] = moved;
                }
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
                    self.regs[14] = self.link_address(pc, size);
                }
                let target = pc.wrapping_add(bias).wrapping_add(offset as u32);
                self.branch(&mut next_pc, target, false);
            }
            Inst::BranchExchange { link, rm } => {
                let target = self.read(rm, bias);
                if link {
                    self.regs[14] = self.link_address(pc, size);
                }
                self.branch(&mut next_pc, target, true);
            }
            Inst::BlxImm { offset } => {
                self.regs[14] = self.link_address(pc, size);
                let target = pc.wrapping_add(bias).wrapping_add(offset as u32);
                // From ARM the target is Thumb; from Thumb it is ARM and word aligned.
                self.thumb = !self.thumb;
                next_pc = target & if self.thumb { !1 } else { !3 };
            }
            Inst::Swi { imm } => event = StepEvent::Svc(imm),
            // Floating point is a large share of what a game runs: single-precision arithmetic
            // and loads and stores skip the general route when nothing stands in their way.
            Inst::Vfp {
                op,
                double: false,
                d,
                n,
                m,
            } if self.vfp_runs() => self.vfp_op_f32(op, d, n, m)?,
            Inst::Vfp {
                op,
                double: true,
                d,
                n,
                m,
            } if self.vfp_runs() => self.vfp_op_f64(op, d, n, m)?,
            Inst::VfpMem {
                load,
                double,
                up,
                rn,
                d,
                offset,
            } if self.vfp_enabled() => self.vfp_mem(mem, load, double, up, rn, d, offset)?,
            other => self.exec_extra(mem, other)?,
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
        let bias = self.bias()
            + if matches!(op2, Operand2::RegReg { .. }) {
                4
            } else {
                0
            };
        let a = self.read(rn, bias);
        let (b, shifter_carry) = match op2 {
            Operand2::Imm { imm8, rotate } => {
                let v = u32::from(imm8).rotate_right(u32::from(rotate) * 2);
                (v, if rotate == 0 { self.c } else { v >> 31 == 1 })
            }
            Operand2::RegImm { rm, shift, amount } => {
                self.shift_imm(shift, self.read(rm, self.bias()), u32::from(amount))
            }
            Operand2::RegReg { rm, shift, rs } => {
                self.shift_reg(shift, self.read(rm, bias), self.read(rs, bias) & 0xFF)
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
    fn exec_single<M: Memory + ?Sized>(
        &mut self,
        mem: &mut M,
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
        let base = if rn == 15 {
            // Literal loads use the word-aligned PC (already aligned in ARM state).
            self.read(rn, self.bias()) & !3
        } else {
            self.regs[usize::from(rn)]
        };
        let off = match offset {
            MemOffset::Imm(i) => u32::from(i),
            MemOffset::Reg { rm, shift, amount } => {
                self.shift_imm(shift, self.read(rm, self.bias()), u32::from(amount))
                    .0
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
    fn exec_block<M: Memory + ?Sized>(
        &mut self,
        mem: &mut M,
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
        // Registers go lowest first to ascending addresses.
        let mut left = regs;
        if load {
            // Read everything first so a faulting access changes no register.
            let mut values = [0u32; 16];
            while left != 0 {
                values[left.trailing_zeros() as usize] = mem.read_u32(addr)?;
                addr = addr.wrapping_add(4);
                left &= left - 1;
            }
            let mut left = regs & 0x7FFF;
            while left != 0 {
                let r = left.trailing_zeros() as usize;
                self.regs[r] = values[r];
                left &= left - 1;
            }
            if writeback && regs & (1 << rn) == 0 {
                self.regs[usize::from(rn)] = new_base;
            }
            if regs & (1 << 15) != 0 {
                self.branch(next_pc, values[15], true);
            }
        } else {
            while left != 0 {
                mem.write_u32(addr, self.regs[left.trailing_zeros() as usize])?;
                addr = addr.wrapping_add(4);
                left &= left - 1;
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

fn sat32(v: i64) -> (u32, bool) {
    let c = v.clamp(i64::from(i32::MIN), i64::from(i32::MAX));
    (c as i32 as u32, c != v)
}

/// Saturates `value` to `bits` bits, signed or unsigned. Returns the result and whether it clipped.
fn saturate(value: i64, signed: bool, bits: u32) -> (i64, bool) {
    let (min, max) = if signed {
        (-(1i64 << (bits - 1)), (1i64 << (bits - 1)) - 1)
    } else {
        (0, (1i64 << bits) - 1)
    };
    let c = value.clamp(min, max);
    (c, c != value)
}

fn half(v: u32, top: bool) -> i32 {
    if top {
        (v >> 16) as i16 as i32
    } else {
        v as i16 as i32
    }
}

impl Cpu {
    /// The CPSR as user code sees it (user mode, no privileged bits other than T).
    pub fn cpsr(&self) -> u32 {
        (u32::from(self.n) << 31)
            | (u32::from(self.z) << 30)
            | (u32::from(self.c) << 29)
            | (u32::from(self.v) << 28)
            | (u32::from(self.q) << 27)
            | (u32::from(self.ge & 0xF) << 16)
            | (u32::from(self.thumb) << 5)
            | 0x10
    }

    fn operand(&self, r: u8) -> Result<u32> {
        if r == 15 {
            Err(unsupported(
                "PC used as an operand of a media/DSP instruction",
                self.regs[15],
            ))
        } else {
            Ok(self.regs[usize::from(r)])
        }
    }

    fn dest(&self, r: u8) -> Result<usize> {
        if r == 15 {
            Err(unsupported(
                "PC used as the destination of a media/DSP instruction",
                self.regs[15],
            ))
        } else {
            Ok(usize::from(r))
        }
    }

    fn exec_extra<M: Memory + ?Sized>(&mut self, mem: &mut M, inst: Inst) -> Result<()> {
        let pc = self.regs[15];
        match inst {
            Inst::Hint { .. } | Inst::Pld => {}
            Inst::Parallel {
                kind,
                op,
                rd,
                rn,
                rm,
            } => {
                let (a, b) = (self.operand(rn)?, self.operand(rm)?);
                let (value, ge) = parallel(kind, op, a, b);
                let d = self.dest(rd)?;
                self.regs[d] = value;
                if let Some(ge) = ge {
                    self.ge = ge;
                }
            }
            Inst::Sel { rd, rn, rm } => {
                let (a, b) = (self.operand(rn)?, self.operand(rm)?);
                let mut v = 0u32;
                for lane in 0..4 {
                    let src = if self.ge >> lane & 1 != 0 { a } else { b };
                    v |= src & (0xFF << (lane * 8));
                }
                let d = self.dest(rd)?;
                self.regs[d] = v;
            }
            Inst::Usad8 { rd, ra, rm, rn } => {
                let (a, b) = (self.operand(rn)?, self.operand(rm)?);
                let mut sum = 0u32;
                for lane in 0..4 {
                    let (x, y) = ((a >> (lane * 8)) & 0xFF, (b >> (lane * 8)) & 0xFF);
                    sum += x.abs_diff(y);
                }
                if ra != 15 {
                    sum = sum.wrapping_add(self.operand(ra)?);
                }
                let d = self.dest(rd)?;
                self.regs[d] = sum;
            }
            Inst::MulHigh {
                sub,
                round,
                rd,
                ra,
                rm,
                rn,
            } => {
                let product =
                    i64::from(self.operand(rn)? as i32) * i64::from(self.operand(rm)? as i32);
                let acc = if ra == 15 {
                    0
                } else {
                    i64::from(self.operand(ra)? as i32) << 32
                };
                let mut total = if sub {
                    acc.wrapping_sub(product)
                } else {
                    acc.wrapping_add(product)
                };
                if round {
                    total = total.wrapping_add(0x8000_0000);
                }
                let d = self.dest(rd)?;
                self.regs[d] = (total >> 32) as u32;
            }
            Inst::DualMulLong {
                sub,
                swap,
                rd_hi,
                rd_lo,
                rm,
                rn,
            } => {
                if rd_hi == rd_lo {
                    return Err(unsupported(
                        "SMLALD/SMLSLD with RdHi == RdLo is unpredictable",
                        pc,
                    ));
                }
                let a = self.operand(rn)?;
                let mut b = self.operand(rm)?;
                if swap {
                    b = b.rotate_right(16);
                }
                let p1 = i64::from(half(a, false)) * i64::from(half(b, false));
                let p2 = i64::from(half(a, true)) * i64::from(half(b, true));
                let (hi, lo) = (self.dest(rd_hi)?, self.dest(rd_lo)?);
                let acc = ((u64::from(self.regs[hi]) << 32) | u64::from(self.regs[lo])) as i64;
                let r = acc.wrapping_add(if sub { p1 - p2 } else { p1 + p2 }) as u64;
                self.regs[lo] = r as u32;
                self.regs[hi] = (r >> 32) as u32;
            }
            Inst::AddPcSp { rd, sp, imm } => {
                let base = if sp {
                    self.regs[13]
                } else {
                    self.regs[15].wrapping_add(self.bias()) & !3
                };
                self.regs[usize::from(rd)] = base.wrapping_add(u32::from(imm));
            }
            Inst::Clrex => self.exclusive = None,
            Inst::Vfp { .. }
            | Inst::VfpMem { .. }
            | Inst::VfpBlock { .. }
            | Inst::VfpMovCore { .. }
            | Inst::VfpMov64 { .. }
            | Inst::VfpMrs { .. }
            | Inst::VfpMsr { .. } => self.exec_vfp(mem, inst)?,
            Inst::Extend {
                signed,
                kind,
                rd,
                rn,
                rm,
                rotate,
            } => {
                let rot = self.operand(rm)?.rotate_right(u32::from(rotate));
                let add = match rn {
                    Some(r) => self.operand(r)?,
                    None => 0,
                };
                let value = match kind {
                    ExtKind::Byte => {
                        let e = if signed {
                            rot as u8 as i8 as i32 as u32
                        } else {
                            rot & 0xFF
                        };
                        e.wrapping_add(add)
                    }
                    ExtKind::Half => {
                        let e = if signed {
                            rot as u16 as i16 as i32 as u32
                        } else {
                            rot & 0xFFFF
                        };
                        e.wrapping_add(add)
                    }
                    ExtKind::Byte16 => {
                        let ext = |b: u8| {
                            if signed {
                                b as i8 as i16 as u16
                            } else {
                                u16::from(b)
                            }
                        };
                        let lo = ext(rot as u8).wrapping_add(add as u16);
                        let hi = ext((rot >> 16) as u8).wrapping_add((add >> 16) as u16);
                        (u32::from(hi) << 16) | u32::from(lo)
                    }
                };
                let d = self.dest(rd)?;
                self.regs[d] = value;
            }
            Inst::Rev { op, rd, rm } => {
                let v = self.operand(rm)?;
                let d = self.dest(rd)?;
                self.regs[d] = match op {
                    RevOp::Rev => v.swap_bytes(),
                    RevOp::Rev16 => ((v & 0x00FF_00FF) << 8) | ((v >> 8) & 0x00FF_00FF),
                    RevOp::Revsh => (v as u16).swap_bytes() as i16 as i32 as u32,
                };
            }
            Inst::Pkh {
                top_bottom,
                rd,
                rn,
                rm,
                shift,
            } => {
                let (a, b) = (self.operand(rn)?, self.operand(rm)?);
                let d = self.dest(rd)?;
                self.regs[d] = if top_bottom {
                    let sh = if shift == 0 { 31 } else { u32::from(shift) };
                    (a & 0xFFFF_0000) | ((((b as i32) >> sh) as u32) & 0xFFFF)
                } else {
                    (a & 0xFFFF) | ((b << shift) & 0xFFFF_0000)
                };
            }
            Inst::Sat {
                signed,
                sixteen,
                sat_imm,
                rd,
                rn,
                asr,
                shift,
            } => {
                let v = self.operand(rn)?;
                let d = self.dest(rd)?;
                let n = u32::from(sat_imm) + u32::from(signed);
                if sixteen {
                    let (lo, s1) = saturate(i64::from(v as i16), signed, n);
                    let (hi, s2) = saturate(i64::from((v >> 16) as i16), signed, n);
                    self.regs[d] = (u32::from(hi as u16) << 16) | u32::from(lo as u16);
                    self.q |= s1 | s2;
                } else {
                    let operand = if asr {
                        let sh = if shift == 0 { 31 } else { u32::from(shift) };
                        i64::from((v as i32) >> sh)
                    } else {
                        i64::from((v << shift) as i32)
                    };
                    let (r, s) = saturate(operand, signed, n);
                    self.regs[d] = r as i32 as u32;
                    self.q |= s;
                }
            }
            Inst::SatArith { op, rd, rm, rn } => {
                let (m, n) = (
                    i64::from(self.operand(rm)? as i32),
                    i64::from(self.operand(rn)? as i32),
                );
                let d = self.dest(rd)?;
                let (n, doubled_sat) = match op {
                    SatArithOp::Qdadd | SatArithOp::Qdsub => {
                        let (r, s) = sat32(n * 2);
                        (i64::from(r as i32), s)
                    }
                    _ => (n, false),
                };
                let sum = match op {
                    SatArithOp::Qadd | SatArithOp::Qdadd => m + n,
                    SatArithOp::Qsub | SatArithOp::Qdsub => m - n,
                };
                let (r, s) = sat32(sum);
                self.regs[d] = r;
                self.q |= s | doubled_sat;
            }
            Inst::HalfMul {
                op,
                rd,
                rn,
                rs,
                rm,
                x,
                y,
            } => {
                let (vm, vs) = (self.operand(rm)?, self.operand(rs)?);
                match op {
                    HalfMulOp::Smla | HalfMulOp::Smul => {
                        let prod = half(vm, x) * half(vs, y);
                        let acc = if op == HalfMulOp::Smla {
                            i64::from(self.operand(rn)? as i32)
                        } else {
                            0
                        };
                        let (r, s) = sat_free_add(i64::from(prod), acc);
                        let d = self.dest(rd)?;
                        self.regs[d] = r;
                        self.q |= s && op == HalfMulOp::Smla;
                    }
                    HalfMulOp::Smlaw | HalfMulOp::Smulw => {
                        let prod = (i64::from(vm as i32) * i64::from(half(vs, y))) >> 16;
                        let acc = if op == HalfMulOp::Smlaw {
                            i64::from(self.operand(rn)? as i32)
                        } else {
                            0
                        };
                        let (r, s) = sat_free_add(prod, acc);
                        let d = self.dest(rd)?;
                        self.regs[d] = r;
                        self.q |= s && op == HalfMulOp::Smlaw;
                    }
                    HalfMulOp::Smlal => {
                        if rd == rn {
                            return Err(unsupported(
                                "SMLALxy with RdHi == RdLo is unpredictable",
                                pc,
                            ));
                        }
                        let (hi, lo) = (self.dest(rd)?, self.dest(rn)?);
                        let prod = i64::from(half(vm, x) * half(vs, y));
                        let acc =
                            ((u64::from(self.regs[hi]) << 32) | u64::from(self.regs[lo])) as i64;
                        let r = acc.wrapping_add(prod) as u64;
                        self.regs[lo] = r as u32;
                        self.regs[hi] = (r >> 32) as u32;
                    }
                }
            }
            Inst::DualMul {
                op,
                rd,
                ra,
                rm,
                rn,
                swap,
            } => {
                let a = self.operand(rn)?;
                let mut b = self.operand(rm)?;
                if swap {
                    b = b.rotate_right(16);
                }
                let p1 = i64::from(half(a, false)) * i64::from(half(b, false));
                let p2 = i64::from(half(a, true)) * i64::from(half(b, true));
                let combined = if op == DualMulOp::Smlad {
                    p1 + p2
                } else {
                    p1 - p2
                };
                let mut sat = combined != i64::from(combined as i32);
                let mut total = i64::from(combined as i32);
                if ra != 15 {
                    let acc = i64::from(self.operand(ra)? as i32);
                    let sum = total + acc;
                    sat |= sum != i64::from(sum as i32);
                    total = sum;
                }
                let d = self.dest(rd)?;
                self.regs[d] = total as u32;
                self.q |= sat;
            }
            Inst::Umaal {
                rd_hi,
                rd_lo,
                rs,
                rm,
            } => {
                if rd_hi == rd_lo {
                    return Err(unsupported("UMAAL with RdHi == RdLo is unpredictable", pc));
                }
                let (hi, lo) = (self.dest(rd_hi)?, self.dest(rd_lo)?);
                let r = u64::from(self.operand(rm)?) * u64::from(self.operand(rs)?)
                    + u64::from(self.regs[lo])
                    + u64::from(self.regs[hi]);
                self.regs[lo] = r as u32;
                self.regs[hi] = (r >> 32) as u32;
            }
            Inst::Exclusive {
                load,
                size,
                rn,
                rd,
                rt,
            } => self.exec_exclusive(mem, load, size, rn, rd, rt)?,
            Inst::Mrs { rd } => {
                let d = self.dest(rd)?;
                self.regs[d] = self.cpsr();
            }
            Inst::Msr { mask, rm } => {
                if mask & 0b0011 != 0 {
                    return Err(unsupported(
                        "MSR to privileged CPSR fields in user mode",
                        pc,
                    ));
                }
                let v = self.operand(rm)?;
                if mask & 0b1000 != 0 {
                    self.n = v >> 31 != 0;
                    self.z = v >> 30 & 1 != 0;
                    self.c = v >> 29 & 1 != 0;
                    self.v = v >> 28 & 1 != 0;
                    self.q = v >> 27 & 1 != 0;
                }
                if mask & 0b0100 != 0 {
                    self.ge = ((v >> 16) & 0xF) as u8;
                }
            }
            Inst::CoprocReg {
                load,
                cp,
                opc1,
                crn,
                rt,
                crm,
                opc2,
            } => {
                if cp != 15 {
                    return Err(unsupported(
                        "coprocessor register access other than CP15",
                        pc,
                    ));
                }
                match (load, opc1, crn, crm, opc2) {
                    // Thread ID register (user read-only).
                    (true, 0, 13, 0, 3) => {
                        let d = self.dest(rt)?;
                        self.regs[d] = self.tls;
                    }
                    // Data/instruction barriers and prefetch flush: no effect on this interpreter.
                    (false, 0, 7, 10, 4 | 5) | (false, 0, 7, 5, 4) => {}
                    _ => return Err(unsupported("unsupported CP15 register access", pc)),
                }
            }
            _ => return Err(unsupported("instruction not routed to the interpreter", pc)),
        }
        Ok(())
    }

    fn exec_exclusive<M: Memory + ?Sized>(
        &mut self,
        mem: &mut M,
        load: bool,
        size: ExSize,
        rn: u8,
        rd: u8,
        rt: u8,
    ) -> Result<()> {
        let pc = self.regs[15];
        let addr = self.operand(rn)?;
        let bytes: u8 = match size {
            ExSize::Byte => 1,
            ExSize::Half => 2,
            ExSize::Word => 4,
            ExSize::Double => 8,
        };
        if !addr.is_multiple_of(u32::from(bytes)) {
            return Err(KitsuneError::new(
                ErrorKind::InvalidMemoryAccess,
                "unaligned exclusive access",
            )
            .with_context("address", format!("{addr:#010x}")));
        }
        if load {
            let d = self.dest(rd)?;
            match size {
                ExSize::Byte => self.regs[d] = u32::from(mem.read_u8(addr)?),
                ExSize::Half => self.regs[d] = u32::from(mem.read_u16(addr)?),
                ExSize::Word => self.regs[d] = mem.read_u32(addr)?,
                ExSize::Double => {
                    let (lo, hi) = (mem.read_u32(addr)?, mem.read_u32(addr + 4)?);
                    self.regs[d] = lo;
                    self.regs[d + 1] = hi;
                }
            }
            self.exclusive = Some((addr, bytes));
        } else {
            if rd == rn
                || rd == rt
                || (size == ExSize::Double && usize::from(rd) == usize::from(rt) + 1)
            {
                return Err(unsupported(
                    "STREX status register overlaps its operands",
                    pc,
                ));
            }
            let status = self.dest(rd)?;
            let value = self.operand(rt)?;
            if self.exclusive == Some((addr, bytes)) {
                match size {
                    ExSize::Byte => mem.write_u8(addr, value as u8)?,
                    ExSize::Half => mem.write_u16(addr, value as u16)?,
                    ExSize::Word => mem.write_u32(addr, value)?,
                    ExSize::Double => {
                        mem.write_u32(addr, value)?;
                        mem.write_u32(addr + 4, self.operand(rt + 1)?)?;
                    }
                }
                self.regs[status] = 0;
            } else {
                self.regs[status] = 1;
            }
            self.exclusive = None;
        }
        Ok(())
    }
}

/// Adds `a + b` as 32-bit signed values, returning the wrapped result and whether it overflowed.
fn sat_free_add(a: i64, b: i64) -> (u32, bool) {
    let sum = a + b;
    (sum as u32, sum != i64::from(sum as i32))
}

/// Computes a parallel add/subtract. Returns the result and, for the modular signed and unsigned
/// forms only, the new GE flags.
pub(crate) fn parallel(kind: ParKind, op: ParOp, a: u32, b: u32) -> (u32, Option<u8>) {
    let signed = matches!(
        kind,
        ParKind::Signed | ParKind::SignedSat | ParKind::SignedHalf
    );
    let (width, lanes) = match op {
        ParOp::Add8 | ParOp::Sub8 => (8u32, 4usize),
        _ => (16, 2),
    };
    let mask = (1u64 << width) - 1;
    let lane = |v: u32, i: usize| -> i64 {
        let raw = (u64::from(v) >> (i as u32 * width)) & mask;
        if signed {
            let shift = 64 - width;
            ((raw << shift) as i64) >> shift
        } else {
            raw as i64
        }
    };
    let (mut out, mut ge) = (0u32, 0u8);
    for i in 0..lanes {
        // (source lane of b, add or subtract)
        let (j, add) = match op {
            ParOp::Add16 | ParOp::Add8 => (i, true),
            ParOp::Sub16 | ParOp::Sub8 => (i, false),
            ParOp::Asx => (1 - i, i == 1),
            ParOp::Sax => (1 - i, i == 0),
        };
        let (x, y) = (lane(a, i), lane(b, j));
        let raw = if add { x + y } else { x - y };
        let flag = match kind {
            _ if signed => raw >= 0,
            _ if add => raw >= 1 << width,
            _ => raw >= 0,
        };
        let bits_per_lane = if width == 16 { 2 } else { 1 };
        if flag {
            ge |= (((1u16 << bits_per_lane) - 1) << (i as u32 * bits_per_lane)) as u8;
        }
        let result = match kind {
            ParKind::Signed | ParKind::Unsigned => raw,
            ParKind::SignedSat => raw.clamp(-(1i64 << (width - 1)), (1i64 << (width - 1)) - 1),
            ParKind::UnsignedSat => raw.clamp(0, (1i64 << width) - 1),
            ParKind::SignedHalf | ParKind::UnsignedHalf => raw >> 1,
        };
        out |= ((result as u64 & mask) as u32) << (i as u32 * width);
    }
    (
        out,
        matches!(kind, ParKind::Signed | ParKind::Unsigned).then_some(ge),
    )
}
