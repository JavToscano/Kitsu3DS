//! Turning a run of the game's ARM instructions into host code.
//!
//! The translated code keeps the game's registers and flags where the interpreter keeps them,
//! in the [`Cpu`], and reaches it through a pointer. What it does for an instruction is what
//! `kitsune_arm::Cpu` does for it, in the same order; an instruction this module does not
//! translate is handed to the interpreter by a call, so a block never has to stop for one.
//!
//! Host registers: x19 is the `Cpu`, x20 the context ([`crate::Ctx`]), w21 a value that must
//! outlive a call, x22 the host's flags across one, w23 what is left of the time slice, w8-w15
//! scratch, x16 the address of a helper.

use crate::asm::{Asm, CS, Cond, EQ, FloatOp, MI, NE, Patch, Sh, VS, ZR};
use kitsune_arm::decode::{DpOp, MemKind, MemOffset, Operand2, Shift, VfpOp};
use kitsune_arm::{Condition, Cpu, Decoded, Inst};
use std::mem::offset_of;

/// The block ran to its end and execution goes on somewhere only known then.
pub const DONE: u32 = 0;
/// The block stopped early, after an instruction that the next one does not simply follow.
pub const LEFT: u32 = 1;
/// The block stopped after a supervisor call.
pub const SVC: u32 = 2;
/// The block stopped at an instruction that failed; the error is in the context.
pub const FAILED: u32 = 3;

/// The block was not entered: the time slice has fewer instructions left than it has.
pub const SHORT: u32 = 4;
/// The block ran to its end through a way out that always goes on at the same address: the
/// rest of the value is that way out's number, so that it can be made to jump there itself.
pub const LINK: u32 = 5;

/// What the interpreting helper answers when its instruction ends the block: how many of the
/// block's instructions have run and why it stops.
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
/// The host's flags across a call that would lose them.
const FLAGS: u32 = 22;
/// Instructions left in the time slice. A block takes its length off on the way in and gives
/// back what it did not run if it stops early.
pub const LEFT_IN_SLICE: u32 = 23;

fn reg(r: u8) -> u32 {
    (offset_of!(Cpu, regs) + 4 * usize::from(r)) as u32
}

const THUMB: u32 = offset_of!(Cpu, thumb) as u32;
const N: u32 = offset_of!(Cpu, n) as u32;
const Z: u32 = offset_of!(Cpu, z) as u32;
const C: u32 = offset_of!(Cpu, c) as u32;
const V: u32 = offset_of!(Cpu, v) as u32;

const FPSCR: u32 = offset_of!(Cpu, vfp.fpscr) as u32;
const FPEXC: u32 = offset_of!(Cpu, vfp.fpexc) as u32;

/// Where a single-precision register's bits are in the `Cpu`.
fn single(r: u8) -> u32 {
    (offset_of!(Cpu, vfp.s) + 4 * usize::from(r)) as u32
}

/// What FPSCR must not ask for if floating point is to run: a rounding mode other than to
/// nearest, short vectors or trapped exceptions (the interpreter refuses them).
const FPSCR_UNSUPPORTED: u32 = (3 << 22) | (7 << 16) | 0x1F00;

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
            load,
            kind,
            writeback,
            rn,
            rd,
            offset,
            ..
        } => {
            let plain_offset = match offset {
                MemOffset::Imm(_) => true,
                MemOffset::Reg { rm, shift, amount } => {
                    rm != 15 && !(shift == Shift::Ror && amount == 0)
                }
            };
            let kind_fits = match kind {
                MemKind::Word | MemKind::Byte | MemKind::Half => true,
                MemKind::SignedByte | MemKind::SignedHalf => load,
                MemKind::Double => false,
            };
            plain_offset
                && kind_fits
                && rd != 15
                && !(writeback && rn == 15)
                && !(load && writeback && rn == rd)
        }
        Inst::Block {
            load,
            user,
            rn,
            regs,
            ..
        } => !user && rn != 15 && regs != 0 && (load || regs & 0x8000 == 0),
        Inst::BranchExchange { rm, .. } => rm != 15,
        Inst::Branch { .. } => true,
        Inst::Vfp {
            op, double: false, ..
        } => !matches!(
            op,
            VfpOp::CvtSingleToDouble
                | VfpOp::CvtDoubleToSingle
                | VfpOp::CvtToInt {
                    round_zero: false,
                    ..
                }
        ),
        Inst::VfpMem { .. } => true,
        Inst::VfpBlock { rn, words, .. } => rn != 15 && words != 0,
        Inst::VfpMovCore { rt, .. } => rt != 15,
        Inst::VfpMrs { reg, .. } => reg == 1,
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

/// A transfer's slow way, which sits after the block's straight path: the page was not among
/// those translated code can reach itself, or the access straddles two.
struct Slow {
    /// The jumps that come here, and where to go back to.
    from: [Option<Patch>; 2],
    back: usize,
    index: u32,
    load: bool,
    /// log2 of the bytes transferred.
    width: usize,
    /// The base register still to be updated if a write went through but changed code.
    writeback: Option<u8>,
    /// Whether the game's flags were only in the host's when the transfer ran.
    flags_in_host: bool,
}

/// Where the pages translated code can reach are listed in the context: `(page number, host
/// address)` pairs, [`PAGES`] for reading and then as many for writing.
pub const PAGES_OFFSET: u32 = 64;
/// Pairs in each list.
pub const PAGES: usize = 256;

struct Translator<'a> {
    a: Asm,
    /// Where in the arena this code will sit, and where the way out of translated code is.
    base: usize,
    exit: usize,
    pc: u32,
    /// The host's flags are the game's.
    host_valid: bool,
    /// The flags in the `Cpu` are the game's. One of the two always holds.
    stored: bool,
    slow: Vec<Slow>,
    /// Transfers of several registers that go to the interpreter when their memory is not
    /// one page translated code can reach: the jumps there, where to come back to, and the
    /// instruction's number.
    /// The last says the instruction leaves the game's flags in the host's on the straight
    /// path, so they are put there after the interpreter ran it too.
    several_slow: Vec<(Vec<Patch>, usize, u32, bool)>,
    /// What the code so far has seen about floating point on every way to here, with
    /// nothing since that can have changed it: 1, that it is enabled; 2, also that FPSCR
    /// asks for nothing unsupported.
    vfp_checked: u8,
    /// Jumps taken when a helper says to leave with what it returned.
    leaving: Vec<Patch>,
    /// Instructions in the block, and where they were decoded to.
    len: u32,
    insts: &'a [Decoded],
    /// The number the first way out of this block that can be linked will have, and those
    /// made so far: where each one's jump is in the block and the address it goes on at.
    first_link: u32,
    links: Vec<(usize, u32)>,
}

impl Translator<'_> {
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

    /// Leaves translated code after `count` of the block's instructions, saying `why` (flags
    /// and PC already in the `Cpu`).
    fn leave(&mut self, count: u32, why: u32) {
        if count != self.len {
            self.a
                .add_imm(LEFT_IN_SLICE, LEFT_IN_SLICE, self.len - count, false, false);
        }
        self.a.mov_imm(0, why);
        let words = self.exit as i64 - (self.base + self.a.here()) as i64;
        self.a.b(words);
    }

    /// Leaves the block at its end to go on at `pc`, always the same: a way out that can be
    /// linked to the block that starts there.
    fn leave_to(&mut self, pc: u32) {
        self.set_pc(pc);
        let number = self.first_link + self.links.len() as u32;
        self.a.mov_imm(0, (number << 8) | LINK);
        self.links.push((self.a.here(), pc));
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
        offset: MemOffset,
    ) {
        if rn == 15 {
            // A literal: the base is this instruction's address plus 8.
            self.a
                .mov_imm(8, self.pc.wrapping_add(4 * index).wrapping_add(8) & !3);
        } else {
            self.a.ldr(8, CPU, reg(rn));
        }
        // The base moved by the offset, kept across a call for the write-back.
        match offset {
            MemOffset::Imm(imm) => self.a.add_imm(KEPT, 8, u32::from(imm), !up, false),
            MemOffset::Reg { rm, shift, amount } => {
                self.operand2(Operand2::RegImm { rm, shift, amount }, false);
                if up {
                    self.a.add(KEPT, 8, 10, false);
                } else {
                    self.a.sub(KEPT, 8, 10, false);
                }
            }
        }
        self.a.mov(1, if pre { KEPT } else { 8 });
        let width = match kind {
            MemKind::Word => 2,
            MemKind::Half | MemKind::SignedHalf => 1,
            _ => 0,
        };
        if !load {
            self.a.ldr(2, CPU, reg(rd));
        }
        let other_page = self.find_page(!load);
        // Past the page's end if the last byte's offset reaches 4096.
        let straddles = (width > 0).then(|| {
            self.a.add_imm(14, 13, (1 << width) - 1, false, false);
            self.a.tbnz_bit12(14)
        });
        self.a
            .transfer_indexed(load, width as u32, if load { 0 } else { 2 }, 12, 13);
        self.slow.push(Slow {
            from: [Some(other_page), straddles],
            back: self.a.here(),
            index,
            load,
            width,
            writeback: (!load && writeback).then_some(rn),
            flags_in_host: !self.stored,
        });
        if load {
            match kind {
                MemKind::SignedByte => self.a.sign_extend(0, 0, 8),
                MemKind::SignedHalf => self.a.sign_extend(0, 0, 16),
                _ => {}
            }
            self.a.str(0, CPU, reg(rd));
        }
        if writeback {
            self.a.str(KEPT, CPU, reg(rn));
        }
    }

    /// Looks the page of the address in w1 up in the list for reading or for writing,
    /// leaving its host address in x12 and the address's offset in the page in w13. The
    /// jump is taken if the page is not there.
    fn find_page(&mut self, write: bool) -> Patch {
        self.a.lsr(9, 1, 12);
        self.a.field(10, 1, 12, PAGES.trailing_zeros());
        self.a.add_x_shifted(10, CTX, 10, 4);
        if write {
            const { assert!(PAGES * 16 == 4096) };
            self.a.add_x_page(10, 10);
        }
        self.a.load_pair_at(11, 12, 10, PAGES_OFFSET);
        self.a.eor_x(11, 11, 9);
        let absent = self.a.cbnz_x(11);
        self.a.field(13, 1, 0, 12);
        absent
    }

    /// Goes to the address in w9 as `BX` does (bit 0 chooses Thumb), which ends the block
    /// at instruction `index`. The flags are in the `Cpu`.
    fn exchange(&mut self, index: u32) {
        self.a.bit(10, 9, 0);
        self.a.strb(10, CPU, THUMB);
        self.a.lsr(11, 9, 1);
        self.a.lsl(11, 11, 1);
        let thumb = self.a.cbnz(10);
        self.a.lsr(11, 9, 2);
        self.a.lsl(11, 11, 2);
        self.a.land(thumb);
        self.a.str(11, CPU, reg(15));
        self.leave(index + 1, DONE);
    }

    /// `LDM`/`STM`: when all the words are in one page that translated code can reach, they
    /// are moved here; otherwise the interpreter runs the instruction.
    #[allow(clippy::too_many_arguments)]
    fn several(
        &mut self,
        index: u32,
        load: bool,
        pre: bool,
        up: bool,
        writeback: bool,
        rn: u8,
        regs: u16,
    ) {
        self.clobber();
        let bytes = regs.count_ones() * 4;
        self.a.ldr(8, CPU, reg(rn));
        // The lowest address, as the interpreter works it out.
        let (below, by) = match (up, pre) {
            (true, false) => (false, 0),
            (true, true) => (false, 4),
            (false, false) => (true, bytes - 4),
            (false, true) => (true, bytes),
        };
        self.a.add_imm(1, 8, by, below, false);
        let mut bails = Vec::new();
        self.words_in_a_page(!load, bytes, &mut bails);
        // Registers go lowest first to ascending addresses. Nothing can fail from here on,
        // so loads can go straight to their registers.
        let mut at = 0;
        for r in 0..16u8 {
            if regs & (1 << r) == 0 {
                continue;
            }
            if load {
                self.a.ldr(9, 12, at);
                if r != 15 {
                    self.a.str(9, CPU, reg(r));
                }
            } else {
                self.a.ldr(9, CPU, reg(r));
                self.a.str(9, 12, at);
            }
            at += 4;
        }
        if writeback && !(load && regs & (1 << rn) != 0) {
            self.a.add_imm(8, 8, bytes, !up, false);
            self.a.str(8, CPU, reg(rn));
        }
        if load && regs & 0x8000 != 0 {
            // The PC came last and is still in w9.
            self.exchange(index);
        }
        self.several_slow.push((bails, self.a.here(), index, false));
    }

    /// Finds the `bytes` bytes from the address in w1 in one page translated code can reach
    /// (for writing if `write`), leaving their host address in x12. The jumps added to
    /// `bails` are taken if they are not.
    fn words_in_a_page(&mut self, write: bool, bytes: u32, bails: &mut Vec<Patch>) {
        bails.push(self.find_page(write));
        self.a.add_imm(14, 13, bytes - 1, false, false);
        bails.push(self.a.tbnz_bit12(14));
        self.a.add_x_shifted(12, 12, 13, 0);
    }

    /// Sees that floating point is enabled and, for arithmetic (`level` 2), that FPSCR asks
    /// for nothing unsupported, unless the block has already seen it. `always` says this
    /// instruction is not skipped by its condition, so that what it sees holds for those
    /// after it.
    fn vfp_guard(&mut self, level: u8, always: bool, bails: &mut Vec<Patch>) {
        if self.vfp_checked < 1 {
            self.a.ldr(9, CPU, FPEXC);
            bails.push(self.a.test_bit(9, 30, false));
        }
        if level == 2 && self.vfp_checked < 2 {
            self.a.ldr(9, CPU, FPSCR);
            self.a.mov_imm(10, FPSCR_UNSUPPORTED);
            self.a.and(9, 9, 10);
            bails.push(self.a.cbnz(9));
        }
        if always {
            self.vfp_checked = self.vfp_checked.max(level);
        }
    }

    /// Bails if the single-precision bits in `r` are a denormal number (or the smallest
    /// normal one, which costs nothing to send the slow way too).
    fn not_denormal(&mut self, r: u32, bails: &mut Vec<Patch>) {
        self.a.lsl(9, r, 1);
        self.a.add_imm(9, 9, 1, true, false);
        self.a.lsr(9, 9, 24);
        bails.push(self.a.cbz(9));
    }

    /// Bails unless the single-precision bits in `r` are a zero or a normal number.
    fn plain(&mut self, r: u32, bails: &mut Vec<Patch>) {
        self.a.lsl(9, r, 1);
        let zero = self.a.cbz(9);
        // With one added to the exponent, the exponents of denormals and of infinities and
        // NaNs become 1 and 0.
        self.a.mov_imm(10, 1 << 24);
        self.a.add(9, 9, 10, false);
        self.a.lsr(9, 9, 25);
        bails.push(self.a.cbz(9));
        self.a.land(zero);
    }

    /// One arithmetic operation on the bits in w8 and w11 into w12, the way the interpreter's
    /// short path does it: the host's operation is the answer when no operand is a denormal
    /// and the result is a zero or a normal number. (Then no operand was a NaN, an infinity
    /// only gave a zero by dividing by it, and nothing was flushed or flagged.)
    fn float_arith(&mut self, op: FloatOp, bails: &mut Vec<Patch>) {
        self.not_denormal(8, bails);
        self.not_denormal(11, bails);
        self.a.bits_to_float(0, 8);
        self.a.bits_to_float(1, 11);
        self.a.float(op, 2, 0, 1);
        self.a.float_to_bits(12, 2);
        self.plain(12, bails);
    }

    /// A single-precision data-processing instruction. Whatever is not the common case
    /// (see [`Translator::float_arith`]) goes to the interpreter, before anything changed.
    fn float(&mut self, index: u32, always: bool, op: VfpOp, d: u8, n: u8, m: u8) {
        self.clobber();
        let mut bails = Vec::new();
        self.vfp_guard(2, always, &mut bails);
        let negate = |t: &mut Self| {
            t.a.mov_imm(10, 1 << 31);
            t.a.eor(12, 12, 10);
        };
        match op {
            VfpOp::Add | VfpOp::Sub | VfpOp::Mul | VfpOp::Div | VfpOp::Nmul => {
                self.a.ldr(8, CPU, single(n));
                self.a.ldr(11, CPU, single(m));
                let host = match op {
                    VfpOp::Add => FloatOp::Add,
                    VfpOp::Sub => FloatOp::Sub,
                    VfpOp::Div => FloatOp::Div,
                    _ => FloatOp::Mul,
                };
                self.float_arith(host, &mut bails);
                if op == VfpOp::Nmul {
                    negate(self);
                }
            }
            VfpOp::Mla | VfpOp::Mls | VfpOp::Nmla | VfpOp::Nmls => {
                self.a.ldr(8, CPU, single(n));
                self.a.ldr(11, CPU, single(m));
                self.float_arith(FloatOp::Mul, &mut bails);
                // The destination with the product: d + p, d - p, -(d + p) or p - d.
                if op == VfpOp::Nmls {
                    self.a.mov(8, 12);
                    self.a.ldr(11, CPU, single(d));
                } else {
                    self.a.mov(11, 12);
                    self.a.ldr(8, CPU, single(d));
                }
                let host = if op == VfpOp::Mla || op == VfpOp::Nmla {
                    FloatOp::Add
                } else {
                    FloatOp::Sub
                };
                self.float_arith(host, &mut bails);
                if op == VfpOp::Nmla {
                    negate(self);
                }
            }
            VfpOp::Mov => self.a.ldr(12, CPU, single(m)),
            VfpOp::Abs => {
                self.a.ldr(12, CPU, single(m));
                self.a.field(12, 12, 0, 31);
            }
            VfpOp::Neg => {
                self.a.ldr(12, CPU, single(m));
                negate(self);
            }
            VfpOp::Sqrt => {
                // A negative number gives a NaN, which is not a plain result.
                self.a.ldr(8, CPU, single(m));
                self.not_denormal(8, &mut bails);
                self.a.bits_to_float(0, 8);
                self.a.float_sqrt(2, 0);
                self.a.float_to_bits(12, 2);
                self.plain(12, &mut bails);
            }
            VfpOp::Cmp { zero, .. } => {
                self.a.ldr(8, CPU, single(d));
                self.not_denormal(8, &mut bails);
                self.a.bits_to_float(0, 8);
                if zero {
                    self.a.float_compare(0, None);
                } else {
                    self.a.ldr(11, CPU, single(m));
                    self.not_denormal(11, &mut bails);
                    self.a.bits_to_float(1, 11);
                    self.a.float_compare(0, Some(1));
                }
                // The host's flags after a comparison are the ones FPSCR takes; overflow
                // set means one was a NaN.
                self.a.get_flags(10);
                bails.push(self.a.test_bit(10, 28, true));
                self.a.ldr(9, CPU, FPSCR);
                self.a.field(9, 9, 0, 28);
                self.a.orr(9, 9, 10);
                self.a.str(9, CPU, FPSCR);
            }
            VfpOp::CvtFromInt { signed } => {
                self.a.ldr(8, CPU, single(m));
                self.a.int_to_float(0, 8, signed);
                self.a.float_to_bits(12, 0);
            }
            VfpOp::CvtToInt { signed, .. } => {
                // Only numbers that fit: an exponent below that of 2^31 (2^32 unsigned, and
                // then nothing negative).
                self.a.ldr(8, CPU, single(m));
                self.not_denormal(8, &mut bails);
                if !signed {
                    bails.push(self.a.test_bit(8, 31, true));
                }
                self.a.lsl(9, 8, 1);
                self.a.lsr(9, 9, 24);
                self.a
                    .add_imm(9, 9, if signed { 158 } else { 159 }, true, false);
                bails.push(self.a.test_bit(9, 31, false));
                self.a.bits_to_float(0, 8);
                self.a.float_to_int(12, 0, signed);
            }
            VfpOp::CvtSingleToDouble | VfpOp::CvtDoubleToSingle => {
                unreachable!("conversions between precisions are not translated")
            }
        }
        if !matches!(op, VfpOp::Cmp { .. }) {
            self.a.str(12, CPU, single(d));
        }
        if !bails.is_empty() {
            self.several_slow.push((bails, self.a.here(), index, false));
        }
    }

    /// Words between memory and consecutive single-precision registers from `first`
    /// (`VLDR`, `VSTR`, `VLDM`, `VSTM`), the lowest address in w1 and the flags already in
    /// the `Cpu`: here when they are all in one page translated code can reach.
    fn float_words(&mut self, load: bool, first: u8, words: u32, bails: &mut Vec<Patch>) {
        self.words_in_a_page(!load, 4 * words, bails);
        for i in 0..words {
            let register = single(first + i as u8);
            if load {
                self.a.ldr(9, 12, 4 * i);
                self.a.str(9, CPU, register);
            } else {
                self.a.ldr(9, CPU, register);
                self.a.str(9, 12, 4 * i);
            }
        }
    }

    /// Has the interpreter run instruction `index`. The jump is taken if that ends the block.
    fn interpret(&mut self, index: u32) -> Patch {
        self.a.mov_x(0, CPU);
        self.a.mov_x(1, CTX);
        let d = std::ptr::from_ref(&self.insts[index as usize]);
        self.a.mov_imm_x(2, d as u64);
        self.a.mov_imm(3, self.pc.wrapping_add(4 * index));
        self.a.mov_imm(4, index);
        self.call(helper::INTERPRET);
        self.a.cbnz(0)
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
        self.leave_to(pc.wrapping_add(8).wrapping_add(offset as u32) & !3);
        if let Some(skip) = skip {
            self.a.land(skip);
            self.leave_to(pc.wrapping_add(4));
        }
    }

    fn instruction(&mut self, index: u32, d: Decoded) {
        if !native(&d.inst) {
            // The interpreter looks at the condition itself. (What it runs may change how
            // floating point is set up.)
            self.vfp_checked = 0;
            self.clobber();
            let from = self.interpret(index);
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
                offset,
                ..
            } => self.transfer(index, load, kind, pre, up, writeback, rn, rd, offset),
            Inst::Block {
                load,
                pre,
                up,
                writeback,
                rn,
                regs,
                ..
            } => self.several(index, load, pre, up, writeback, rn, regs),
            Inst::BranchExchange { link, rm } => {
                self.flush();
                self.a.ldr(9, CPU, reg(rm));
                if link {
                    self.a
                        .mov_imm(10, self.pc.wrapping_add(4 * index).wrapping_add(4));
                    self.a.str(10, CPU, reg(14));
                }
                self.exchange(index);
            }
            Inst::Vfp {
                op, d: rd, n, m, ..
            } => {
                self.float(index, skip.is_none(), op, rd, n, m);
            }
            Inst::VfpMem {
                load,
                double,
                up,
                rn,
                d: rd,
                offset,
            } => {
                self.clobber();
                let mut bails = Vec::new();
                self.vfp_guard(1, skip.is_none(), &mut bails);
                if rn == 15 {
                    self.a
                        .mov_imm(8, self.pc.wrapping_add(4 * index).wrapping_add(8) & !3);
                } else {
                    self.a.ldr(8, CPU, reg(rn));
                }
                self.a.add_imm(1, 8, u32::from(offset) * 4, !up, false);
                let (first, words) = if double { (rd * 2, 2) } else { (rd, 1) };
                self.float_words(load, first, words, &mut bails);
                self.several_slow.push((bails, self.a.here(), index, false));
            }
            Inst::VfpBlock {
                load,
                double,
                pre,
                up,
                writeback,
                rn,
                d: rd,
                words,
            } => {
                self.clobber();
                let mut bails = Vec::new();
                self.vfp_guard(1, skip.is_none(), &mut bails);
                let bytes = u32::from(words) * 4;
                self.a.ldr(8, CPU, reg(rn));
                // Only "decrement before" starts below the base.
                let down = pre && !up;
                self.a
                    .add_imm(1, 8, if down { bytes } else { 0 }, true, false);
                let first = if double { rd * 2 } else { rd };
                self.float_words(load, first, u32::from(words), &mut bails);
                if writeback {
                    self.a.add_imm(8, 8, bytes, down, false);
                    self.a.str(8, CPU, reg(rn));
                }
                self.several_slow.push((bails, self.a.here(), index, false));
            }
            Inst::VfpMovCore { to_core, n, rt } => {
                self.clobber();
                let mut bails = Vec::new();
                self.vfp_guard(1, skip.is_none(), &mut bails);
                let (from, to) = if to_core {
                    (single(n), reg(rt))
                } else {
                    (reg(rt), single(n))
                };
                self.a.ldr(9, CPU, from);
                self.a.str(9, CPU, to);
                if !bails.is_empty() {
                    self.several_slow.push((bails, self.a.here(), index, false));
                }
            }
            Inst::VfpMrs { rt, .. } => {
                self.clobber();
                let mut bails = Vec::new();
                self.vfp_guard(1, skip.is_none(), &mut bails);
                self.a.ldr(9, CPU, FPSCR);
                if rt == 15 {
                    // The top four bits are the flags, where the host keeps its own.
                    self.a.set_flags(9);
                } else {
                    self.a.str(9, CPU, reg(rt));
                }
                if !bails.is_empty() {
                    self.several_slow
                        .push((bails, self.a.here(), index, rt == 15));
                }
                if rt == 15 {
                    self.host_valid = true;
                    self.stored = false;
                }
            }
            _ => unreachable!("not an instruction the translator emits"),
        }
        if let Some(skip) = skip {
            // Both ways into what follows must agree on where the flags are.
            self.flush();
            self.a.land(skip);
        }
    }

    fn finish(mut self, count: u32, ended_by_branch: bool, short: Patch) -> Translation {
        if !ended_by_branch {
            self.flush();
            // After an instruction that may have gone anywhere the interpreter set the PC
            // and this point is only reached if it is the next one; say so all the same.
            self.leave_to(self.pc.wrapping_add(4 * count));
        }
        for slow in std::mem::take(&mut self.slow) {
            for from in slow.from.into_iter().flatten() {
                self.a.land(from);
            }
            // The straight path leaves the host's flags alone, so this one puts them back
            // after the call (in a register calls preserve).
            self.a.get_flags(FLAGS);
            self.a.mov_x(0, CTX);
            let helpers = if slow.load {
                [helper::READ8, helper::READ16, helper::READ32]
            } else {
                [helper::WRITE8, helper::WRITE16, helper::WRITE32]
            };
            self.call(helpers[slow.width]);
            self.a.set_flags(FLAGS);
            let wrong = if slow.load {
                self.a.tbnz_bit32(0)
            } else {
                self.a.cbnz(0)
            };
            let back = slow.back as i64 - self.a.here() as i64;
            self.a.b(back);
            self.a.land(wrong);
            // Leaving: the game's flags go to the `Cpu` if they were not there.
            self.stored = !slow.flags_in_host;
            self.flush();
            if !slow.load {
                // (The comparison comes after the flags are safe.) "Changed code" means the
                // write went through and the block must stop after this instruction.
                self.a.add_imm(ZR, 0, WRITE_CHANGED_CODE, true, true);
                let failed = self.a.b_cond(NE);
                if let Some(rn) = slow.writeback {
                    self.a.str(KEPT, CPU, reg(rn));
                }
                self.set_pc(self.pc.wrapping_add(4 * (slow.index + 1)));
                self.leave(slow.index + 1, LEFT);
                self.a.land(failed);
            }
            self.set_pc(self.pc.wrapping_add(4 * slow.index));
            self.leave(slow.index, FAILED);
        }
        for (from, back, index, flags_to_host) in std::mem::take(&mut self.several_slow) {
            for from in from {
                self.a.land(from);
            }
            let ends = self.interpret(index);
            self.leaving.push(ends);
            if flags_to_host {
                self.host_valid = false;
                self.load_flags();
            }
            let back = back as i64 - self.a.here() as i64;
            self.a.b(back);
        }
        if !self.leaving.is_empty() {
            for from in std::mem::take(&mut self.leaving) {
                self.a.land(from);
            }
            // The helper said how many instructions ran and why to stop: give back the rest
            // of the block's and leave with the reason.
            self.a.mov_imm(9, self.len);
            self.a.sub_shifted(9, 9, 0, Sh::Lsr, 8);
            self.a.add(LEFT_IN_SLICE, LEFT_IN_SLICE, 9, false);
            let words = self.exit as i64 - (self.base + self.a.here()) as i64;
            self.a.b(words);
        }
        // Not enough of the slice left on the way in: undo and leave.
        self.a.land(short);
        self.a
            .add_imm(LEFT_IN_SLICE, LEFT_IN_SLICE, self.len, false, false);
        self.a.mov_imm(0, SHORT);
        let words = self.exit as i64 - (self.base + self.a.here()) as i64;
        self.a.b(words);
        Translation {
            code: self.a.code,
            links: self.links,
        }
    }
}

/// A translated block.
pub struct Translation {
    /// Its code.
    pub code: Vec<u32>,
    /// Its ways out that always go on at the same address: where the jump of each is in
    /// `code`, and the address.
    pub links: Vec<(usize, u32)>,
}

/// Host code for the ARM instructions `insts`, the first of which is at `pc`. The code will sit
/// at instruction `base` of the arena, whose way out of translated code is at `exit`; its
/// ways out that can be linked are numbered from `first_link`. The code refers to `insts`
/// where they are: they must stay there for as long as it may run.
pub fn translate(
    pc: u32,
    insts: &[Decoded],
    base: usize,
    exit: usize,
    first_link: u32,
) -> Translation {
    let mut t = Translator {
        a: Asm::default(),
        base,
        exit,
        pc,
        host_valid: false,
        stored: true,
        slow: Vec::new(),
        several_slow: Vec::new(),
        vfp_checked: 0,
        leaving: Vec::new(),
        len: insts.len() as u32,
        insts,
        first_link,
        links: Vec::new(),
    };
    // Take the block's instructions off what is left of the slice, or do not start.
    t.a.add_imm(LEFT_IN_SLICE, LEFT_IN_SLICE, t.len, true, true);
    let short = t.a.b_cond(MI);
    for (index, d) in insts.iter().enumerate() {
        t.instruction(index as u32, *d);
    }
    let ended =
        matches!(insts.last(), Some(d) if matches!(d.inst, Inst::Branch { .. }) && native(&d.inst));
    t.finish(insts.len() as u32, ended, short)
}
