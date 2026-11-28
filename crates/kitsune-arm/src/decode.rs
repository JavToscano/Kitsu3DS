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
    /// Thumb `ADD Rd, PC|SP, #imm` (the PC form uses the word-aligned PC).
    AddPcSp {
        rd: u8,
        sp: bool,
        imm: u16,
    },
    /// `SXTB/SXTH/UXTB/UXTH` and their accumulate forms (`rn` is `Some` for `SXTAB` etc.).
    Extend {
        signed: bool,
        kind: ExtKind,
        rd: u8,
        rn: Option<u8>,
        rm: u8,
        /// Rotation of `rm` in bits: 0, 8, 16 or 24.
        rotate: u8,
    },
    Rev {
        op: RevOp,
        rd: u8,
        rm: u8,
    },
    /// `PKHBT` (`top_bottom == false`) or `PKHTB`.
    Pkh {
        top_bottom: bool,
        rd: u8,
        rn: u8,
        rm: u8,
        shift: u8,
    },
    /// `SSAT/USAT` (and `16` forms). `sat_imm` is the raw field.
    Sat {
        signed: bool,
        sixteen: bool,
        sat_imm: u8,
        rd: u8,
        rn: u8,
        asr: bool,
        shift: u8,
    },
    SatArith {
        op: SatArithOp,
        rd: u8,
        rm: u8,
        rn: u8,
    },
    /// Half-word multiplies. `rd`/`rn` are `RdHi`/`RdLo` for `Smlal`, and `Rd`/`Ra` otherwise.
    HalfMul {
        op: HalfMulOp,
        rd: u8,
        rn: u8,
        rs: u8,
        rm: u8,
        x: bool,
        y: bool,
    },
    /// `SMLAD/SMUAD/SMLSD/SMUSD`; `ra == 15` means the non-accumulating form.
    DualMul {
        op: DualMulOp,
        rd: u8,
        ra: u8,
        rm: u8,
        rn: u8,
        swap: bool,
    },
    Umaal {
        rd_hi: u8,
        rd_lo: u8,
        rs: u8,
        rm: u8,
    },
    Exclusive {
        load: bool,
        size: ExSize,
        rn: u8,
        /// `Rt` for loads and the status register for stores.
        rd: u8,
        /// The register stored by `STREX*`.
        rt: u8,
    },
    Clrex,
    Pld,
    /// `MRS Rd, CPSR`.
    Mrs {
        rd: u8,
    },
    /// `MSR CPSR_<fields>, Rm` (`mask` is the 4-bit field mask: c, x, s, f).
    Msr {
        mask: u8,
        rm: u8,
    },
    /// `MRC` (`load`) or `MCR`.
    /// VFP data processing. Register numbers are absolute: 0-31 for singles, 0-15 for doubles.
    /// `double` is the floating-point precision (the source precision for `CvtToInt`).
    Vfp {
        op: VfpOp,
        double: bool,
        d: u8,
        n: u8,
        m: u8,
    },
    /// `VLDR`/`VSTR`: `offset` is imm8 (words).
    VfpMem {
        load: bool,
        double: bool,
        up: bool,
        rn: u8,
        d: u8,
        offset: u8,
    },
    /// `VLDM`/`VSTM` (and `VPUSH`/`VPOP`). `words` is the raw imm8 (doubles use two words each).
    VfpBlock {
        load: bool,
        double: bool,
        pre: bool,
        up: bool,
        writeback: bool,
        rn: u8,
        d: u8,
        words: u8,
    },
    /// `VMOV Rt, Sn` / `VMOV Sn, Rt`.
    VfpMovCore {
        to_core: bool,
        n: u8,
        rt: u8,
    },
    /// `VMOV Rt, Rt2, Dm` or `VMOV Rt, Rt2, Sm, Sm+1`.
    VfpMov64 {
        to_core: bool,
        double: bool,
        rt: u8,
        rt2: u8,
        m: u8,
    },
    /// `VMRS Rt, <reg>` (`rt == 15` is `APSR_nzcv`).
    VfpMrs {
        reg: u8,
        rt: u8,
    },
    /// `VMSR <reg>, Rt`.
    VfpMsr {
        reg: u8,
        rt: u8,
    },
    /// ARMv6 parallel add/subtract (`SADD16`, `UQSUB8`, ...). Signed/unsigned modular forms set GE.
    Parallel {
        kind: ParKind,
        op: ParOp,
        rd: u8,
        rn: u8,
        rm: u8,
    },
    /// `SEL`: per-byte select by the GE flags.
    Sel {
        rd: u8,
        rn: u8,
        rm: u8,
    },
    /// `USAD8`/`USADA8` (`ra == 15` means the non-accumulating form).
    Usad8 {
        rd: u8,
        ra: u8,
        rm: u8,
        rn: u8,
    },
    /// `SMMUL/SMMLA/SMMLS` (+`R` rounding forms); `ra == 15` means the non-accumulating form.
    MulHigh {
        sub: bool,
        round: bool,
        rd: u8,
        ra: u8,
        rm: u8,
        rn: u8,
    },
    /// `SMLALD`/`SMLSLD`.
    DualMulLong {
        sub: bool,
        swap: bool,
        rd_hi: u8,
        rd_lo: u8,
        rm: u8,
        rn: u8,
    },
    CoprocReg {
        load: bool,
        cp: u8,
        opc1: u8,
        crn: u8,
        rt: u8,
        crm: u8,
        opc2: u8,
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
            Inst::Extend {
                signed, kind, rn, ..
            } => match (signed, kind, rn.is_some()) {
                (true, ExtKind::Byte, false) => "sxtb",
                (true, ExtKind::Byte, true) => "sxtab",
                (true, ExtKind::Half, false) => "sxth",
                (true, ExtKind::Half, true) => "sxtah",
                (true, ExtKind::Byte16, false) => "sxtb16",
                (true, ExtKind::Byte16, true) => "sxtab16",
                (false, ExtKind::Byte, false) => "uxtb",
                (false, ExtKind::Byte, true) => "uxtab",
                (false, ExtKind::Half, false) => "uxth",
                (false, ExtKind::Half, true) => "uxtah",
                (false, ExtKind::Byte16, false) => "uxtb16",
                (false, ExtKind::Byte16, true) => "uxtab16",
            },
            Inst::AddPcSp { sp: true, .. } => "add",
            Inst::AddPcSp { .. } => "adr",
            Inst::Rev { op, .. } => match op {
                RevOp::Rev => "rev",
                RevOp::Rev16 => "rev16",
                RevOp::Revsh => "revsh",
            },
            Inst::Pkh {
                top_bottom: false, ..
            } => "pkhbt",
            Inst::Pkh { .. } => "pkhtb",
            Inst::Sat {
                signed, sixteen, ..
            } => match (signed, sixteen) {
                (true, false) => "ssat",
                (true, true) => "ssat16",
                (false, false) => "usat",
                (false, true) => "usat16",
            },
            Inst::SatArith { op, .. } => match op {
                SatArithOp::Qadd => "qadd",
                SatArithOp::Qsub => "qsub",
                SatArithOp::Qdadd => "qdadd",
                SatArithOp::Qdsub => "qdsub",
            },
            Inst::HalfMul { op, x, y, .. } => {
                let i = usize::from(*x) * 2 + usize::from(*y);
                match op {
                    HalfMulOp::Smla => ["smlabb", "smlabt", "smlatb", "smlatt"][i],
                    HalfMulOp::Smul => ["smulbb", "smulbt", "smultb", "smultt"][i],
                    HalfMulOp::Smlal => ["smlalbb", "smlalbt", "smlaltb", "smlaltt"][i],
                    HalfMulOp::Smlaw => ["smlawb", "smlawt"][usize::from(*y)],
                    HalfMulOp::Smulw => ["smulwb", "smulwt"][usize::from(*y)],
                }
            }
            Inst::DualMul { op, ra, swap, .. } => match (op, *ra == 15, swap) {
                (DualMulOp::Smlad, false, false) => "smlad",
                (DualMulOp::Smlad, false, true) => "smladx",
                (DualMulOp::Smlad, true, false) => "smuad",
                (DualMulOp::Smlad, true, true) => "smuadx",
                (DualMulOp::Smlsd, false, false) => "smlsd",
                (DualMulOp::Smlsd, false, true) => "smlsdx",
                (DualMulOp::Smlsd, true, false) => "smusd",
                (DualMulOp::Smlsd, true, true) => "smusdx",
            },
            Inst::Umaal { .. } => "umaal",
            Inst::Parallel { kind, op, .. } => PARALLEL_NAMES[*kind as usize][*op as usize],
            Inst::Sel { .. } => "sel",
            Inst::Usad8 { ra, .. } => {
                if *ra == 15 {
                    "usad8"
                } else {
                    "usada8"
                }
            }
            Inst::MulHigh { sub, round, ra, .. } => match (sub, *ra == 15, round) {
                (false, true, false) => "smmul",
                (false, true, true) => "smmulr",
                (false, false, false) => "smmla",
                (false, false, true) => "smmlar",
                (true, _, false) => "smmls",
                (true, _, true) => "smmlsr",
            },
            Inst::DualMulLong { sub, swap, .. } => match (sub, swap) {
                (false, false) => "smlald",
                (false, true) => "smlaldx",
                (true, false) => "smlsld",
                (true, true) => "smlsldx",
            },
            Inst::Exclusive { load, size, .. } => match (load, size) {
                (true, ExSize::Word) => "ldrex",
                (true, ExSize::Double) => "ldrexd",
                (true, ExSize::Byte) => "ldrexb",
                (true, ExSize::Half) => "ldrexh",
                (false, ExSize::Word) => "strex",
                (false, ExSize::Double) => "strexd",
                (false, ExSize::Byte) => "strexb",
                (false, ExSize::Half) => "strexh",
            },
            Inst::Clrex => "clrex",
            Inst::Pld => "pld",
            Inst::Mrs { .. } => "mrs",
            Inst::Msr { .. } => "msr",
            Inst::Vfp { op, double, .. } => vfp_name(*op, *double),
            Inst::VfpMem { load: true, .. } => "vldr",
            Inst::VfpMem { .. } => "vstr",
            Inst::VfpBlock {
                load,
                pre,
                up,
                writeback,
                rn,
                ..
            } => match (load, pre, up) {
                (true, false, true) if *writeback && *rn == 13 => "vpop",
                (false, true, false) if *writeback && *rn == 13 => "vpush",
                (true, false, _) => "vldmia",
                (true, true, _) => "vldmdb",
                (false, false, _) => "vstmia",
                (false, true, _) => "vstmdb",
            },
            Inst::VfpMovCore { .. } | Inst::VfpMov64 { .. } => "vmov",
            Inst::VfpMrs { .. } => "vmrs",
            Inst::VfpMsr { .. } => "vmsr",
            Inst::CoprocReg { load: true, .. } => "mrc",
            Inst::CoprocReg { .. } => "mcr",
        }
    }
}

/// Width of a sign/zero extension.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum ExtKind {
    Byte,
    Half,
    /// Two bytes extended into two halfwords (`SXTB16`/`UXTB16`).
    Byte16,
}

/// Byte-reversal flavour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum RevOp {
    Rev,
    Rev16,
    Revsh,
}

/// Half-word multiply flavour (ARMv5TE DSP extensions).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum HalfMulOp {
    Smla,
    Smul,
    Smlal,
    Smlaw,
    Smulw,
}

/// Dual 16-bit multiply flavour (ARMv6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum DualMulOp {
    Smlad,
    Smlsd,
}

/// Saturating add/subtract flavour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum SatArithOp {
    Qadd,
    Qsub,
    Qdadd,
    Qdsub,
}

/// Exclusive access width.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum ExSize {
    Word,
    Double,
    Byte,
    Half,
}

/// VFP data-processing operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum VfpOp {
    Mla,
    Mls,
    Nmla,
    Nmls,
    Mul,
    Nmul,
    Add,
    Sub,
    Div,
    Mov,
    Abs,
    Neg,
    Sqrt,
    /// `VCMP`/`VCMPE`, optionally against zero.
    Cmp {
        signal_nan: bool,
        zero: bool,
    },
    CvtDoubleToSingle,
    CvtSingleToDouble,
    /// Integer in a single register to floating point.
    CvtFromInt {
        signed: bool,
    },
    /// Floating point to an integer in a single register (`round_zero` is `VCVT`, else `VCVTR`).
    CvtToInt {
        signed: bool,
        round_zero: bool,
    },
}

/// Flavour of a parallel add/subtract (the prefix of its mnemonic).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum ParKind {
    /// `S`: signed, modular, sets GE.
    Signed,
    /// `Q`: signed saturating.
    SignedSat,
    /// `SH`: signed halving.
    SignedHalf,
    /// `U`: unsigned, modular, sets GE.
    Unsigned,
    /// `UQ`: unsigned saturating.
    UnsignedSat,
    /// `UH`: unsigned halving.
    UnsignedHalf,
}

/// Lane operation of a parallel add/subtract.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum ParOp {
    Add16,
    /// Subtract in the low halfword, add in the high one.
    Asx,
    /// Add in the low halfword, subtract in the high one.
    Sax,
    Sub16,
    Add8,
    Sub8,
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
        if w == 0xF57F_F01F {
            return Ok(Decoded {
                cond: Condition::Al,
                inst: Inst::Clrex,
            });
        }
        if w & 0xFF70_F000 == 0xF550_F000 || w & 0xFF70_F010 == 0xF750_F000 {
            return Ok(Decoded {
                cond: Condition::Al,
                inst: Inst::Pld,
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
                return decode_media(w).map(|inst| Decoded { cond, inst });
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
        0b110 => decode_cop110(w)?,
        _ => {
            if w & (1 << 24) != 0 {
                Inst::Swi {
                    imm: w & 0x00FF_FFFF,
                }
            } else {
                decode_cop111(w)?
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
    let (rd, rn, rs) = (
        bits(w, 15, 12) as u8,
        bits(w, 19, 16) as u8,
        bits(w, 11, 8) as u8,
    );
    if w & 0x0FBF_0FFF == 0x010F_0000 {
        return Ok(Inst::Mrs { rd });
    }
    if w & 0x0FB0_FFF0 == 0x0120_F000 {
        return Ok(Inst::Msr {
            mask: bits(w, 19, 16) as u8,
            rm,
        });
    }
    // Saturating add/subtract: 0001 0oo0 Rn Rd 0000 0101 Rm.
    if w & 0x0F90_0FF0 == 0x0100_0050 {
        let op = [
            SatArithOp::Qadd,
            SatArithOp::Qsub,
            SatArithOp::Qdadd,
            SatArithOp::Qdsub,
        ][bits(w, 22, 21) as usize];
        return Ok(Inst::SatArith { op, rd, rm, rn });
    }
    // DSP multiplies: bit 7 set, bit 4 clear.
    if w & 0x90 == 0x80 {
        let (x, y) = (w & 0x20 != 0, w & 0x40 != 0);
        let hm = |op| Inst::HalfMul {
            op,
            rd: bits(w, 19, 16) as u8,
            rn: rd,
            rs,
            rm,
            x,
            y,
        };
        return match bits(w, 22, 21) {
            0b00 => Ok(hm(HalfMulOp::Smla)),
            0b01 if x => Ok(Inst::HalfMul {
                op: HalfMulOp::Smulw,
                rd: bits(w, 19, 16) as u8,
                rn: rd,
                rs,
                rm,
                x,
                y,
            }),
            0b01 => Ok(hm(HalfMulOp::Smlaw)),
            0b10 => Ok(Inst::HalfMul {
                op: HalfMulOp::Smlal,
                rd: bits(w, 19, 16) as u8,
                rn: rd,
                rs,
                rm,
                x,
                y,
            }),
            _ => Ok(Inst::HalfMul {
                op: HalfMulOp::Smul,
                rd: bits(w, 19, 16) as u8,
                rn: rd,
                rs,
                rm,
                x,
                y,
            }),
        };
    }
    Err(unsupported(w, "miscellaneous instruction (BKPT/other)"))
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
            if w & (1 << 23) == 0 {
                return Err(unsupported(w, "SWP"));
            }
            // LDREX*/STREX*: 0001 1sstl Rn Rd 1111 1001 Rt.
            let load = w & (1 << 20) != 0;
            if bits(w, 11, 8) != 0xF || (load && rm != 0xF) {
                return Err(unsupported(w, "malformed exclusive access"));
            }
            let size = [ExSize::Word, ExSize::Double, ExSize::Byte, ExSize::Half]
                [bits(w, 22, 21) as usize];
            let rt = if load { rn } else { rm };
            if size == ExSize::Double && (!rt.is_multiple_of(2) || rt >= 14) {
                return Err(unsupported(
                    w,
                    "LDREXD/STREXD need an even register below r14",
                ));
            }
            return Ok(Inst::Exclusive {
                load,
                size,
                rn: rd,
                rd: rn,
                rt,
            });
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
            0b010 if !set_flags => Ok(Inst::Umaal {
                rd_hi: rd,
                rd_lo: rn,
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
            _ => Err(unsupported(w, "reserved multiply encoding")),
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

/// ARMv6 media instructions (class `011` with bit 4 set).
fn decode_media(w: u32) -> Result<Inst> {
    let (rd, rn, rm) = (
        bits(w, 15, 12) as u8,
        bits(w, 19, 16) as u8,
        (w & 0xF) as u8,
    );
    // Parallel add/subtract: 0110 0 prefix Rn Rd 1111 op 1 Rm.
    if w & 0x0F80_0F10 == 0x0600_0F10 {
        let kind = match bits(w, 22, 20) {
            0b001 => Some(ParKind::Signed),
            0b010 => Some(ParKind::SignedSat),
            0b011 => Some(ParKind::SignedHalf),
            0b101 => Some(ParKind::Unsigned),
            0b110 => Some(ParKind::UnsignedSat),
            0b111 => Some(ParKind::UnsignedHalf),
            _ => None,
        };
        let op = match bits(w, 7, 5) {
            0b000 => Some(ParOp::Add16),
            0b001 => Some(ParOp::Asx),
            0b010 => Some(ParOp::Sax),
            0b011 => Some(ParOp::Sub16),
            0b100 => Some(ParOp::Add8),
            0b111 => Some(ParOp::Sub8),
            _ => None,
        };
        return match (kind, op) {
            (Some(kind), Some(op)) => Ok(Inst::Parallel {
                kind,
                op,
                rd,
                rn,
                rm,
            }),
            _ => Err(unsupported(w, "reserved parallel add/subtract encoding")),
        };
    }
    if w & 0x0FF0_0FF0 == 0x0680_0FB0 {
        return Ok(Inst::Sel { rd, rn, rm });
    }
    if w & 0x0FF0_00F0 == 0x0780_0010 {
        // USAD8/USADA8: 0111 1000 Rd Ra Rm 0001 Rn
        return Ok(Inst::Usad8 {
            rd: rn,
            ra: rd,
            rm: bits(w, 11, 8) as u8,
            rn: rm,
        });
    }
    if w & 0x0FF0_00D0 == 0x0750_0010 || w & 0x0FF0_00D0 == 0x0750_00D0 {
        // SMMLA/SMMUL/SMMLS: 0111 0101 Rd Ra Rm 00R1 / 11R1 Rn
        return Ok(Inst::MulHigh {
            sub: w & 0x40 != 0,
            round: w & 0x20 != 0,
            rd: rn,
            ra: rd,
            rm: bits(w, 11, 8) as u8,
            rn: rm,
        });
    }
    if w & 0x0FF0_00D0 == 0x0740_0010 || w & 0x0FF0_00D0 == 0x0740_0050 {
        // SMLALD/SMLSLD: 0111 0100 RdHi RdLo Rm 0o X 1 Rn
        return Ok(Inst::DualMulLong {
            sub: w & 0x40 != 0,
            swap: w & 0x20 != 0,
            rd_hi: rn,
            rd_lo: rd,
            rm: bits(w, 11, 8) as u8,
            rn: rm,
        });
    }
    match w & 0x0FFF_0FF0 {
        0x06BF_0F30 => {
            return Ok(Inst::Rev {
                op: RevOp::Rev,
                rd,
                rm,
            });
        }
        0x06BF_0FB0 => {
            return Ok(Inst::Rev {
                op: RevOp::Rev16,
                rd,
                rm,
            });
        }
        0x06FF_0FB0 => {
            return Ok(Inst::Rev {
                op: RevOp::Revsh,
                rd,
                rm,
            });
        }
        _ => {}
    }
    if w & 0x0FF0_0030 == 0x0680_0010 {
        return Ok(Inst::Pkh {
            top_bottom: w & 0x40 != 0,
            rd: bits(w, 15, 12) as u8,
            rn,
            rm,
            shift: bits(w, 11, 7) as u8,
        });
    }
    // USAT/SSAT: 0110 11s1/0110 101s sat Rd imm5 sh 01 Rn.
    if w & 0x0FA0_0030 == 0x06A0_0010 {
        return Ok(Inst::Sat {
            signed: w & 0x0040_0000 == 0,
            sixteen: false,
            sat_imm: bits(w, 20, 16) as u8,
            rd,
            rn: rm,
            asr: w & 0x40 != 0,
            shift: bits(w, 11, 7) as u8,
        });
    }
    if w & 0x0FB0_0FF0 == 0x06A0_0F30 {
        return Ok(Inst::Sat {
            signed: w & 0x0040_0000 == 0,
            sixteen: true,
            sat_imm: bits(w, 19, 16) as u8,
            rd,
            rn: rm,
            asr: false,
            shift: 0,
        });
    }
    // Extend: 0110 1ooo Rn Rd rot 00 0111 Rm.
    if w & 0x0F80_03F0 == 0x0680_0070 {
        let (signed, kind) = match bits(w, 22, 20) {
            0b000 => (true, ExtKind::Byte16),
            0b010 => (true, ExtKind::Byte),
            0b011 => (true, ExtKind::Half),
            0b100 => (false, ExtKind::Byte16),
            0b110 => (false, ExtKind::Byte),
            0b111 => (false, ExtKind::Half),
            _ => return Err(unsupported(w, "reserved extend encoding")),
        };
        return Ok(Inst::Extend {
            signed,
            kind,
            rd,
            rn: (rn != 15).then_some(rn),
            rm,
            rotate: (bits(w, 11, 10) * 8) as u8,
        });
    }
    // Dual multiplies: 0111 0000 Rd Ra Rm 0o X 1 Rn.
    if w & 0x0FF0_0090 == 0x0700_0010 {
        let op = if w & 0x40 == 0 {
            DualMulOp::Smlad
        } else {
            DualMulOp::Smlsd
        };
        return Ok(Inst::DualMul {
            op,
            rd: rn,
            ra: rd,
            rm: bits(w, 11, 8) as u8,
            rn: rm,
            swap: w & 0x20 != 0,
        });
    }
    Err(unsupported(w, "media instruction"))
}

/// `MRC`/`MCR` (VFP transfers on coprocessors 10 and 11 are not decoded yet).
fn decode_coproc_reg(w: u32) -> Result<Inst> {
    let cp = bits(w, 11, 8) as u8;
    if cp == 10 || cp == 11 || w & 0x10 == 0 {
        return Err(unsupported(w, "VFP or coprocessor data operation"));
    }
    Ok(Inst::CoprocReg {
        load: w & (1 << 20) != 0,
        cp,
        opc1: bits(w, 23, 21) as u8,
        crn: bits(w, 19, 16) as u8,
        rt: bits(w, 15, 12) as u8,
        crm: (w & 0xF) as u8,
        opc2: bits(w, 7, 5) as u8,
    })
}

fn vfp_name(op: VfpOp, double: bool) -> &'static str {
    let i = usize::from(double);
    match op {
        VfpOp::Mla => ["vmla.f32", "vmla.f64"][i],
        VfpOp::Mls => ["vmls.f32", "vmls.f64"][i],
        VfpOp::Nmla => ["vnmla.f32", "vnmla.f64"][i],
        VfpOp::Nmls => ["vnmls.f32", "vnmls.f64"][i],
        VfpOp::Mul => ["vmul.f32", "vmul.f64"][i],
        VfpOp::Nmul => ["vnmul.f32", "vnmul.f64"][i],
        VfpOp::Add => ["vadd.f32", "vadd.f64"][i],
        VfpOp::Sub => ["vsub.f32", "vsub.f64"][i],
        VfpOp::Div => ["vdiv.f32", "vdiv.f64"][i],
        VfpOp::Mov => ["vmov.f32", "vmov.f64"][i],
        VfpOp::Abs => ["vabs.f32", "vabs.f64"][i],
        VfpOp::Neg => ["vneg.f32", "vneg.f64"][i],
        VfpOp::Sqrt => ["vsqrt.f32", "vsqrt.f64"][i],
        VfpOp::Cmp {
            signal_nan: false, ..
        } => ["vcmp.f32", "vcmp.f64"][i],
        VfpOp::Cmp {
            signal_nan: true, ..
        } => ["vcmpe.f32", "vcmpe.f64"][i],
        VfpOp::CvtDoubleToSingle => "vcvt.f32.f64",
        VfpOp::CvtSingleToDouble => "vcvt.f64.f32",
        VfpOp::CvtFromInt { signed: true } => ["vcvt.f32.s32", "vcvt.f64.s32"][i],
        VfpOp::CvtFromInt { signed: false } => ["vcvt.f32.u32", "vcvt.f64.u32"][i],
        VfpOp::CvtToInt {
            signed: true,
            round_zero: true,
        } => ["vcvt.s32.f32", "vcvt.s32.f64"][i],
        VfpOp::CvtToInt {
            signed: false,
            round_zero: true,
        } => ["vcvt.u32.f32", "vcvt.u32.f64"][i],
        VfpOp::CvtToInt {
            signed: true,
            round_zero: false,
        } => ["vcvtr.s32.f32", "vcvtr.s32.f64"][i],
        VfpOp::CvtToInt {
            signed: false,
            round_zero: false,
        } => ["vcvtr.u32.f32", "vcvtr.u32.f64"][i],
    }
}

/// Single register number from `Vx:bit`.
fn single_reg(v: u32, bit: u32) -> u8 {
    ((v << 1) | bit) as u8
}

/// Double register number; `bit` (D16-D31) does not exist on VFPv2.
fn double_reg(w: u32, v: u32, bit: u32) -> Result<u8> {
    if bit != 0 {
        return Err(unsupported(w, "D16-D31 do not exist on VFPv2"));
    }
    Ok(v as u8)
}

fn is_vfp_cp(w: u32) -> bool {
    matches!(bits(w, 11, 8), 10 | 11)
}

/// Coprocessor load/store class (`110`): VFP memory transfers only.
fn decode_cop110(w: u32) -> Result<Inst> {
    if !is_vfp_cp(w) {
        return Err(unsupported(w, "coprocessor load/store (non-VFP)"));
    }
    let double = bits(w, 11, 8) == 11;
    let (p, u, d_bit, wb, l) = (
        w & (1 << 24) != 0,
        w & (1 << 23) != 0,
        bits(w, 22, 22),
        w & (1 << 21) != 0,
        w & (1 << 20) != 0,
    );
    // 64-bit transfers between core registers and VFP registers.
    if w & 0x0FE0_00D0 == 0x0C40_0010 {
        let m = if double {
            double_reg(w, w & 0xF, bits(w, 5, 5))?
        } else {
            single_reg(w & 0xF, bits(w, 5, 5))
        };
        let (rt, rt2) = (bits(w, 15, 12) as u8, bits(w, 19, 16) as u8);
        if rt == 15 || rt2 == 15 || (l && rt == rt2) {
            return Err(unsupported(w, "unpredictable 64-bit VFP transfer"));
        }
        return Ok(Inst::VfpMov64 {
            to_core: l,
            double,
            rt,
            rt2,
            m,
        });
    }
    let vd = bits(w, 15, 12);
    let d = if double {
        double_reg(w, vd, d_bit)?
    } else {
        single_reg(vd, d_bit)
    };
    let rn = bits(w, 19, 16) as u8;
    let imm8 = bits(w, 7, 0) as u8;
    if p && !wb {
        return Ok(Inst::VfpMem {
            load: l,
            double,
            up: u,
            rn,
            d,
            offset: imm8,
        });
    }
    let valid = (!p && u) || (p && !u && wb);
    if !valid || imm8 == 0 {
        return Err(unsupported(
            w,
            "invalid VLDM/VSTM addressing mode or empty list",
        ));
    }
    if double
        && (!imm8.is_multiple_of(2) || imm8 / 2 > 16 || u32::from(d) + u32::from(imm8 / 2) > 16)
    {
        return Err(unsupported(
            w,
            "VLDM/VSTM double register range out of bounds",
        ));
    }
    if !double && u32::from(d) + u32::from(imm8) > 32 {
        return Err(unsupported(
            w,
            "VLDM/VSTM single register range out of bounds",
        ));
    }
    Ok(Inst::VfpBlock {
        load: l,
        double,
        pre: p,
        up: u,
        writeback: wb,
        rn,
        d,
        words: imm8,
    })
}

/// Coprocessor data/register class (`1110`): VFP data processing and core transfers, or `MRC`/`MCR`.
fn decode_cop111(w: u32) -> Result<Inst> {
    if !is_vfp_cp(w) {
        return decode_coproc_reg(w);
    }
    let double = bits(w, 11, 8) == 11;
    if w & 0x10 == 0 {
        return decode_vfp_data(w, double);
    }
    // Register transfers.
    let rt = bits(w, 15, 12) as u8;
    if !double && w & 0x0FE0_0F7F == 0x0E00_0A10 {
        // VMOV Sn <-> Rt: 1110 000 L Vn Rt 1010 N 00 1 0000
        let n = single_reg(bits(w, 19, 16), bits(w, 7, 7));
        if rt == 15 {
            return Err(unsupported(w, "VMOV with PC"));
        }
        return Ok(Inst::VfpMovCore {
            to_core: w & (1 << 20) != 0,
            n,
            rt,
        });
    }
    if !double && w & 0x0FE0_0FFF == 0x0EE0_0A10 {
        // VMSR: 1110 1110 reg Rt 1010 0001 0000 ; VMRS: 1110 1111 ...
        let reg = bits(w, 19, 16) as u8;
        return if w & (1 << 20) != 0 {
            Ok(Inst::VfpMrs { reg, rt })
        } else {
            Ok(Inst::VfpMsr { reg, rt })
        };
    }
    Err(unsupported(w, "VFP register transfer (scalar moves)"))
}

fn decode_vfp_data(w: u32, double: bool) -> Result<Inst> {
    let (vd, vn, vm) = (bits(w, 15, 12), bits(w, 19, 16), w & 0xF);
    let (d_bit, n_bit, m_bit) = (bits(w, 22, 22), bits(w, 7, 7), bits(w, 5, 5));
    let s_bit = w & 0x40 != 0;
    let reg = |v: u32, b: u32| -> Result<u8> {
        if double {
            double_reg(w, v, b)
        } else {
            Ok(single_reg(v, b))
        }
    };
    let p = w & (1 << 23) != 0;
    let qr = bits(w, 21, 20);

    if !p || qr == 0 {
        let op = if !p {
            match (qr, s_bit) {
                (0, false) => VfpOp::Mla,
                (0, true) => VfpOp::Mls,
                (1, false) => VfpOp::Nmls,
                (1, true) => VfpOp::Nmla,
                (2, false) => VfpOp::Mul,
                (2, true) => VfpOp::Nmul,
                (_, false) => VfpOp::Add,
                (_, true) => VfpOp::Sub,
            }
        } else if s_bit {
            return Err(unsupported(w, "reserved VFP data-processing encoding"));
        } else {
            VfpOp::Div
        };
        return Ok(Inst::Vfp {
            op,
            double,
            d: reg(vd, d_bit)?,
            n: reg(vn, n_bit)?,
            m: reg(vm, m_bit)?,
        });
    }
    if qr != 3 || !s_bit {
        // VMOV immediate (VFPv3) and other reserved forms.
        return Err(unsupported(w, "VFPv3 or reserved data-processing encoding"));
    }
    let single_d = single_reg(vd, d_bit);
    let single_m = single_reg(vm, m_bit);
    let unary = |op: VfpOp| -> Result<Inst> {
        Ok(Inst::Vfp {
            op,
            double,
            d: reg(vd, d_bit)?,
            n: 0,
            m: reg(vm, m_bit)?,
        })
    };
    match (vn, n_bit != 0) {
        (0, false) => unary(VfpOp::Mov),
        (0, true) => unary(VfpOp::Abs),
        (1, false) => unary(VfpOp::Neg),
        (1, true) => unary(VfpOp::Sqrt),
        (4, e) => unary(VfpOp::Cmp {
            signal_nan: e,
            zero: false,
        }),
        (5, e) => {
            if vm != 0 || m_bit != 0 {
                return Err(unsupported(w, "VCMP #0 with nonzero Vm"));
            }
            unary(VfpOp::Cmp {
                signal_nan: e,
                zero: true,
            })
        }
        (7, true) => {
            if double {
                Ok(Inst::Vfp {
                    op: VfpOp::CvtDoubleToSingle,
                    double: true,
                    d: single_d,
                    n: 0,
                    m: double_reg(w, vm, m_bit)?,
                })
            } else {
                Ok(Inst::Vfp {
                    op: VfpOp::CvtSingleToDouble,
                    double: false,
                    d: double_reg(w, vd, d_bit)?,
                    n: 0,
                    m: single_m,
                })
            }
        }
        (8, signed) => Ok(Inst::Vfp {
            op: VfpOp::CvtFromInt { signed },
            double,
            d: reg(vd, d_bit)?,
            n: 0,
            m: single_m,
        }),
        (12 | 13, round_zero) => Ok(Inst::Vfp {
            op: VfpOp::CvtToInt {
                signed: vn == 13,
                round_zero,
            },
            double,
            d: single_d,
            n: 0,
            m: reg(vm, m_bit)?,
        }),
        _ => Err(unsupported(w, "unsupported VFP extension encoding")),
    }
}

const PARALLEL_NAMES: [[&str; 6]; 6] = [
    ["sadd16", "sasx", "ssax", "ssub16", "sadd8", "ssub8"],
    ["qadd16", "qasx", "qsax", "qsub16", "qadd8", "qsub8"],
    ["shadd16", "shasx", "shsax", "shsub16", "shadd8", "shsub8"],
    ["uadd16", "uasx", "usax", "usub16", "uadd8", "usub8"],
    ["uqadd16", "uqasx", "uqsax", "uqsub16", "uqadd8", "uqsub8"],
    ["uhadd16", "uhasx", "uhsax", "uhsub16", "uhadd8", "uhsub8"],
];
