//! ARM-mode instruction decoder.

use kitsune_errors::{ErrorKind, KitsuneError, Result};

/// Condition field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum Condition {
    Eq,
    Ne,
    Cs,
    Cc,
    Mi,
    Pl,
    Vs,
    Vc,
    Hi,
    Ls,
    Ge,
    Lt,
    Gt,
    Le,
    Al,
}

impl Condition {
    fn from_bits(b: u32) -> Option<Self> {
        use Condition::*;
        Some(match b {
            0 => Eq,
            1 => Ne,
            2 => Cs,
            3 => Cc,
            4 => Mi,
            5 => Pl,
            6 => Vs,
            7 => Vc,
            8 => Hi,
            9 => Ls,
            10 => Ge,
            11 => Lt,
            12 => Gt,
            13 => Le,
            14 => Al,
            _ => return None,
        })
    }
}

/// Data-processing opcodes in encoding order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum DpOp {
    And,
    Eor,
    Sub,
    Rsb,
    Add,
    Adc,
    Sbc,
    Rsc,
    Tst,
    Teq,
    Cmp,
    Cmn,
    Orr,
    Mov,
    Bic,
    Mvn,
}

impl DpOp {
    const ALL: [DpOp; 16] = [
        DpOp::And,
        DpOp::Eor,
        DpOp::Sub,
        DpOp::Rsb,
        DpOp::Add,
        DpOp::Adc,
        DpOp::Sbc,
        DpOp::Rsc,
        DpOp::Tst,
        DpOp::Teq,
        DpOp::Cmp,
        DpOp::Cmn,
        DpOp::Orr,
        DpOp::Mov,
        DpOp::Bic,
        DpOp::Mvn,
    ];

    /// Whether the op only sets flags and writes no register.
    pub fn is_test(self) -> bool {
        matches!(self, DpOp::Tst | DpOp::Teq | DpOp::Cmp | DpOp::Cmn)
    }
}

/// Barrel shifter operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum Shift {
    Lsl,
    Lsr,
    Asr,
    Ror,
}

/// Second operand of a data-processing instruction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operand2 {
    /// 8-bit immediate rotated right by `2 * rotate`.
    Imm {
        /// The 8-bit value.
        imm8: u8,
        /// Rotation in units of two bits.
        rotate: u8,
    },
    /// Register shifted by an immediate. `amount` is the raw 5-bit field (0 has special meaning
    /// for LSR, ASR and ROR; ROR #0 is RRX).
    RegImm {
        /// Source register.
        rm: u8,
        /// Shift kind.
        shift: Shift,
        /// Raw 5-bit amount.
        amount: u8,
    },
    /// Register shifted by the low byte of another register.
    RegReg {
        /// Source register.
        rm: u8,
        /// Shift kind.
        shift: Shift,
        /// Register holding the amount.
        rs: u8,
    },
}

/// Offset of a single load/store.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemOffset {
    /// 12-bit immediate (or 8-bit for halfword forms).
    Imm(u16),
    /// Shifted register (halfword forms use `amount = 0`).
    Reg {
        /// Offset register.
        rm: u8,
        /// Shift kind.
        shift: Shift,
        /// Raw 5-bit amount.
        amount: u8,
    },
}

/// Width/sign kind of single transfers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum MemKind {
    Word,
    Byte,
    Half,
    SignedByte,
    SignedHalf,
    Double,
}

/// A decoded instruction (condition excluded).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum Inst {
    DataProc {
        op: DpOp,
        set_flags: bool,
        rn: u8,
        rd: u8,
        operand2: Operand2,
    },
    Mul {
        accumulate: bool,
        set_flags: bool,
        rd: u8,
        rn: u8,
        rs: u8,
        rm: u8,
    },
    MulLong {
        signed: bool,
        accumulate: bool,
        set_flags: bool,
        rd_hi: u8,
        rd_lo: u8,
        rs: u8,
        rm: u8,
    },
    Clz {
        rd: u8,
        rm: u8,
    },
    /// Single load/store. `unprivileged` marks the `LDRT`/`STRT` forms.
    LoadStore {
        load: bool,
        kind: MemKind,
        pre: bool,
        up: bool,
        writeback: bool,
        unprivileged: bool,
        rn: u8,
        rd: u8,
        offset: MemOffset,
    },
    Block {
        load: bool,
        pre: bool,
        up: bool,
        user: bool,
        writeback: bool,
        rn: u8,
        regs: u16,
    },
    Branch {
        link: bool,
        offset: i32,
    },
    BranchExchange {
        link: bool,
        rm: u8,
    },
    /// `BLX <imm>`: branch with link, switching to Thumb.
    BlxImm {
        offset: i32,
    },
    Swi {
        imm: u32,
    },
    /// `NOP`, `YIELD`, `WFE`, `WFI`, `SEV` (hint 0 to 4). All behave as no-ops for now.
    Hint {
        hint: u8,
    },
}

impl Inst {
    /// Lowercase mnemonic base (no condition or `s` suffix), as used for cross-checking
    /// against external disassemblers.
    pub fn mnemonic(&self) -> &'static str {
        match self {
            Inst::DataProc { op, .. } => match op {
                DpOp::And => "and",
                DpOp::Eor => "eor",
                DpOp::Sub => "sub",
                DpOp::Rsb => "rsb",
                DpOp::Add => "add",
                DpOp::Adc => "adc",
                DpOp::Sbc => "sbc",
                DpOp::Rsc => "rsc",
                DpOp::Tst => "tst",
                DpOp::Teq => "teq",
                DpOp::Cmp => "cmp",
                DpOp::Cmn => "cmn",
                DpOp::Orr => "orr",
                DpOp::Mov => "mov",
                DpOp::Bic => "bic",
                DpOp::Mvn => "mvn",
            },
            Inst::Mul {
                accumulate: false, ..
            } => "mul",
            Inst::Mul { .. } => "mla",
            Inst::MulLong {
                signed, accumulate, ..
            } => match (signed, accumulate) {
                (false, false) => "umull",
                (false, true) => "umlal",
                (true, false) => "smull",
                (true, true) => "smlal",
            },
            Inst::Clz { .. } => "clz",
            Inst::LoadStore {
                load,
                kind,
                unprivileged: true,
                ..
            } => match (load, kind) {
                (true, MemKind::Word) => "ldrt",
                (true, _) => "ldrbt",
                (false, MemKind::Word) => "strt",
                (false, _) => "strbt",
            },
            Inst::LoadStore { load, kind, .. } => match (load, kind) {
                (true, MemKind::Word) => "ldr",
                (true, MemKind::Byte) => "ldrb",
                (true, MemKind::Half) => "ldrh",
                (true, MemKind::SignedByte) => "ldrsb",
                (true, MemKind::SignedHalf) => "ldrsh",
                (true, MemKind::Double) => "ldrd",
                (false, MemKind::Word) => "str",
                (false, MemKind::Byte) => "strb",
                (false, MemKind::Half) => "strh",
                (false, MemKind::Double) => "strd",
                (false, _) => "str",
            },
            Inst::Block { load: true, .. } => "ldm",
            Inst::Block { .. } => "stm",
            Inst::Branch { link: false, .. } => "b",
            Inst::Branch { .. } => "bl",
            Inst::BranchExchange { link: false, .. } => "bx",
            Inst::BranchExchange { .. } | Inst::BlxImm { .. } => "blx",
            Inst::Swi { .. } => "svc",
            Inst::Hint { hint } => ["nop", "yield", "wfe", "wfi", "sev"][usize::from(*hint)],
        }
    }
}

/// A decoded word with its condition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Decoded {
    /// Condition (`Al` for unconditional-space instructions such as `BLX imm`).
    pub cond: Condition,
    /// The instruction.
    pub inst: Inst,
}

fn unsupported(word: u32, why: &str) -> KitsuneError {
    KitsuneError::new(
        ErrorKind::UnsupportedInstruction,
        format!("unsupported ARM instruction: {why}"),
    )
    .with_context("word", format!("{word:#010x}"))
}

fn bits(w: u32, hi: u32, lo: u32) -> u32 {
    (w >> lo) & ((1u32 << (hi - lo + 1)) - 1)
}

fn shift_kind(b: u32) -> Shift {
    match b & 3 {
        0 => Shift::Lsl,
        1 => Shift::Lsr,
        2 => Shift::Asr,
        _ => Shift::Ror,
    }
}

fn sign_extend_branch(w: u32) -> i32 {
    (((w & 0x00FF_FFFF) << 8) as i32) >> 6 // sign-extend 24 bits and multiply by 4
}

/// Decodes one 32-bit ARM word.
pub fn decode(w: u32) -> Result<Decoded> {
    let cond_bits = w >> 28;
    if cond_bits == 0xF {
        // Unconditional space: only BLX <imm> is implemented.
        if bits(w, 27, 25) == 0b101 {
            let h = ((w >> 24) & 1) as i32 * 2;
            return Ok(Decoded {
                cond: Condition::Al,
                inst: Inst::BlxImm {
                    offset: sign_extend_branch(w) + h,
                },
            });
        }
        return Err(unsupported(w, "unconditional-space instruction"));
    }
    let cond = Condition::from_bits(cond_bits).ok_or_else(|| unsupported(w, "bad condition"))?;
    let inst = match bits(w, 27, 25) {
        0b000 => decode_000(w)?,
        0b001 => decode_dp_imm(w)?,
        0b010 => decode_single(w, false)?,
        0b011 => {
            if w & 0x10 != 0 {
                return Err(unsupported(w, "media instruction"));
            }
            decode_single(w, true)?
        }
        0b100 => {
            let regs = bits(w, 15, 0) as u16;
            if regs == 0 {
                return Err(unsupported(w, "empty LDM/STM register list"));
            }
            Inst::Block {
                load: w & (1 << 20) != 0,
                pre: w & (1 << 24) != 0,
                up: w & (1 << 23) != 0,
                user: w & (1 << 22) != 0,
                writeback: w & (1 << 21) != 0,
                rn: bits(w, 19, 16) as u8,
                regs,
            }
        }
        0b101 => Inst::Branch {
            link: w & (1 << 24) != 0,
            offset: sign_extend_branch(w),
        },
        0b110 => return Err(unsupported(w, "coprocessor load/store")),
        _ => {
            if w & (1 << 24) != 0 {
                Inst::Swi {
                    imm: w & 0x00FF_FFFF,
                }
            } else {
                return Err(unsupported(w, "coprocessor data/register transfer"));
            }
        }
    };
    Ok(Decoded { cond, inst })
}

fn dp(w: u32, operand2: Operand2) -> Result<Inst> {
    let op = DpOp::ALL[bits(w, 24, 21) as usize];
    let set_flags = w & (1 << 20) != 0;
    if op.is_test() && !set_flags {
        // Encoding space of MRS/MSR/BX/CLZ/saturating arithmetic and hints.
        return Err(unsupported(w, "miscellaneous instruction"));
    }
    let (rn, rd) = (bits(w, 19, 16) as u8, bits(w, 15, 12) as u8);
    // "Should be zero" fields: nonzero values are unpredictable, so refuse them.
    if matches!(op, DpOp::Mov | DpOp::Mvn) && rn != 0 {
        return Err(unsupported(w, "nonzero Rn field in MOV/MVN"));
    }
    if op.is_test() && rd != 0 {
        return Err(unsupported(w, "nonzero Rd field in a compare/test"));
    }
    Ok(Inst::DataProc {
        op,
        set_flags,
        rn,
        rd,
        operand2,
    })
}

fn decode_dp_imm(w: u32) -> Result<Inst> {
    if w & 0x0FFF_FF00 == 0x0320_F000 && w & 0xFF <= 4 {
        return Ok(Inst::Hint {
            hint: (w & 0xFF) as u8,
        });
    }
    dp(
        w,
        Operand2::Imm {
            imm8: bits(w, 7, 0) as u8,
            rotate: bits(w, 11, 8) as u8,
        },
    )
}

fn decode_000(w: u32) -> Result<Inst> {
    let bit4 = w & 0x10 != 0;
    let bit7 = w & 0x80 != 0;
    // Miscellaneous space: test opcodes without S.
    if w & 0x0F90_0000 == 0x0100_0000 && !(bit4 && bit7) {
        return decode_misc(w);
    }
    if bit4 && bit7 {
        return decode_extra(w);
    }
    let rm = bits(w, 3, 0) as u8;
    let shift = shift_kind(bits(w, 6, 5));
    if bit4 {
        dp(
            w,
            Operand2::RegReg {
                rm,
                shift,
                rs: bits(w, 11, 8) as u8,
            },
        )
    } else {
        dp(
            w,
            Operand2::RegImm {
                rm,
                shift,
                amount: bits(w, 11, 7) as u8,
            },
        )
    }
}

fn decode_misc(w: u32) -> Result<Inst> {
    let rm = (w & 0xF) as u8;
    if w & 0x0FFF_FFD0 == 0x012F_FF10 {
        return Ok(Inst::BranchExchange {
            link: w & 0x20 != 0,
            rm,
        });
    }
    if w & 0x0FFF_0FF0 == 0x016F_0F10 {
        return Ok(Inst::Clz {
            rd: bits(w, 15, 12) as u8,
            rm,
        });
    }
    Err(unsupported(
        w,
        "miscellaneous instruction (MRS/MSR/BKPT/saturating/DSP)",
    ))
}

fn decode_extra(w: u32) -> Result<Inst> {
    let sh = bits(w, 6, 5);
    if sh == 0 {
        let (rd, rn, rs, rm) = (
            bits(w, 19, 16) as u8,
            bits(w, 15, 12) as u8,
            bits(w, 11, 8) as u8,
            (w & 0xF) as u8,
        );
        let set_flags = w & (1 << 20) != 0;
        if w & (1 << 24) != 0 {
            return Err(unsupported(w, "SWP or exclusive access"));
        }
        return match bits(w, 23, 21) {
            0b000 => Ok(Inst::Mul {
                accumulate: false,
                set_flags,
                rd,
                rn,
                rs,
                rm,
            }),
            0b001 => Ok(Inst::Mul {
                accumulate: true,
                set_flags,
                rd,
                rn,
                rs,
                rm,
            }),
            0b100..=0b111 => Ok(Inst::MulLong {
                signed: w & (1 << 22) != 0,
                accumulate: w & (1 << 21) != 0,
                set_flags,
                rd_hi: rd,
                rd_lo: rn,
                rs,
                rm,
            }),
            _ => Err(unsupported(w, "UMAAL")),
        };
    }
    let load = w & (1 << 20) != 0;
    let kind = match (load, sh) {
        (false, 0b01) => MemKind::Half,
        (false, 0b10) => MemKind::Double, // LDRD (bit 20 clear, SH=10)
        (false, _) => MemKind::Double,    // STRD (SH=11)
        (true, 0b01) => MemKind::Half,
        (true, 0b10) => MemKind::SignedByte,
        (true, _) => MemKind::SignedHalf,
    };
    // For L=0: SH=10 is LDRD and SH=11 is STRD.
    let (load, kind) = if !load && sh == 0b10 {
        (true, MemKind::Double)
    } else {
        (load, kind)
    };
    let pre = w & (1 << 24) != 0;
    let up = w & (1 << 23) != 0;
    let writeback = w & (1 << 21) != 0;
    let offset = if w & (1 << 22) != 0 {
        MemOffset::Imm(((bits(w, 11, 8) << 4) | (w & 0xF)) as u16)
    } else {
        MemOffset::Reg {
            rm: (w & 0xF) as u8,
            shift: Shift::Lsl,
            amount: 0,
        }
    };
    if !pre && writeback {
        return Err(unsupported(w, "unprivileged halfword transfer"));
    }
    let rd = bits(w, 15, 12) as u8;
    if kind == MemKind::Double && (!rd.is_multiple_of(2) || rd >= 14) {
        return Err(unsupported(w, "LDRD/STRD need an even register below r14"));
    }
    Ok(Inst::LoadStore {
        load,
        kind,
        pre,
        up,
        writeback: !pre || writeback,
        unprivileged: false,
        rn: bits(w, 19, 16) as u8,
        rd,
        offset,
    })
}

fn decode_single(w: u32, register_offset: bool) -> Result<Inst> {
    let pre = w & (1 << 24) != 0;
    let writeback_bit = w & (1 << 21) != 0;
    let offset = if register_offset {
        MemOffset::Reg {
            rm: (w & 0xF) as u8,
            shift: shift_kind(bits(w, 6, 5)),
            amount: bits(w, 11, 7) as u8,
        }
    } else {
        MemOffset::Imm(bits(w, 11, 0) as u16)
    };
    Ok(Inst::LoadStore {
        load: w & (1 << 20) != 0,
        kind: if w & (1 << 22) != 0 {
            MemKind::Byte
        } else {
            MemKind::Word
        },
        pre,
        up: w & (1 << 23) != 0,
        writeback: !pre || writeback_bit,
        unprivileged: !pre && writeback_bit,
        rn: bits(w, 19, 16) as u8,
        rd: bits(w, 15, 12) as u8,
        offset,
    })
}
