//! VFPv2 (VFP11) execution: single and double precision, FPSCR flags, NaN handling.
//!
//! Implemented: all arithmetic, compares, conversions, `VLDR/VSTR/VLDM/VSTM`, core transfers,
//! `VMRS/VMSR` of FPSCR. Flush-to-zero and default-NaN modes are honoured. The IOC, DZC and IDC
//! exception flags are set; **OFC, UFC and IXC are not computed**. Rounding modes other than
//! round-to-nearest, short vectors (`LEN`/`STRIDE`) and trapped exceptions return
//! `UnsupportedInstruction`.

use crate::cpu::Cpu;
use crate::decode::{Inst, VfpOp};
use crate::memory::Memory;
use kitsune_errors::{ErrorKind, KitsuneError, Result};
use std::ops::{Add, Div, Mul, Sub};

/// FPEXC enable bit.
pub const FPEXC_EN: u32 = 1 << 30;
const FPSCR_DN: u32 = 1 << 25;
const FPSCR_FZ: u32 = 1 << 24;
const FPSCR_WRITE_MASK: u32 = 0xF3F7_1F9F;
const IOC: u32 = 1 << 0;
const DZC: u32 = 1 << 1;
const IDC: u32 = 1 << 7;

/// VFP register file and control registers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Vfp {
    /// Single-precision registers as raw bits; `d[n]` overlays `s[2n]` (low) and `s[2n+1]` (high).
    pub s: [u32; 32],
    /// Floating-point status and control register.
    pub fpscr: u32,
    /// Floating-point exception register (bit 30 enables the VFP).
    pub fpexc: u32,
    /// FPSID value returned by `VMRS`. **Unverified for the 3DS**; the VFP11 value is assumed.
    pub fpsid: u32,
}

impl Default for Vfp {
    fn default() -> Self {
        Self {
            s: [0; 32],
            fpscr: 0,
            fpexc: FPEXC_EN,
            fpsid: 0x4101_20B4,
        }
    }
}

trait Fp:
    Copy + Add<Output = Self> + Sub<Output = Self> + Mul<Output = Self> + Div<Output = Self>
{
    fn is_nan_(self) -> bool;
    fn is_snan(self) -> bool;
    fn quiet(self) -> Self;
    fn default_nan() -> Self;
    fn is_denormal(self) -> bool;
    fn signed_zero(self) -> Self;
    fn is_inf_(self) -> bool;
    fn is_zero_(self) -> bool;
    fn sqrt_(self) -> Self;
    fn lt(self, o: Self) -> bool;
    fn eq_(self, o: Self) -> bool;
    fn is_negative(self) -> bool;
    /// Zero or a normal number: not a NaN, an infinity or a denormal.
    fn is_plain(self) -> bool;
}

macro_rules! impl_fp {
    ($t:ty, $bits:ty, $quiet_bit:expr, $default_nan:expr) => {
        impl Fp for $t {
            fn is_nan_(self) -> bool {
                self.is_nan()
            }
            fn is_snan(self) -> bool {
                self.is_nan() && self.to_bits() & $quiet_bit == 0
            }
            fn quiet(self) -> Self {
                <$t>::from_bits(self.to_bits() | $quiet_bit)
            }
            fn default_nan() -> Self {
                <$t>::from_bits($default_nan)
            }
            fn is_denormal(self) -> bool {
                self.is_subnormal()
            }
            fn signed_zero(self) -> Self {
                if self.is_sign_negative() { -0.0 } else { 0.0 }
            }
            fn is_inf_(self) -> bool {
                self.is_infinite()
            }
            fn is_zero_(self) -> bool {
                self == 0.0
            }
            fn sqrt_(self) -> Self {
                self.sqrt()
            }
            fn lt(self, o: Self) -> bool {
                self < o
            }
            fn eq_(self, o: Self) -> bool {
                self == o
            }
            fn is_negative(self) -> bool {
                self.is_sign_negative()
            }
            #[inline(always)]
            fn is_plain(self) -> bool {
                self.is_normal() || self == 0.0
            }
        }
    };
}
impl_fp!(f32, u32, 0x0040_0000u32, 0x7FC0_0000u32);
impl_fp!(f64, u64, 0x0008_0000_0000_0000u64, 0x7FF8_0000_0000_0000u64);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Arith {
    Add,
    Sub,
    Mul,
    Div,
}

fn unsupported(why: &str, pc: u32) -> KitsuneError {
    KitsuneError::new(ErrorKind::UnsupportedInstruction, why.to_string())
        .with_context("pc", format!("{pc:#010x}"))
}

impl Cpu {
    fn vfp_flush<T: Fp>(&mut self, x: T) -> T {
        if self.vfp.fpscr & FPSCR_FZ != 0 && x.is_denormal() {
            self.vfp.fpscr |= IDC;
            x.signed_zero()
        } else {
            x
        }
    }

    fn vfp_flush_result<T: Fp>(&mut self, x: T) -> T {
        if self.vfp.fpscr & FPSCR_FZ != 0 && x.is_denormal() {
            x.signed_zero()
        } else {
            x
        }
    }

    /// ARM `FPProcessNaNs`: returns `Some(result)` when an operand is a NaN.
    fn vfp_nan<T: Fp>(&mut self, ops: &[T]) -> Option<T> {
        if !ops.iter().any(|o| o.is_nan_()) {
            return None;
        }
        if ops.iter().any(|o| o.is_snan()) {
            self.vfp.fpscr |= IOC;
        }
        if self.vfp.fpscr & FPSCR_DN != 0 {
            return Some(T::default_nan());
        }
        let pick = ops
            .iter()
            .find(|o| o.is_snan())
            .or_else(|| ops.iter().find(|o| o.is_nan_()))
            .copied()
            .unwrap_or_else(T::default_nan);
        Some(pick.quiet())
    }

    /// One arithmetic operation with the VFP's handling of NaNs, denormals and exceptions.
    #[inline]
    fn vfp_arith<T: Fp>(&mut self, op: Arith, a: T, b: T) -> T {
        // Operands and a result that are all zero or normal numbers touch none of the special
        // cases below: nothing to flush, no NaN, no invalid operation, no division by zero
        // (that gives an infinity). The host's own operation is then the whole answer.
        if a.is_plain() && b.is_plain() {
            let r = match op {
                Arith::Add => a + b,
                Arith::Sub => a - b,
                Arith::Mul => a * b,
                Arith::Div => a / b,
            };
            if r.is_plain() {
                return r;
            }
        }
        self.vfp_arith_checked(op, a, b)
    }

    #[inline(never)]
    fn vfp_arith_checked<T: Fp>(&mut self, op: Arith, a: T, b: T) -> T {
        let (a, b) = (self.vfp_flush(a), self.vfp_flush(b));
        if let Some(n) = self.vfp_nan(&[a, b]) {
            return n;
        }
        let invalid = match op {
            Arith::Add => a.is_inf_() && b.is_inf_() && a.is_negative() != b.is_negative(),
            Arith::Sub => a.is_inf_() && b.is_inf_() && a.is_negative() == b.is_negative(),
            Arith::Mul => (a.is_inf_() && b.is_zero_()) || (a.is_zero_() && b.is_inf_()),
            Arith::Div => (a.is_zero_() && b.is_zero_()) || (a.is_inf_() && b.is_inf_()),
        };
        if invalid {
            self.vfp.fpscr |= IOC;
            return T::default_nan();
        }
        if op == Arith::Div && b.is_zero_() && !a.is_zero_() && !a.is_inf_() {
            self.vfp.fpscr |= DZC;
        }
        let r = match op {
            Arith::Add => a + b,
            Arith::Sub => a - b,
            Arith::Mul => a * b,
            Arith::Div => a / b,
        };
        self.vfp_flush_result(r)
    }

    fn vfp_compare<T: Fp>(&mut self, a: T, b: T, signal_nan: bool) {
        let (a, b) = (self.vfp_flush(a), self.vfp_flush(b));
        let flags: u32 = if a.is_nan_() || b.is_nan_() {
            if signal_nan || a.is_snan() || b.is_snan() {
                self.vfp.fpscr |= IOC;
            }
            0b0011
        } else if a.eq_(b) {
            0b0110
        } else if a.lt(b) {
            0b1000
        } else {
            0b0010
        };
        self.vfp.fpscr = (self.vfp.fpscr & 0x0FFF_FFFF) | (flags << 28);
    }

    fn vfp_to_int<T: Fp + Into<f64>>(&mut self, x: T, signed: bool, round_zero: bool) -> u32 {
        let x = self.vfp_flush(x);
        if x.is_nan_() {
            self.vfp.fpscr |= IOC;
            return 0;
        }
        let v: f64 = x.into();
        let r = if round_zero {
            v.trunc()
        } else {
            v.round_ties_even()
        };
        let (lo, hi) = if signed {
            (-2147483648.0, 2147483647.0)
        } else {
            (0.0, 4294967295.0)
        };
        if r < lo || r > hi {
            self.vfp.fpscr |= IOC;
            return match (signed, r < lo) {
                (true, true) => 0x8000_0000,
                (true, false) => 0x7FFF_FFFF,
                (false, true) => 0,
                (false, false) => 0xFFFF_FFFF,
            };
        }
        if signed { r as i32 as u32 } else { r as u32 }
    }

    fn s_f32(&self, i: u8) -> f32 {
        f32::from_bits(self.vfp.s[usize::from(i)])
    }
    fn set_s_f32(&mut self, i: u8, v: f32) {
        self.vfp.s[usize::from(i)] = v.to_bits();
    }
    fn d_f64(&self, i: u8) -> f64 {
        // (A conversion from an integer names a single-precision register, up to 31, where
        // the others name a double: its value as a double is read too, and not used.)
        let i = usize::from(i & 15) * 2;
        f64::from_bits((u64::from(self.vfp.s[i + 1]) << 32) | u64::from(self.vfp.s[i]))
    }
    fn set_d_f64(&mut self, i: u8, v: f64) {
        let (i, b) = (usize::from(i) * 2, v.to_bits());
        self.vfp.s[i] = b as u32;
        self.vfp.s[i + 1] = (b >> 32) as u32;
    }

    fn vfp_ready(&self, pc: u32) -> Result<()> {
        if self.vfp.fpexc & FPEXC_EN == 0 {
            return Err(unsupported("VFP is disabled (FPEXC.EN is clear)", pc));
        }
        Ok(())
    }

    fn vfp_check_modes(&self, pc: u32) -> Result<()> {
        let f = self.vfp.fpscr;
        if (f >> 22) & 3 != 0 {
            return Err(unsupported(
                "FPSCR rounding mode other than nearest is not implemented",
                pc,
            ));
        }
        if (f >> 16) & 7 != 0 {
            return Err(unsupported(
                "VFP short vectors (FPSCR.LEN) are not implemented",
                pc,
            ));
        }
        if f & 0x1F00 != 0 {
            return Err(unsupported(
                "trapped VFP exceptions are not implemented",
                pc,
            ));
        }
        Ok(())
    }

    /// Whether a VFP data-processing instruction can run: the VFP is enabled and FPSCR asks
    /// for nothing that is not implemented. What [`Cpu::exec_vfp`] checks, as one test.
    #[inline(always)]
    pub(crate) fn vfp_runs(&self) -> bool {
        self.vfp.fpexc & FPEXC_EN != 0 && self.vfp.fpscr & ((3 << 22) | (7 << 16) | 0x1F00) == 0
    }

    /// Whether the VFP is enabled.
    #[inline(always)]
    pub(crate) fn vfp_enabled(&self) -> bool {
        self.vfp.fpexc & FPEXC_EN != 0
    }

    /// `VLDR`/`VSTR`, with the VFP known to be enabled.
    #[inline(always)]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn vfp_mem<M: Memory + ?Sized>(
        &mut self,
        mem: &mut M,
        load: bool,
        double: bool,
        up: bool,
        rn: u8,
        d: u8,
        offset: u8,
    ) -> Result<()> {
        let base = if rn == 15 {
            self.regs[15].wrapping_add(8) & !3
        } else {
            self.regs[usize::from(rn)]
        };
        let off = u32::from(offset) * 4;
        let addr = if up {
            base.wrapping_add(off)
        } else {
            base.wrapping_sub(off)
        };
        if double {
            if load {
                let (lo, hi) = (mem.read_u32(addr)?, mem.read_u32(addr.wrapping_add(4))?);
                self.vfp.s[usize::from(d) * 2] = lo;
                self.vfp.s[usize::from(d) * 2 + 1] = hi;
            } else {
                mem.write_u32(addr, self.vfp.s[usize::from(d) * 2])?;
                mem.write_u32(addr.wrapping_add(4), self.vfp.s[usize::from(d) * 2 + 1])?;
            }
        } else if load {
            self.vfp.s[usize::from(d)] = mem.read_u32(addr)?;
        } else {
            mem.write_u32(addr, self.vfp.s[usize::from(d)])?;
        }
        Ok(())
    }

    pub(crate) fn exec_vfp<M: Memory + ?Sized>(&mut self, mem: &mut M, inst: Inst) -> Result<()> {
        let pc = self.regs[15];
        self.vfp_ready(pc)?;
        match inst {
            Inst::Vfp {
                op,
                double,
                d,
                n,
                m,
            } => {
                self.vfp_check_modes(pc)?;
                if double {
                    self.vfp_op_f64(op, d, n, m)
                } else {
                    self.vfp_op_f32(op, d, n, m)
                }
            }
            Inst::VfpMem {
                load,
                double,
                up,
                rn,
                d,
                offset,
            } => self.vfp_mem(mem, load, double, up, rn, d, offset),
            Inst::VfpBlock {
                load,
                pre,
                up,
                writeback,
                rn,
                d,
                words,
                ..
            } => {
                if rn == 15 && writeback {
                    return Err(unsupported("VLDM/VSTM writeback with PC as base", pc));
                }
                let base = if rn == 15 {
                    self.regs[15].wrapping_add(8) & !3
                } else {
                    self.regs[usize::from(rn)]
                };
                let bytes = u32::from(words) * 4;
                let (start, new_base) = match (pre, up) {
                    (true, false) => (base.wrapping_sub(bytes), base.wrapping_sub(bytes)),
                    _ => (base, base.wrapping_add(bytes)),
                };
                // Words are consecutive in s-register order, which for doubles is d-register order
                // with the low word first.
                let first = usize::from(d) * if self.block_is_double(&inst) { 2 } else { 1 };
                if load {
                    // Read everything first so a faulting access changes no register. The
                    // decoder only lets through lists that fit the register file.
                    let words = usize::from(words);
                    let mut vals = [0u32; 32];
                    for (i, v) in vals[..words].iter_mut().enumerate() {
                        *v = mem.read_u32(start.wrapping_add(i as u32 * 4))?;
                    }
                    self.vfp.s[first..first + words].copy_from_slice(&vals[..words]);
                } else {
                    for i in 0..usize::from(words) {
                        mem.write_u32(start.wrapping_add(i as u32 * 4), self.vfp.s[first + i])?;
                    }
                }
                if writeback {
                    self.regs[usize::from(rn)] = new_base;
                }
                Ok(())
            }
            Inst::VfpMovCore { to_core, n, rt } => {
                if to_core {
                    self.regs[usize::from(rt)] = self.vfp.s[usize::from(n)];
                } else {
                    self.vfp.s[usize::from(n)] = self.regs[usize::from(rt)];
                }
                Ok(())
            }
            Inst::VfpMov64 {
                to_core,
                double,
                rt,
                rt2,
                m,
            } => {
                let first = usize::from(m) * if double { 2 } else { 1 };
                if !double && first + 1 >= 32 {
                    return Err(unsupported("VMOV of Sm,Sm+1 past s31", pc));
                }
                if to_core {
                    self.regs[usize::from(rt)] = self.vfp.s[first];
                    self.regs[usize::from(rt2)] = self.vfp.s[first + 1];
                } else {
                    self.vfp.s[first] = self.regs[usize::from(rt)];
                    self.vfp.s[first + 1] = self.regs[usize::from(rt2)];
                }
                Ok(())
            }
            Inst::VfpMrs { reg, rt } => {
                let v = match reg {
                    0 => self.vfp.fpsid,
                    1 => self.vfp.fpscr,
                    _ => {
                        return Err(unsupported(
                            "VMRS of a privileged or unknown VFP register",
                            pc,
                        ));
                    }
                };
                if rt == 15 {
                    if reg != 1 {
                        return Err(unsupported("VMRS APSR_nzcv only exists for FPSCR", pc));
                    }
                    self.n = v >> 31 != 0;
                    self.z = v >> 30 & 1 != 0;
                    self.c = v >> 29 & 1 != 0;
                    self.v = v >> 28 & 1 != 0;
                } else {
                    self.regs[usize::from(rt)] = v;
                }
                Ok(())
            }
            Inst::VfpMsr { reg, rt } => {
                if reg != 1 || rt == 15 {
                    return Err(unsupported(
                        "VMSR only supports FPSCR from a core register",
                        pc,
                    ));
                }
                self.vfp.fpscr = self.regs[usize::from(rt)] & FPSCR_WRITE_MASK;
                Ok(())
            }
            _ => Err(unsupported("not a VFP instruction", pc)),
        }
    }

    fn block_is_double(&self, inst: &Inst) -> bool {
        matches!(inst, Inst::VfpBlock { double: true, .. })
    }

    pub(crate) fn vfp_op_f32(&mut self, op: VfpOp, d: u8, n: u8, m: u8) -> Result<()> {
        let (vn, vm) = (self.s_f32(n), self.s_f32(m));
        let vd = self.s_f32(d);
        let neg = |x: f32| f32::from_bits(x.to_bits() ^ 0x8000_0000);
        let r = match op {
            VfpOp::Add => self.vfp_arith(Arith::Add, vn, vm),
            VfpOp::Sub => self.vfp_arith(Arith::Sub, vn, vm),
            VfpOp::Mul => self.vfp_arith(Arith::Mul, vn, vm),
            VfpOp::Div => self.vfp_arith(Arith::Div, vn, vm),
            VfpOp::Nmul => {
                let p = self.vfp_arith(Arith::Mul, vn, vm);
                neg(p)
            }
            VfpOp::Mla => {
                let p = self.vfp_arith(Arith::Mul, vn, vm);
                self.vfp_arith(Arith::Add, vd, p)
            }
            VfpOp::Mls => {
                let p = self.vfp_arith(Arith::Mul, vn, vm);
                self.vfp_arith(Arith::Sub, vd, p)
            }
            VfpOp::Nmla => {
                let p = self.vfp_arith(Arith::Mul, vn, vm);
                let s = self.vfp_arith(Arith::Add, vd, p);
                neg(s)
            }
            VfpOp::Nmls => {
                let p = self.vfp_arith(Arith::Mul, vn, vm);
                self.vfp_arith(Arith::Sub, p, vd)
            }
            VfpOp::Mov => vm,
            VfpOp::Abs => f32::from_bits(vm.to_bits() & 0x7FFF_FFFF),
            VfpOp::Neg => neg(vm),
            VfpOp::Sqrt => {
                let x = self.vfp_flush(vm);
                if let Some(nan) = self.vfp_nan(&[x]) {
                    nan
                } else if x < 0.0 {
                    self.vfp.fpscr |= IOC;
                    f32::default_nan()
                } else {
                    self.vfp_flush_result(x.sqrt_())
                }
            }
            VfpOp::Cmp { signal_nan, zero } => {
                let rhs = if zero { 0.0 } else { vm };
                self.vfp_compare(vd, rhs, signal_nan);
                return Ok(());
            }
            VfpOp::CvtSingleToDouble => {
                let x = self.vfp_flush(vm);
                let r = if let Some(nan) = self.vfp_nan(&[x]) {
                    f64::from(nan)
                } else {
                    f64::from(x)
                };
                self.set_d_f64(d, r);
                return Ok(());
            }
            VfpOp::CvtFromInt { signed } => {
                let i = self.vfp.s[usize::from(m)];
                if signed { i as i32 as f32 } else { i as f32 }
            }
            VfpOp::CvtToInt { signed, round_zero } => {
                let r = self.vfp_to_int(vm, signed, round_zero);
                self.vfp.s[usize::from(d)] = r;
                return Ok(());
            }
            VfpOp::CvtDoubleToSingle => {
                return Err(unsupported(
                    "double-to-single decoded as single",
                    self.regs[15],
                ));
            }
        };
        self.set_s_f32(d, r);
        Ok(())
    }

    pub(crate) fn vfp_op_f64(&mut self, op: VfpOp, d: u8, n: u8, m: u8) -> Result<()> {
        let (vn, vm) = (self.d_f64(n), self.d_f64(m));
        let vd = self.d_f64(d);
        let neg = |x: f64| f64::from_bits(x.to_bits() ^ 0x8000_0000_0000_0000);
        let r = match op {
            VfpOp::Add => self.vfp_arith(Arith::Add, vn, vm),
            VfpOp::Sub => self.vfp_arith(Arith::Sub, vn, vm),
            VfpOp::Mul => self.vfp_arith(Arith::Mul, vn, vm),
            VfpOp::Div => self.vfp_arith(Arith::Div, vn, vm),
            VfpOp::Nmul => {
                let p = self.vfp_arith(Arith::Mul, vn, vm);
                neg(p)
            }
            VfpOp::Mla => {
                let p = self.vfp_arith(Arith::Mul, vn, vm);
                self.vfp_arith(Arith::Add, vd, p)
            }
            VfpOp::Mls => {
                let p = self.vfp_arith(Arith::Mul, vn, vm);
                self.vfp_arith(Arith::Sub, vd, p)
            }
            VfpOp::Nmla => {
                let p = self.vfp_arith(Arith::Mul, vn, vm);
                let s = self.vfp_arith(Arith::Add, vd, p);
                neg(s)
            }
            VfpOp::Nmls => {
                let p = self.vfp_arith(Arith::Mul, vn, vm);
                self.vfp_arith(Arith::Sub, p, vd)
            }
            VfpOp::Mov => vm,
            VfpOp::Abs => f64::from_bits(vm.to_bits() & 0x7FFF_FFFF_FFFF_FFFF),
            VfpOp::Neg => neg(vm),
            VfpOp::Sqrt => {
                let x = self.vfp_flush(vm);
                if let Some(nan) = self.vfp_nan(&[x]) {
                    nan
                } else if x < 0.0 {
                    self.vfp.fpscr |= IOC;
                    f64::default_nan()
                } else {
                    self.vfp_flush_result(x.sqrt_())
                }
            }
            VfpOp::Cmp { signal_nan, zero } => {
                let rhs = if zero { 0.0 } else { vm };
                self.vfp_compare(vd, rhs, signal_nan);
                return Ok(());
            }
            VfpOp::CvtDoubleToSingle => {
                let x = self.vfp_flush(vm);
                let r = if let Some(nan) = self.vfp_nan(&[x]) {
                    nan as f32
                } else {
                    x as f32
                };
                let r = self.vfp_flush_result(r);
                self.set_s_f32(d, r);
                return Ok(());
            }
            VfpOp::CvtFromInt { signed } => {
                let i = self.vfp.s[usize::from(m)];
                if signed {
                    f64::from(i as i32)
                } else {
                    f64::from(i)
                }
            }
            VfpOp::CvtToInt { signed, round_zero } => {
                let r = self.vfp_to_int(vm, signed, round_zero);
                self.vfp.s[usize::from(d)] = r;
                return Ok(());
            }
            VfpOp::CvtSingleToDouble => {
                return Err(unsupported(
                    "single-to-double decoded as double",
                    self.regs[15],
                ));
            }
        };
        self.set_d_f64(d, r);
        Ok(())
    }
}

kitsune_memory::impl_state!(Vfp {
    s,
    fpscr,
    fpexc,
    fpsid
});

#[cfg(test)]
mod tests {
    use super::*;

    /// The shortcut for plain numbers must give what the full route gives, bit for bit, and
    /// leave FPSCR as it would: every pair of values that sit on an edge, in every mode that
    /// changes arithmetic.
    #[test]
    fn the_shortcut_for_plain_numbers_matches_the_full_route() {
        let edges32: Vec<f32> = [
            0x0000_0000u32,
            0x8000_0000,
            0x0000_0001,
            0x007F_FFFF,
            0x0080_0000,
            0x8080_0000,
            0x0080_0001,
            0x3F80_0000,
            0xBF80_0000,
            0x3F00_0000,
            0x4049_0FDB,
            0x7F7F_FFFF,
            0xFF7F_FFFF,
            0x7F80_0000,
            0xFF80_0000,
            0x7FC0_0000,
            0x7F80_0001,
            0x0100_0000,
            0x3380_0000,
            0x1E3C_E508,
        ]
        .into_iter()
        .map(f32::from_bits)
        .collect();
        let edges64: Vec<f64> = edges32
            .iter()
            .map(|&x| f64::from(x))
            .chain(
                [
                    0x0000_0000_0000_0001u64,
                    0x0010_0000_0000_0000,
                    0x7FEF_FFFF_FFFF_FFFF,
                    0x7FF0_0000_0000_0001,
                    0x0020_0000_0000_0000,
                ]
                .into_iter()
                .map(f64::from_bits),
            )
            .collect();
        let ops = [Arith::Add, Arith::Sub, Arith::Mul, Arith::Div];
        for fpscr in [0, FPSCR_FZ, FPSCR_DN, FPSCR_FZ | FPSCR_DN] {
            for op in ops {
                for &a in &edges32 {
                    for &b in &edges32 {
                        let (mut fast, mut full) = (Cpu::default(), Cpu::default());
                        fast.vfp.fpscr = fpscr;
                        full.vfp.fpscr = fpscr;
                        let (x, y) = (fast.vfp_arith(op, a, b), full.vfp_arith_checked(op, a, b));
                        assert_eq!(x.to_bits(), y.to_bits(), "{a:e} {b:e} fpscr {fpscr:#x}");
                        assert_eq!(fast.vfp.fpscr, full.vfp.fpscr, "{a:e} {b:e}");
                    }
                }
                for &a in &edges64 {
                    for &b in &edges64 {
                        let (mut fast, mut full) = (Cpu::default(), Cpu::default());
                        fast.vfp.fpscr = fpscr;
                        full.vfp.fpscr = fpscr;
                        let (x, y) = (fast.vfp_arith(op, a, b), full.vfp_arith_checked(op, a, b));
                        assert_eq!(x.to_bits(), y.to_bits(), "{a:e} {b:e} fpscr {fpscr:#x}");
                        assert_eq!(fast.vfp.fpscr, full.vfp.fpscr, "{a:e} {b:e}");
                    }
                }
            }
        }
    }
}
