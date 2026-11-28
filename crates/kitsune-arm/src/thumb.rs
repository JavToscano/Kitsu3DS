//! Thumb (16-bit) instruction decoding for ARMv6K.
//!
//! Thumb instructions are translated into the same [`Inst`] values the ARM decoder produces, so the
//! interpreter shares one implementation. Thumb-1 instructions that set flags always do (there is
//! no IT block on ARMv6). Thumb-2 encodings other than the `BL`/`BLX` pair are unsupported.

use crate::decode::{
    Condition, Decoded, DpOp, ExtKind, Inst, MemKind, MemOffset, Operand2, RevOp, Shift,
};
use kitsune_errors::{ErrorKind, KitsuneError, Result};

/// Whether `hw` is the first half of a 32-bit `BL`/`BLX` pair.
pub fn is_pair_prefix(hw: u16) -> bool {
    hw >> 11 == 0b11110
}

fn unsupported(hw: u16, why: &str) -> KitsuneError {
    KitsuneError::new(
        ErrorKind::UnsupportedInstruction,
        format!("unsupported Thumb instruction: {why}"),
    )
    .with_context("halfword", format!("{hw:#06x}"))
}

fn al(inst: Inst) -> Decoded {
    Decoded {
        cond: Condition::Al,
        inst,
    }
}

fn field(hw: u16, hi: u32, lo: u32) -> u8 {
    ((u32::from(hw) >> lo) & ((1 << (hi - lo + 1)) - 1)) as u8
}

fn dp(op: DpOp, set_flags: bool, rn: u8, rd: u8, operand2: Operand2) -> Inst {
    Inst::DataProc {
        op,
        set_flags,
        rn,
        rd,
        operand2,
    }
}

fn reg(rm: u8) -> Operand2 {
    Operand2::RegImm {
        rm,
        shift: Shift::Lsl,
        amount: 0,
    }
}

fn imm(v: u8) -> Operand2 {
    Operand2::Imm { imm8: v, rotate: 0 }
}

#[allow(clippy::too_many_arguments)]
fn mem(load: bool, kind: MemKind, rn: u8, rd: u8, offset: MemOffset) -> Inst {
    Inst::LoadStore {
        load,
        kind,
        pre: true,
        up: true,
        writeback: false,
        unprivileged: false,
        rn,
        rd,
        offset,
    }
}

/// Decodes a Thumb instruction. `second` is the following halfword, needed (and consumed) only
/// for the `BL`/`BLX` pair. Returns the instruction and its size in bytes (2 or 4).
pub fn decode_thumb(hw: u16, second: Option<u16>) -> Result<(Decoded, u8)> {
    let (rd, rm_lo, rn_lo) = (field(hw, 2, 0), field(hw, 5, 3), field(hw, 8, 6));
    let inst = match hw >> 13 {
        0b000 => {
            let op = field(hw, 12, 11);
            if op == 3 {
                // ADD/SUB register or 3-bit immediate.
                let sub = hw & (1 << 9) != 0;
                let operand2 = if hw & (1 << 10) != 0 {
                    imm(rn_lo)
                } else {
                    reg(rn_lo)
                };
                dp(
                    if sub { DpOp::Sub } else { DpOp::Add },
                    true,
                    rm_lo,
                    rd,
                    operand2,
                )
            } else {
                let shift = [Shift::Lsl, Shift::Lsr, Shift::Asr][usize::from(op)];
                dp(
                    DpOp::Mov,
                    true,
                    0,
                    rd,
                    Operand2::RegImm {
                        rm: rm_lo,
                        shift,
                        amount: field(hw, 10, 6),
                    },
                )
            }
        }
        0b001 => {
            let rdn = field(hw, 10, 8);
            let i = imm(field(hw, 7, 0));
            match field(hw, 12, 11) {
                0 => dp(DpOp::Mov, true, 0, rdn, i),
                1 => dp(DpOp::Cmp, true, rdn, 0, i),
                2 => dp(DpOp::Add, true, rdn, rdn, i),
                _ => dp(DpOp::Sub, true, rdn, rdn, i),
            }
        }
        0b010 => match hw >> 10 {
            0b010000 => decode_alu(hw, rd, rm_lo),
            0b010001 => decode_hi(hw)?,
            _ if hw >> 11 == 0b01001 => mem(
                true,
                MemKind::Word,
                15,
                field(hw, 10, 8),
                MemOffset::Imm(u16::from(field(hw, 7, 0)) * 4),
            ),
            _ => {
                let (load, kind) = [
                    (false, MemKind::Word),
                    (false, MemKind::Half),
                    (false, MemKind::Byte),
                    (true, MemKind::SignedByte),
                    (true, MemKind::Word),
                    (true, MemKind::Half),
                    (true, MemKind::Byte),
                    (true, MemKind::SignedHalf),
                ][usize::from(field(hw, 11, 9))];
                mem(
                    load,
                    kind,
                    rm_lo,
                    rd,
                    MemOffset::Reg {
                        rm: rn_lo,
                        shift: Shift::Lsl,
                        amount: 0,
                    },
                )
            }
        },
        0b011 => {
            let byte = hw & (1 << 12) != 0;
            let imm5 = u16::from(field(hw, 10, 6));
            let (kind, off) = if byte {
                (MemKind::Byte, imm5)
            } else {
                (MemKind::Word, imm5 * 4)
            };
            mem(hw & (1 << 11) != 0, kind, rm_lo, rd, MemOffset::Imm(off))
        }
        0b100 => {
            let load = hw & (1 << 11) != 0;
            if hw & (1 << 12) == 0 {
                mem(
                    load,
                    MemKind::Half,
                    rm_lo,
                    rd,
                    MemOffset::Imm(u16::from(field(hw, 10, 6)) * 2),
                )
            } else {
                mem(
                    load,
                    MemKind::Word,
                    13,
                    field(hw, 10, 8),
                    MemOffset::Imm(u16::from(field(hw, 7, 0)) * 4),
                )
            }
        }
        0b101 => decode_misc(hw, rd, rm_lo)?,
        0b110 => {
            if hw & (1 << 12) == 0 {
                let regs = u16::from(field(hw, 7, 0));
                if regs == 0 {
                    return Err(unsupported(hw, "empty LDM/STM register list"));
                }
                Inst::Block {
                    load: hw & (1 << 11) != 0,
                    pre: false,
                    up: true,
                    user: false,
                    writeback: true,
                    rn: field(hw, 10, 8),
                    regs,
                }
            } else {
                let cond = field(hw, 11, 8);
                let imm8 = field(hw, 7, 0);
                return match cond {
                    0xE => Err(unsupported(hw, "permanently undefined (UDF)")),
                    0xF => Ok((
                        al(Inst::Swi {
                            imm: u32::from(imm8),
                        }),
                        2,
                    )),
                    c => Ok((
                        Decoded {
                            cond: thumb_cond(c),
                            inst: Inst::Branch {
                                link: false,
                                offset: i32::from(imm8 as i8) << 1,
                            },
                        },
                        2,
                    )),
                };
            }
        }
        _ => {
            return match hw >> 11 {
                0b11100 => Ok((
                    al(Inst::Branch {
                        link: false,
                        offset: ((i32::from(hw & 0x7FF) << 21) >> 21) << 1,
                    }),
                    2,
                )),
                0b11110 => decode_pair(hw, second),
                _ => Err(unsupported(hw, "Thumb-2 or stray BL/BLX suffix")),
            };
        }
    };
    Ok((al(inst), 2))
}

fn thumb_cond(c: u8) -> Condition {
    use Condition::*;
    [Eq, Ne, Cs, Cc, Mi, Pl, Vs, Vc, Hi, Ls, Ge, Lt, Gt, Le][usize::from(c)]
}

fn decode_pair(hw: u16, second: Option<u16>) -> Result<(Decoded, u8)> {
    let Some(h2) = second else {
        return Err(unsupported(hw, "BL/BLX prefix without a second halfword"));
    };
    let imm22 = (u32::from(hw & 0x7FF) << 11) | u32::from(h2 & 0x7FF);
    let offset = (((imm22 << 10) as i32) >> 10) << 1;
    match h2 >> 11 {
        0b11111 => Ok((al(Inst::Branch { link: true, offset }), 4)),
        0b11101 if h2 & 1 == 0 => Ok((al(Inst::BlxImm { offset }), 4)),
        _ => Err(unsupported(
            hw,
            "BL/BLX prefix followed by a non-suffix (Thumb-2)",
        )),
    }
}

fn decode_alu(hw: u16, rd: u8, rm: u8) -> Inst {
    let op = field(hw, 9, 6);
    let r = reg(rm);
    match op {
        0 => dp(DpOp::And, true, rd, rd, r),
        1 => dp(DpOp::Eor, true, rd, rd, r),
        2 | 3 | 4 | 7 => {
            let shift = match op {
                2 => Shift::Lsl,
                3 => Shift::Lsr,
                4 => Shift::Asr,
                _ => Shift::Ror,
            };
            dp(
                DpOp::Mov,
                true,
                0,
                rd,
                Operand2::RegReg {
                    rm: rd,
                    shift,
                    rs: rm,
                },
            )
        }
        5 => dp(DpOp::Adc, true, rd, rd, r),
        6 => dp(DpOp::Sbc, true, rd, rd, r),
        8 => dp(DpOp::Tst, true, rd, 0, r),
        9 => dp(DpOp::Rsb, true, rm, rd, imm(0)),
        10 => dp(DpOp::Cmp, true, rd, 0, r),
        11 => dp(DpOp::Cmn, true, rd, 0, r),
        12 => dp(DpOp::Orr, true, rd, rd, r),
        13 => Inst::Mul {
            accumulate: false,
            set_flags: true,
            rd,
            rn: 0,
            rs: rd,
            rm,
        },
        14 => dp(DpOp::Bic, true, rd, rd, r),
        _ => dp(DpOp::Mvn, true, 0, rd, r),
    }
}

fn decode_hi(hw: u16) -> Result<Inst> {
    let rm = field(hw, 6, 3);
    let rd = field(hw, 2, 0) | (field(hw, 7, 7) << 3);
    match field(hw, 9, 8) {
        0 => Ok(dp(DpOp::Add, false, rd, rd, reg(rm))),
        1 => Ok(dp(DpOp::Cmp, true, rd, 0, reg(rm))),
        2 => Ok(dp(DpOp::Mov, false, 0, rd, reg(rm))),
        _ => {
            if field(hw, 2, 0) != 0 {
                return Err(unsupported(hw, "nonzero should-be-zero bits in BX/BLX"));
            }
            Ok(Inst::BranchExchange {
                link: hw & (1 << 7) != 0,
                rm,
            })
        }
    }
}

fn decode_misc(hw: u16, rd: u8, rm: u8) -> Result<Inst> {
    if hw >> 12 == 0b1010 {
        return Ok(Inst::AddPcSp {
            rd: field(hw, 10, 8),
            sp: hw & (1 << 11) != 0,
            imm: u16::from(field(hw, 7, 0)) * 4,
        });
    }
    match hw & 0xFF00 {
        0xB000 => {
            let op = if hw & 0x80 != 0 { DpOp::Sub } else { DpOp::Add };
            // imm7 << 2, expressed as an 8-bit value rotated right by 30.
            Ok(dp(
                op,
                false,
                13,
                13,
                Operand2::Imm {
                    imm8: field(hw, 6, 0),
                    rotate: 15,
                },
            ))
        }
        0xB200 => {
            let op = field(hw, 7, 6);
            Ok(Inst::Extend {
                signed: op < 2,
                kind: if op.is_multiple_of(2) {
                    ExtKind::Half
                } else {
                    ExtKind::Byte
                },
                rd,
                rn: None,
                rm,
                rotate: 0,
            })
        }
        0xBA00 => {
            let op = match field(hw, 7, 6) {
                0 => RevOp::Rev,
                1 => RevOp::Rev16,
                3 => RevOp::Revsh,
                _ => return Err(unsupported(hw, "reserved REV encoding")),
            };
            Ok(Inst::Rev { op, rd, rm })
        }
        0xB400 | 0xB500 | 0xBC00 | 0xBD00 => {
            let load = hw & (1 << 11) != 0;
            let extra = hw & (1 << 8) != 0;
            let list = u16::from(field(hw, 7, 0));
            if list == 0 && !extra {
                return Err(unsupported(hw, "empty PUSH/POP register list"));
            }
            Ok(if load {
                Inst::Block {
                    load: true,
                    pre: false,
                    up: true,
                    user: false,
                    writeback: true,
                    rn: 13,
                    regs: list | (u16::from(extra) << 15),
                }
            } else {
                Inst::Block {
                    load: false,
                    pre: true,
                    up: false,
                    user: false,
                    writeback: true,
                    rn: 13,
                    regs: list | (u16::from(extra) << 14),
                }
            })
        }
        0xBF00 if hw & 0xF != 0 => Err(unsupported(hw, "IT block (Thumb-2)")),
        0xBF00 if field(hw, 7, 4) <= 4 => Ok(Inst::Hint {
            hint: field(hw, 7, 4),
        }),
        0xBE00 => Err(unsupported(hw, "BKPT")),
        _ if hw & 0xFFE8 == 0xB660 => Err(unsupported(hw, "CPS (privileged)")),
        _ if hw & 0xFFF7 == 0xB650 => Err(unsupported(hw, "SETEND")),
        _ => Err(unsupported(hw, "miscellaneous 16-bit instruction")),
    }
}
