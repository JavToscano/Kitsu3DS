//! An assembler for the ARM64 instructions the translator emits.
//!
//! Encodings follow Arm's "A64 Instruction Set Architecture" reference. Registers are numbers
//! 0-30; 31 is the zero register or the stack pointer, as each instruction defines.

/// A host condition code (the game's ARM conditions have the same numbers).
pub type Cond = u32;

/// Not equal.
pub const NE: Cond = 1;
/// Equal.
pub const EQ: Cond = 0;
/// Carry set.
pub const CS: Cond = 2;
/// Negative.
pub const MI: Cond = 4;
/// Overflow.
pub const VS: Cond = 6;

/// The zero register (or the stack pointer).
pub const ZR: u32 = 31;

/// Shift applied to the second register of an instruction.
#[derive(Clone, Copy)]
pub enum Sh {
    /// Left.
    Lsl = 0,
    /// Right, zeros in.
    Lsr = 1,
}

/// A floating-point operation on two registers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum FloatOp {
    Add,
    Sub,
    Mul,
    Div,
}

/// A forward branch waiting for its target.
#[derive(Clone, Copy)]
pub struct Patch(usize);

/// Code being assembled, one 32-bit word per instruction.
#[derive(Default)]
pub struct Asm {
    /// The words so far.
    pub code: Vec<u32>,
}

impl Asm {
    /// Index of the next instruction.
    pub fn here(&self) -> usize {
        self.code.len()
    }

    /// Appends an instruction given as its word.
    pub fn word(&mut self, word: u32) {
        self.put(word);
    }

    fn put(&mut self, word: u32) {
        self.code.push(word);
    }

    /// `rd = value`, in one or two instructions (32-bit register).
    pub fn mov_imm(&mut self, rd: u32, value: u32) {
        let (lo, hi) = (value & 0xFFFF, value >> 16);
        if hi == 0 {
            self.put(0x5280_0000 | (lo << 5) | rd);
        } else {
            self.put(0x52A0_0000 | (hi << 5) | rd);
            if lo != 0 {
                self.put(0x7280_0000 | (lo << 5) | rd);
            }
        }
    }

    /// `rd = rm` (32-bit).
    pub fn mov(&mut self, rd: u32, rm: u32) {
        self.put(0x2A00_03E0 | (rm << 16) | rd);
    }

    /// `rd = rm` (64-bit).
    pub fn mov_x(&mut self, rd: u32, rm: u32) {
        self.put(0xAA00_03E0 | (rm << 16) | rd);
    }

    fn shifted(&mut self, base: u32, rd: u32, rn: u32, rm: u32, sh: Sh, amount: u32) {
        self.put(base | ((sh as u32) << 22) | (rm << 16) | ((amount & 31) << 10) | (rn << 5) | rd);
    }

    /// `rd = rn + rm`, optionally setting the flags.
    pub fn add(&mut self, rd: u32, rn: u32, rm: u32, flags: bool) {
        self.shifted(
            if flags { 0x2B00_0000 } else { 0x0B00_0000 },
            rd,
            rn,
            rm,
            Sh::Lsl,
            0,
        );
    }

    /// `rd = rn - rm`, optionally setting the flags.
    pub fn sub(&mut self, rd: u32, rn: u32, rm: u32, flags: bool) {
        self.shifted(
            if flags { 0x6B00_0000 } else { 0x4B00_0000 },
            rd,
            rn,
            rm,
            Sh::Lsl,
            0,
        );
    }

    /// `rd = rn - (rm shifted)`.
    pub fn sub_shifted(&mut self, rd: u32, rn: u32, rm: u32, sh: Sh, amount: u32) {
        self.shifted(0x4B00_0000, rd, rn, rm, sh, amount);
    }

    /// `rd = value` (64-bit), in one to four instructions.
    pub fn mov_imm_x(&mut self, rd: u32, value: u64) {
        self.put(0xD280_0000 | ((value as u32 & 0xFFFF) << 5) | rd);
        for part in 1..4 {
            let bits = (value >> (16 * part)) as u32 & 0xFFFF;
            if bits != 0 {
                self.put(0xF280_0000 | (part << 21) | (bits << 5) | rd);
            }
        }
    }

    /// `rd = rn + rm + carry`, optionally setting the flags.
    pub fn adc(&mut self, rd: u32, rn: u32, rm: u32, flags: bool) {
        self.put(if flags { 0x3A00_0000 } else { 0x1A00_0000 } | (rm << 16) | (rn << 5) | rd);
    }

    /// `rd = rn - rm - !carry`, optionally setting the flags.
    pub fn sbc(&mut self, rd: u32, rn: u32, rm: u32, flags: bool) {
        self.put(if flags { 0x7A00_0000 } else { 0x5A00_0000 } | (rm << 16) | (rn << 5) | rd);
    }

    /// `rd = rn & rm`.
    pub fn and(&mut self, rd: u32, rn: u32, rm: u32) {
        self.shifted(0x0A00_0000, rd, rn, rm, Sh::Lsl, 0);
    }

    /// `rd = rn & !rm`.
    pub fn bic(&mut self, rd: u32, rn: u32, rm: u32) {
        self.shifted(0x0A20_0000, rd, rn, rm, Sh::Lsl, 0);
    }

    /// `rd = rn | (rm shifted)`.
    pub fn orr_shifted(&mut self, rd: u32, rn: u32, rm: u32, sh: Sh, amount: u32) {
        self.shifted(0x2A00_0000, rd, rn, rm, sh, amount);
    }

    /// `rd = rn | rm`.
    pub fn orr(&mut self, rd: u32, rn: u32, rm: u32) {
        self.orr_shifted(rd, rn, rm, Sh::Lsl, 0);
    }

    /// `rd = rn ^ rm`.
    pub fn eor(&mut self, rd: u32, rn: u32, rm: u32) {
        self.shifted(0x4A00_0000, rd, rn, rm, Sh::Lsl, 0);
    }

    /// `rd = !rm`.
    pub fn mvn(&mut self, rd: u32, rm: u32) {
        self.shifted(0x2A20_0000, rd, ZR, rm, Sh::Lsl, 0);
    }

    /// `rd = rn + imm` or `rn - imm` (`imm` below 4096), optionally setting the flags.
    pub fn add_imm(&mut self, rd: u32, rn: u32, imm: u32, subtract: bool, flags: bool) {
        debug_assert!(imm < 4096);
        let base = 0x1100_0000 | (u32::from(subtract) << 30) | (u32::from(flags) << 29);
        self.put(base | (imm << 10) | (rn << 5) | rd);
    }

    /// Sets the flags for `rn - 0`.
    pub fn cmp_zero(&mut self, rn: u32) {
        self.add_imm(ZR, rn, 0, true, true);
    }

    /// `rd = rn << amount` (`amount` 1-31).
    pub fn lsl(&mut self, rd: u32, rn: u32, amount: u32) {
        self.put(
            0x5300_0000 | (((32 - amount) & 31) << 16) | ((31 - amount) << 10) | (rn << 5) | rd,
        );
    }

    /// `rd = rn >> amount`, zeros in (`amount` 0-31).
    pub fn lsr(&mut self, rd: u32, rn: u32, amount: u32) {
        self.put(0x5300_7C00 | (amount << 16) | (rn << 5) | rd);
    }

    /// `rd = rn >> amount`, sign in (`amount` 0-31).
    pub fn asr(&mut self, rd: u32, rn: u32, amount: u32) {
        self.put(0x1300_7C00 | (amount << 16) | (rn << 5) | rd);
    }

    /// `rd` = the low `bits` bits of `rn` (8 or 16), sign-extended.
    pub fn sign_extend(&mut self, rd: u32, rn: u32, bits: u32) {
        self.put(0x1300_0000 | ((bits - 1) << 10) | (rn << 5) | rd);
    }

    /// `rd = rn` rotated right by `amount` (0-31).
    pub fn ror(&mut self, rd: u32, rn: u32, amount: u32) {
        self.put(0x1380_0000 | (rn << 16) | (amount << 10) | (rn << 5) | rd);
    }

    /// `rd` = bit `bit` of `rn`.
    pub fn bit(&mut self, rd: u32, rn: u32, bit: u32) {
        self.field(rd, rn, bit, 1);
    }

    /// `rd` = the `width` bits of `rn` from bit `low` up.
    pub fn field(&mut self, rd: u32, rn: u32, low: u32, width: u32) {
        self.put(0x5300_0000 | (low << 16) | ((low + width - 1) << 10) | (rn << 5) | rd);
    }

    /// `rd = rn + (rm << amount)` (64-bit).
    pub fn add_x_shifted(&mut self, rd: u32, rn: u32, rm: u32, amount: u32) {
        self.put(0x8B00_0000 | (rm << 16) | (amount << 10) | (rn << 5) | rd);
    }

    /// `rd = rn + 4096` (64-bit).
    pub fn add_x_page(&mut self, rd: u32, rn: u32) {
        self.put(0x9140_0400 | (rn << 5) | rd);
    }

    /// `rd = rn ^ rm` (64-bit).
    pub fn eor_x(&mut self, rd: u32, rn: u32, rm: u32) {
        self.put(0xCA00_0000 | (rm << 16) | (rn << 5) | rd);
    }

    /// Loads two 64-bit registers from `rn + offset`.
    pub fn load_pair_at(&mut self, a: u32, b: u32, rn: u32, offset: u32) {
        self.put(0xA940_0000 | ((offset / 8) << 15) | (b << 10) | (rn << 5) | a);
    }

    /// Loads (`load`) or stores `1 << width` bytes at `rn + rm` (64-bit registers; the value
    /// is the 32-bit `rt`, zero-extended when loaded).
    pub fn transfer_indexed(&mut self, load: bool, width: u32, rt: u32, rn: u32, rm: u32) {
        let base = 0x3820_6800 | (width << 30) | (u32::from(load) << 22);
        self.put(base | (rm << 16) | (rn << 5) | rt);
    }

    /// `rt` = the host's flags, in bits 31-28.
    pub fn get_flags(&mut self, rt: u32) {
        self.put(0xD53B_4200 | rt);
    }

    /// A jump to be given its target later, taken if the 64-bit `rt` is not zero.
    pub fn cbnz_x(&mut self, rt: u32) -> Patch {
        self.put(0xB500_0000 | rt);
        Patch(self.here() - 1)
    }

    /// A jump to be given its target later, taken if bit 12 of `rt` is set.
    pub fn tbnz_bit12(&mut self, rt: u32) -> Patch {
        self.put(0x3760_0000 | rt);
        Patch(self.here() - 1)
    }

    /// `rd = 1` if `cond` holds, else 0.
    pub fn cset(&mut self, rd: u32, cond: Cond) {
        self.put(0x1A9F_07E0 | ((cond ^ 1) << 12) | rd);
    }

    fn mem(&mut self, base: u32, scale: u32, rt: u32, rn: u32, offset: u32) {
        debug_assert!(offset.is_multiple_of(scale) && offset / scale < 4096);
        self.put(base | ((offset / scale) << 10) | (rn << 5) | rt);
    }

    /// Loads the 32-bit word at `rn + offset`.
    pub fn ldr(&mut self, rt: u32, rn: u32, offset: u32) {
        self.mem(0xB940_0000, 4, rt, rn, offset);
    }

    /// Stores a 32-bit word at `rn + offset`.
    pub fn str(&mut self, rt: u32, rn: u32, offset: u32) {
        self.mem(0xB900_0000, 4, rt, rn, offset);
    }

    /// Loads the 64-bit word at `rn + offset`.
    pub fn ldr_x(&mut self, rt: u32, rn: u32, offset: u32) {
        self.mem(0xF940_0000, 8, rt, rn, offset);
    }

    /// Loads the byte at `rn + offset`.
    pub fn ldrb(&mut self, rt: u32, rn: u32, offset: u32) {
        self.mem(0x3940_0000, 1, rt, rn, offset);
    }

    /// Stores a byte at `rn + offset`.
    pub fn strb(&mut self, rt: u32, rn: u32, offset: u32) {
        self.mem(0x3900_0000, 1, rt, rn, offset);
    }

    /// Pushes two 64-bit registers, moving the stack pointer down by `size` first.
    pub fn push_pair(&mut self, a: u32, b: u32, size: u32) {
        self.put(
            0xA980_0000 | (((size / 8).wrapping_neg() & 0x7F) << 15) | (b << 10) | (31 << 5) | a,
        );
    }

    /// Pops two 64-bit registers, moving the stack pointer up by `size` after.
    pub fn pop_pair(&mut self, a: u32, b: u32, size: u32) {
        self.put(0xA8C0_0000 | ((size / 8) << 15) | (b << 10) | (31 << 5) | a);
    }

    /// Stores two 64-bit registers at `sp + offset`.
    pub fn store_pair(&mut self, a: u32, b: u32, offset: u32) {
        self.put(0xA900_0000 | ((offset / 8) << 15) | (b << 10) | (31 << 5) | a);
    }

    /// Loads two 64-bit registers from `sp + offset`.
    pub fn load_pair(&mut self, a: u32, b: u32, offset: u32) {
        self.put(0xA940_0000 | ((offset / 8) << 15) | (b << 10) | (31 << 5) | a);
    }

    /// Calls the address in `rn`.
    pub fn blr(&mut self, rn: u32) {
        self.put(0xD63F_0000 | (rn << 5));
    }

    /// Jumps to the address in `rn`.
    pub fn br(&mut self, rn: u32) {
        self.put(0xD61F_0000 | (rn << 5));
    }

    /// Returns to the caller.
    pub fn ret(&mut self) {
        self.put(0xD65F_03C0);
    }

    /// Sets the host's flags from bits 31-28 of `rt`.
    pub fn set_flags(&mut self, rt: u32) {
        self.put(0xD51B_4200 | rt);
    }

    /// Jumps by `words` instructions from this one.
    pub fn b(&mut self, words: i64) {
        self.put(jump(words));
    }

    /// A jump to be given its target later, taken if `cond` holds.
    pub fn b_cond(&mut self, cond: Cond) -> Patch {
        self.put(0x5400_0000 | cond);
        Patch(self.here() - 1)
    }

    /// A jump to be given its target later, taken if the 32-bit `rt` is not zero.
    pub fn cbnz(&mut self, rt: u32) -> Patch {
        self.put(0x3500_0000 | rt);
        Patch(self.here() - 1)
    }

    /// A jump to be given its target later, taken if bit 32 of `rt` is set.
    pub fn tbnz_bit32(&mut self, rt: u32) -> Patch {
        self.put(0xB700_0000 | rt);
        Patch(self.here() - 1)
    }

    /// Makes `patch` jump to the next instruction emitted.
    /// Branches if bit `bit` of `rt` is clear (`set` false) or set.
    pub fn test_bit(&mut self, rt: u32, bit: u32, set: bool) -> Patch {
        debug_assert!(bit < 32);
        self.put(0x3600_0000 | (u32::from(set) << 24) | (bit << 19) | rt);
        Patch(self.here() - 1)
    }

    /// Branches if `rt` is zero.
    pub fn cbz(&mut self, rt: u32) -> Patch {
        self.put(0x3400_0000 | rt);
        Patch(self.here() - 1)
    }

    /// The single-precision register `sd` takes the bits of `rn`.
    pub fn bits_to_float(&mut self, sd: u32, rn: u32) {
        self.put(0x1E27_0000 | (rn << 5) | sd);
    }

    /// `rd` takes the bits of the single-precision register `sn`.
    pub fn float_to_bits(&mut self, rd: u32, sn: u32) {
        self.put(0x1E26_0000 | (sn << 5) | rd);
    }

    /// A single-precision operation on two registers.
    pub fn float(&mut self, op: FloatOp, sd: u32, sn: u32, sm: u32) {
        let base = match op {
            FloatOp::Mul => 0x1E20_0800,
            FloatOp::Div => 0x1E20_1800,
            FloatOp::Add => 0x1E20_2800,
            FloatOp::Sub => 0x1E20_3800,
        };
        self.put(base | (sm << 16) | (sn << 5) | sd);
    }

    /// Compares two single-precision registers, or one with zero.
    pub fn float_compare(&mut self, sn: u32, sm: Option<u32>) {
        self.put(match sm {
            Some(sm) => 0x1E20_2000 | (sm << 16) | (sn << 5),
            None => 0x1E20_2008 | (sn << 5),
        });
    }

    /// The integer in `rn` as a single-precision number.
    pub fn int_to_float(&mut self, sd: u32, rn: u32, signed: bool) {
        self.put(if signed { 0x1E22_0000 } else { 0x1E23_0000 } | (rn << 5) | sd);
    }

    /// The single-precision number in `sn` as an integer, rounded towards zero.
    pub fn float_to_int(&mut self, rd: u32, sn: u32, signed: bool) {
        self.put(if signed { 0x1E38_0000 } else { 0x1E39_0000 } | (sn << 5) | rd);
    }

    /// The square root of a single-precision register.
    pub fn float_sqrt(&mut self, sd: u32, sn: u32) {
        self.put(0x1E21_C000 | (sn << 5) | sd);
    }

    pub fn land(&mut self, patch: Patch) {
        let words = (self.here() - patch.0) as u32;
        let word = &mut self.code[patch.0];
        if *word & 0x7E00_0000 == 0x3600_0000 {
            *word |= (words & 0x3FFF) << 5;
        } else {
            *word |= (words & 0x7_FFFF) << 5;
        }
    }
}

/// The word of a jump by `words` instructions from itself.
pub fn jump(words: i64) -> u32 {
    0x1400_0000 | (words as u32 & 0x03FF_FFFF)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(f: impl FnOnce(&mut Asm)) -> u32 {
        let mut a = Asm::default();
        f(&mut a);
        assert_eq!(a.code.len(), 1);
        a.code[0]
    }

    /// Words as an assembler prints them for the same instructions.
    #[test]
    fn encodings_match_the_reference() {
        assert_eq!(one(|a| a.mov_imm(0, 1)), 0x5280_0020);
        assert_eq!(one(|a| a.add(0, 1, 2, false)), 0x0B02_0020);
        assert_eq!(one(|a| a.sub(3, 4, 5, true)), 0x6B05_0083);
        assert_eq!(one(|a| a.ldr(0, 1, 4)), 0xB940_0420);
        assert_eq!(one(|a| a.str(9, 19, 60)), 0xB900_3E69);
        assert_eq!(one(|a| a.push_pair(29, 30, 16)), 0xA9BF_7BFD);
        assert_eq!(one(|a| a.pop_pair(29, 30, 16)), 0xA8C1_7BFD);
        assert_eq!(one(|a| a.cset(0, EQ)), 0x1A9F_17E0);
        assert_eq!(one(|a| a.set_flags(0)), 0xD51B_4200);
        assert_eq!(one(|a| a.blr(16)), 0xD63F_0200);
        assert_eq!(one(|a| a.mov_x(19, 0)), 0xAA00_03F3);
        assert_eq!(one(|a| a.lsl(0, 1, 4)), 0x531C_6C20);
        assert_eq!(one(|a| a.lsr(0, 1, 4)), 0x5304_7C20);
        assert_eq!(one(|a| a.asr(0, 1, 4)), 0x1304_7C20);
        assert_eq!(one(|a| a.ror(0, 1, 4)), 0x1381_1020);
        assert_eq!(one(|a| a.add_imm(0, 1, 8, false, false)), 0x1100_2020);
        assert_eq!(one(|a| a.cmp_zero(11)), 0x7100_017F);
        assert_eq!(one(|a| a.ret()), 0xD65F_03C0);
        assert_eq!(
            one(|a| {
                let _ = a.test_bit(9, 30, false);
            }),
            0x36F0_0009
        );
        assert_eq!(
            one(|a| {
                let _ = a.test_bit(10, 28, true);
            }),
            0x37E0_000A
        );
        assert_eq!(
            one(|a| {
                let _ = a.cbz(9);
            }),
            0x3400_0009
        );
        assert_eq!(one(|a| a.bits_to_float(0, 8)), 0x1E27_0100);
        assert_eq!(one(|a| a.float_to_bits(12, 2)), 0x1E26_004C);
        assert_eq!(one(|a| a.float(FloatOp::Add, 2, 0, 1)), 0x1E21_2802);
        assert_eq!(one(|a| a.float(FloatOp::Sub, 2, 0, 1)), 0x1E21_3802);
        assert_eq!(one(|a| a.float(FloatOp::Mul, 2, 0, 1)), 0x1E21_0802);
        assert_eq!(one(|a| a.float(FloatOp::Div, 2, 0, 1)), 0x1E21_1802);
        assert_eq!(one(|a| a.float_compare(0, Some(1))), 0x1E21_2000);
        assert_eq!(one(|a| a.float_compare(0, None)), 0x1E20_2008);
        assert_eq!(one(|a| a.int_to_float(0, 8, true)), 0x1E22_0100);
        assert_eq!(one(|a| a.int_to_float(0, 8, false)), 0x1E23_0100);
        assert_eq!(one(|a| a.float_to_int(12, 0, true)), 0x1E38_000C);
        assert_eq!(one(|a| a.float_to_int(12, 0, false)), 0x1E39_000C);
        assert_eq!(one(|a| a.float_sqrt(2, 0)), 0x1E21_C002);
        assert_eq!(one(|a| a.field(10, 1, 12, 8)), 0x530C_4C2A);
        assert_eq!(one(|a| a.add_x_shifted(10, 20, 10, 4)), 0x8B0A_128A);
        assert_eq!(one(|a| a.add_x_page(10, 10)), 0x9140_054A);
        assert_eq!(one(|a| a.eor_x(11, 11, 9)), 0xCA09_016B);
        assert_eq!(one(|a| a.load_pair_at(11, 12, 10, 64)), 0xA944_314B);
        assert_eq!(one(|a| a.transfer_indexed(true, 2, 0, 12, 13)), 0xB86D_6980);
        assert_eq!(
            one(|a| a.transfer_indexed(false, 0, 2, 12, 13)),
            0x382D_6982
        );
        assert_eq!(one(|a| a.get_flags(22)), 0xD53B_4216);
        assert_eq!(one(|a| a.sign_extend(0, 0, 8)), 0x1300_1C00);
        assert_eq!(one(|a| a.sign_extend(0, 0, 16)), 0x1300_3C00);
        assert_eq!(one(|a| a.sub_shifted(9, 9, 0, Sh::Lsr, 8)), 0x4B40_2129);
        assert_eq!(one(|a| a.mov_imm_x(2, 0x1234)), 0xD282_4682);
    }

    #[test]
    fn a_wide_constant_takes_two_instructions() {
        let mut a = Asm::default();
        a.mov_imm(9, 0x0010_0004);
        assert_eq!(a.code, [0x52A0_0209, 0x7280_0089]);
    }

    #[test]
    fn a_wide_address_is_built_in_parts() {
        let mut a = Asm::default();
        a.mov_imm_x(2, 0x0001_2345_0000_6789);
        assert_eq!(a.code, [0xD28C_F122, 0xF2C4_68A2, 0xF2E0_0022]);
    }

    #[test]
    fn a_forward_jump_lands_where_it_is_told() {
        let mut a = Asm::default();
        let p = a.b_cond(NE);
        a.ret();
        a.ret();
        a.land(p);
        assert_eq!(a.code[0], 0x5400_0061);
    }
}
