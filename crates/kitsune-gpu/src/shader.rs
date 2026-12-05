//! The PICA200 vertex shader virtual machine.
//!
//! Instruction encodings, operand descriptors, register files and control-flow semantics follow
//! 3dbrew's "GPU/Shader Instruction Set" page. Arithmetic uses `f32` rather than the hardware's
//! 7-bit-exponent / 16-bit-mantissa float, except that results are made to follow the page's
//! documented special cases where cheap (`inf * 0 = 0`, no negative zero).

#![allow(clippy::needless_range_loop)]

/// Maximum instructions a program may hold.
pub const MAX_CODE: usize = 512;
/// Maximum operand descriptors.
pub const MAX_DESC: usize = 128;
/// Floating-point constant registers.
pub const FLOAT_UNIFORMS: usize = 96;

kitsune_memory::impl_state!(Shader {
    code,
    desc,
    float_uniforms,
    int_uniforms,
    bool_uniforms,
    entry
});

/// Shader program and uniform state.
#[derive(Clone)]
pub struct Shader {
    /// Instruction words.
    pub code: [u32; MAX_CODE],
    /// Operand descriptors.
    pub desc: [u32; MAX_DESC],
    /// Float constant registers c0-c95.
    pub float_uniforms: [[f32; 4]; FLOAT_UNIFORMS],
    /// Integer constant registers i0-i3 (x, y, z, w bytes).
    pub int_uniforms: [[u8; 4]; 4],
    /// Boolean constants b0-b15.
    pub bool_uniforms: u16,
    /// First instruction executed.
    pub entry: usize,
}

impl Default for Shader {
    fn default() -> Self {
        Self {
            code: [0; MAX_CODE],
            desc: [0; MAX_DESC],
            float_uniforms: [[0.0; 4]; FLOAT_UNIFORMS],
            int_uniforms: [[0; 4]; 4],
            bool_uniforms: 0,
            entry: 0,
        }
    }
}

/// Decodes a 24-bit PICA float (1 sign, 7 exponent, 16 mantissa bits) to `f32`.
pub fn f24_to_f32(bits: u32) -> f32 {
    let bits = bits & 0xFF_FFFF;
    let sign = (bits >> 23) & 1;
    let exp = (bits >> 16) & 0x7F;
    let mant = bits & 0xFFFF;
    if exp == 0 {
        return 0.0;
    }
    if exp == 0x7F {
        return if mant == 0 {
            if sign == 1 {
                f32::NEG_INFINITY
            } else {
                f32::INFINITY
            }
        } else {
            f32::NAN
        };
    }
    f32::from_bits((sign << 31) | ((exp + 64) << 23) | (mant << 7))
}

/// Decodes a 31-bit float of the viewport scale registers (1 sign, 7 exponent, 23 mantissa).
pub fn f31_to_f32(bits: u32) -> f32 {
    let sign = (bits >> 30) & 1;
    let exp = (bits >> 23) & 0x7F;
    let mant = bits & 0x7F_FFFF;
    if exp == 0 {
        return 0.0;
    }
    f32::from_bits((sign << 31) | ((exp + 64) << 23) | mant)
}

/// The state a running shader reads and writes.
#[derive(Clone, Default)]
pub struct Registers {
    /// Input attributes v0-v15.
    pub input: [[f32; 4]; 16],
    /// Output registers o0-o15.
    pub output: [[f32; 4]; 16],
    temp: [[f32; 4]; 16],
    a: [i32; 2],
    al: i32,
    cmp: [bool; 2],
    /// Geometry shaders: the four output-vertex slots filled by `EMIT`.
    emit_slots: [[[f32; 4]; 16]; 4],
    /// Geometry shaders: the `SETEMIT` state for the next `EMIT`: vertex id, winding, primitive.
    setemit: (usize, bool, bool),
    /// Geometry shaders: triangles emitted so far, as three full sets of output registers.
    pub emitted: Vec<[[[f32; 4]; 16]; 3]>,
}

#[inline(always)]
fn clean(v: f32) -> f32 {
    // No negative zero and flushed subnormals, per the documented hardware behaviour. One
    // comparison covers both zeros and the subnormals; NaN compares false and stays.
    if v.abs() < f32::MIN_POSITIVE { 0.0 } else { v }
}

#[inline(always)]
fn mul(a: f32, b: f32) -> f32 {
    let p = a * b;
    // Infinity times zero is zero on the console. It is the only product of two numbers that
    // is NaN, so the operands are looked at only then.
    if p.is_nan() && ((a.is_infinite() && b == 0.0) || (b.is_infinite() && a == 0.0)) {
        0.0
    } else {
        clean(p)
    }
}

struct Machine<'a> {
    sh: &'a Shader,
    r: &'a mut Registers,
    ended: bool,
    breaking: bool,
    loop_exit: bool,
    steps: u32,
}

const STEP_LIMIT: u32 = 200_000;

impl Machine<'_> {
    fn desc(&self, id: usize) -> u32 {
        self.sh.desc[id & (MAX_DESC - 1)]
    }

    /// Reads source register `reg` (0x00-0x1F inputs/temps, 0x20-0x7F constants), applying
    /// relative addressing `idx`, the component selector and negation.
    #[inline(always)]
    fn read(&self, reg: u32, idx: u32, selector: u32, negate: bool) -> [f32; 4] {
        let v = match reg {
            0..=0x0F => self.r.input[reg as usize],
            0x10..=0x1F => self.r.temp[(reg - 0x10) as usize],
            _ => {
                let mut c = (reg - 0x20) as i32;
                let offset = match idx {
                    1 => self.r.a[0],
                    2 => self.r.a[1],
                    3 => self.r.al,
                    _ => 0,
                };
                if (-128..=127).contains(&offset) {
                    c = (c + offset) & 0x7F;
                }
                if c > 95 {
                    [1.0; 4]
                } else {
                    self.sh.float_uniforms[c as usize]
                }
            }
        };
        // Most operands take x, y, z, w as they are.
        let mut out = if selector == 0x1B {
            v
        } else {
            let sel = |i: u32| ((selector >> (6 - 2 * i)) & 3) as usize;
            [v[sel(0)], v[sel(1)], v[sel(2)], v[sel(3)]]
        };
        if negate {
            out = out.map(|c| -c);
        }
        out
    }

    #[inline(always)]
    fn write(&mut self, dst: u32, mask: u32, value: [f32; 4]) {
        let target = if dst < 0x10 {
            &mut self.r.output[dst as usize]
        } else {
            &mut self.r.temp[(dst - 0x10) as usize & 15]
        };
        if mask == 0xF {
            *target = value.map(clean);
            return;
        }
        for (i, v) in value.iter().enumerate() {
            if mask & (8 >> i) != 0 {
                target[i] = clean(*v);
            }
        }
    }

    fn condition(&self, op: u32, refx: bool, refy: bool) -> bool {
        let (x, y) = (self.r.cmp[0] == refx, self.r.cmp[1] == refy);
        match op {
            0 => x || y,
            1 => x && y,
            2 => x,
            _ => y,
        }
    }

    fn run(&mut self, mut pc: usize, end: usize) {
        while pc < end && pc < MAX_CODE && !self.ended && !self.breaking {
            self.steps += 1;
            if self.steps > STEP_LIMIT {
                self.ended = true;
                return;
            }
            let w = self.sh.code[pc];
            let op = w >> 26;
            let dst_off = ((w >> 10) & 0xFFF) as usize;
            let num = (w & 0xFF) as usize;
            match op {
                0x21 => {}
                // SETEMIT(vertex id, winding flag, primitive-emit flag)
                0x2B => {
                    self.r.setemit = (
                        ((w >> 24) & 3) as usize,
                        (w >> 22) & 1 != 0,
                        (w >> 23) & 1 != 0,
                    );
                }
                // EMIT: copy the output registers to the chosen slot; with the primitive flag, a
                // triangle of slots 0, 1, 2 is complete (winding swaps the first two).
                0x2A => {
                    let (id, winding, prim) = self.r.setemit;
                    self.r.emit_slots[id & 3] = self.r.output;
                    if prim {
                        let s = &self.r.emit_slots;
                        let tri = if winding {
                            [s[1], s[0], s[2]]
                        } else {
                            [s[0], s[1], s[2]]
                        };
                        self.r.emitted.push(tri);
                    }
                }
                0x22 => self.ended = true,
                0x20 => self.breaking = true,
                0x23 => {
                    let c = self.condition((w >> 22) & 3, (w >> 25) & 1 != 0, (w >> 24) & 1 != 0);
                    if c {
                        self.breaking = true;
                    }
                }
                0x24 => {
                    self.run(dst_off, dst_off + num);
                }
                0x25 => {
                    let c = self.condition((w >> 22) & 3, (w >> 25) & 1 != 0, (w >> 24) & 1 != 0);
                    if c {
                        self.run(dst_off, dst_off + num);
                    }
                }
                0x26 => {
                    if self.sh.bool_uniforms >> ((w >> 22) & 0xF) & 1 != 0 {
                        self.run(dst_off, dst_off + num);
                    }
                }
                0x27 | 0x28 => {
                    let c = if op == 0x27 {
                        self.sh.bool_uniforms >> ((w >> 22) & 0xF) & 1 != 0
                    } else {
                        self.condition((w >> 22) & 3, (w >> 25) & 1 != 0, (w >> 24) & 1 != 0)
                    };
                    if c {
                        self.run(pc + 1, dst_off);
                    } else {
                        self.run(dst_off, dst_off + num);
                    }
                    pc = dst_off + num;
                    continue;
                }
                0x29 => {
                    let int = self.sh.int_uniforms[((w >> 22) & 3) as usize];
                    let (count, start, step) = (int[0] as i32 + 1, int[1] as i32, int[2] as i32);
                    self.r.al = start;
                    for _ in 0..count {
                        self.run(pc + 1, dst_off + 1);
                        self.breaking_reset_after_loop_iteration();
                        if self.ended || self.loop_exit {
                            break;
                        }
                        self.r.al += step;
                    }
                    self.loop_exit = false;
                    pc = dst_off + 1;
                    continue;
                }
                0x2C => {
                    if self.condition((w >> 22) & 3, (w >> 25) & 1 != 0, (w >> 24) & 1 != 0) {
                        pc = dst_off;
                        continue;
                    }
                }
                0x2D => {
                    let b = self.sh.bool_uniforms >> ((w >> 22) & 0xF) & 1 != 0;
                    // Bit 0 of NUM inverts the test.
                    if b != (num & 1 != 0) {
                        pc = dst_off;
                        continue;
                    }
                }
                0x2E | 0x2F => self.compare(w),
                0x30..=0x3F => self.mad(w),
                _ => self.arith(op, w),
            }
            pc += 1;
        }
    }
}

impl Machine<'_> {
    fn breaking_reset_after_loop_iteration(&mut self) {
        if self.breaking {
            self.breaking = false;
            self.loop_exit = true;
        }
    }

    fn compare(&mut self, w: u32) {
        let d = self.desc((w & 0x7F) as usize);
        let src1 = self.read(
            (w >> 12) & 0x7F,
            (w >> 19) & 3,
            (d >> 5) & 0xFF,
            (d >> 4) & 1 != 0,
        );
        let src2 = self.read((w >> 7) & 0x1F, 0, (d >> 14) & 0xFF, (d >> 13) & 1 != 0);
        let cmp = |op: u32, a: f32, b: f32| match op {
            0 => a == b,
            1 => a != b,
            2 => a < b,
            3 => a <= b,
            4 => a > b,
            5 => a >= b,
            _ => true,
        };
        self.r.cmp[0] = cmp((w >> 24) & 7, src1[0], src2[0]);
        self.r.cmp[1] = cmp((w >> 21) & 7, src1[1], src2[1]);
    }

    fn mad(&mut self, w: u32) {
        let inverted = w >> 29 < 7 && (w >> 26) & 0x38 == 0x30; // opcodes 0x30..=0x37 are MADI
        let d = self.desc((w & 0x1F) as usize);
        let (s1r, s2r, s3r) = if inverted {
            ((w >> 17) & 0x1F, (w >> 12) & 0x1F, (w >> 5) & 0x7F)
        } else {
            ((w >> 17) & 0x1F, (w >> 10) & 0x7F, (w >> 5) & 0x1F)
        };
        let idx = (w >> 22) & 3;
        let (i2, i3) = if inverted { (0, idx) } else { (idx, 0) };
        let a = self.read(s1r, 0, (d >> 5) & 0xFF, (d >> 4) & 1 != 0);
        let b = self.read(s2r, i2, (d >> 14) & 0xFF, (d >> 13) & 1 != 0);
        let c = self.read(s3r, i3, (d >> 23) & 0xFF, (d >> 22) & 1 != 0);
        let mut out = [0.0; 4];
        for i in 0..4 {
            out[i] = clean(mul(a[i], b[i]) + c[i]);
        }
        self.write((w >> 24) & 0x1F, d & 0xF, out);
    }

    fn arith(&mut self, op: u32, w: u32) {
        let inverted = matches!(op, 0x18..=0x1B);
        let d = self.desc((w & 0x7F) as usize);
        let (r1, r2, i1, i2) = if inverted {
            ((w >> 14) & 0x1F, (w >> 7) & 0x7F, 0, (w >> 19) & 3)
        } else {
            ((w >> 12) & 0x7F, (w >> 7) & 0x1F, (w >> 19) & 3, 0)
        };
        let a = self.read(r1, i1, (d >> 5) & 0xFF, (d >> 4) & 1 != 0);
        let b = self.read(r2, i2, (d >> 14) & 0xFF, (d >> 13) & 1 != 0);
        let dst = (w >> 21) & 0x1F;
        let mask = d & 0xF;
        #[inline(always)]
        fn all(f: impl Fn(usize) -> f32) -> [f32; 4] {
            [f(0), f(1), f(2), f(3)]
        }
        let out = match op {
            0x00 => all(|i| a[i] + b[i]),
            0x01 => [dot(&a, &b, 3); 4],
            0x02 => [dot(&a, &b, 4); 4],
            0x03 | 0x18 => {
                let h = [a[0], a[1], a[2], 1.0];
                [dot(&h, &b, 4); 4]
            }
            0x04 => [1.0, mul(a[1], b[1]), a[2], b[3]],
            0x19 => [1.0, mul(b[1], a[1]), b[2], a[3]],
            0x05 => [a[0].exp2(); 4],
            0x06 => [a[0].log2(); 4],
            0x07 => [
                a[0].max(0.0),
                a[1].clamp(-127.9961, 127.9961),
                0.0,
                a[3].max(0.0),
            ],
            0x08 => all(|i| mul(a[i], b[i])),
            0x09 | 0x1A => all(|i| f32::from(a[i] >= b[i])),
            0x0A | 0x1B => all(|i| f32::from(a[i] < b[i])),
            0x0B => all(|i| a[i].floor()),
            0x0C => all(|i| if a[i] > b[i] { a[i] } else { b[i] }),
            0x0D => all(|i| if a[i] < b[i] { a[i] } else { b[i] }),
            0x0E => {
                [if a[0] == 0.0 {
                    f32::INFINITY
                } else {
                    1.0 / a[0]
                }; 4]
            }
            0x0F => {
                [if a[0] <= 0.0 {
                    if a[0] == 0.0 { f32::INFINITY } else { f32::NAN }
                } else {
                    1.0 / a[0].sqrt()
                }; 4]
            }
            0x12 => {
                let (x, y) = (a[0] as i32, a[1] as i32);
                if mask & 8 != 0 {
                    self.r.a[0] = x;
                }
                if mask & 4 != 0 {
                    self.r.a[1] = y;
                }
                return;
            }
            0x13 => a,
            _ => return,
        };
        if op == 0x07 {
            self.r.cmp = [a[0] >= 0.0, a[3] >= 0.0];
        }
        self.write(dst, mask, out);
    }
}

#[inline(always)]
fn dot(a: &[f32; 4], b: &[f32; 4], n: usize) -> f32 {
    let mut s = 0.0;
    for i in 0..n {
        s += mul(a[i], b[i]);
    }
    clean(s)
}

impl Registers {
    /// Puts the registers back as a program finds them for a new vertex with these inputs:
    /// outputs, the address registers and the comparison flags cleared. What a geometry
    /// program has emitted is kept.
    pub fn start_vertex(&mut self, input: &[[f32; 4]; 16]) {
        self.input = *input;
        self.output = [[0.0; 4]; 16];
        self.a = [0; 2];
        self.al = 0;
        self.cmp = [false; 2];
    }
}

impl Shader {
    /// Runs the program once on `regs` (inputs set by the caller), leaving results in
    /// `regs.output`.
    pub fn run(&self, regs: &mut Registers) {
        regs.temp = [[0.0; 4]; 16];
        let mut m = Machine {
            sh: self,
            r: regs,
            ended: false,
            breaking: false,
            loop_exit: false,
            steps: 0,
        };
        m.run(self.entry, MAX_CODE);
    }
}

#[cfg(test)]
#[allow(clippy::identity_op)]
mod tests {
    use super::*;

    /// Format-1 instruction.
    fn f1(op: u32, dst: u32, src1: u32, src2: u32, desc: u32) -> u32 {
        (op << 26) | (dst << 21) | (src1 << 12) | (src2 << 7) | desc
    }
    /// Descriptor: full mask, identity swizzles, no negation.
    const IDENT: u32 = 0xF | (0x1B << 5) | (0x1B << 14) | (0x1B << 23);
    const END: u32 = 0x22 << 26;

    fn shader(code: &[u32]) -> Shader {
        let mut s = Shader::default();
        s.code[..code.len()].copy_from_slice(code);
        s.desc[0] = IDENT;
        s
    }

    #[test]
    fn mov_and_add_with_constants() {
        let mut s = shader(&[
            f1(0x13, 0, 0, 0, 0),       // mov o0, v0
            f1(0x00, 1, 0x20, 0x01, 0), // add o1, c0, v1... src2 is 5-bit: v1
            END,
        ]);
        s.float_uniforms[0] = [1.0, 2.0, 3.0, 4.0];
        let mut r = Registers::default();
        r.input[0] = [5.0, 6.0, 7.0, 8.0];
        r.input[1] = [10.0, 10.0, 10.0, 10.0];
        s.run(&mut r);
        assert_eq!(r.output[0], [5.0, 6.0, 7.0, 8.0]);
        assert_eq!(r.output[1], [11.0, 12.0, 13.0, 14.0]);
    }

    #[test]
    fn dp4_broadcasts_and_mask_selects_components() {
        let mut s = shader(&[f1(0x02, 0, 0, 1, 1), END]);
        s.desc[1] = 0b0101 | (0x1B << 5) | (0x1B << 14); // writes y and w only
        let mut r = Registers::default();
        r.input[0] = [1.0, 2.0, 3.0, 4.0];
        r.input[1] = [1.0, 1.0, 1.0, 1.0];
        s.run(&mut r);
        assert_eq!(r.output[0], [0.0, 10.0, 0.0, 10.0]);
    }

    #[test]
    fn swizzle_and_negation() {
        let mut s = shader(&[f1(0x13, 0, 0, 0, 1), END]);
        // mov o0, -v0.wzyx
        let sel = 0b11_10_01_00; // component 0 selects w, ..., component 3 selects x
        s.desc[1] = 0xF | (1 << 4) | (sel << 5);
        let mut r = Registers::default();
        r.input[0] = [1.0, 2.0, 3.0, 4.0];
        s.run(&mut r);
        assert_eq!(r.output[0], [-4.0, -3.0, -2.0, -1.0]);
    }

    #[test]
    fn loop_runs_int_x_plus_one_times() {
        // r0 = 0; loop 3 times: r0 += c0; o0 = r0
        let mut s = shader(&[
            f1(0x13, 0x10, 0x20, 0, 0), // mov r0, c0 (so r0 starts at 1 step)
            (0x29 << 26) | (0 << 22) | (2 << 10), // loop i0, last instruction at 2
            f1(0x00, 0x10, 0x20, 0x10, 0), // add r0, c0, r0  (src2 = r0 as 5-bit 0x10)
            f1(0x13, 0, 0x10, 0, 0),
            END,
        ]);
        s.int_uniforms[0] = [2, 0, 1, 0]; // 3 iterations
        s.float_uniforms[0] = [1.0, 1.0, 1.0, 1.0];
        let mut r = Registers::default();
        s.run(&mut r);
        assert_eq!(r.output[0], [4.0; 4], "1 + 3 additions of 1");
    }

    #[test]
    fn ifu_chooses_a_branch() {
        // if b0 { o0 = c0 } else { o0 = c1 }
        let code = [
            (0x27 << 26) | (0 << 22) | (2 << 10) | 1, // ifu b0: then [1,2), else [2,3)
            f1(0x13, 0, 0x20, 0, 0),
            f1(0x13, 0, 0x21, 0, 0),
            END,
        ];
        let mut s = shader(&code);
        s.float_uniforms[0] = [1.0; 4];
        s.float_uniforms[1] = [2.0; 4];
        let mut r = Registers::default();
        s.bool_uniforms = 1;
        s.run(&mut r);
        assert_eq!(r.output[0], [1.0; 4]);
        s.bool_uniforms = 0;
        s.run(&mut r);
        assert_eq!(r.output[0], [2.0; 4]);
    }

    #[test]
    fn call_runs_a_subroutine_then_returns() {
        let code = [
            (0x24 << 26) | (3 << 10) | 1, // call 3, 1 instruction
            f1(0x13, 1, 0x20, 0, 0),      // o1 = c0 (after return)
            END,
            f1(0x13, 0, 0x20, 0, 0), // subroutine: o0 = c0
        ];
        let mut s = shader(&code);
        s.float_uniforms[0] = [7.0; 4];
        let mut r = Registers::default();
        s.run(&mut r);
        assert_eq!((r.output[0], r.output[1]), ([7.0; 4], [7.0; 4]));
    }

    #[test]
    fn relative_addressing_offsets_constants() {
        // mova a0.x from v0.x, then o0 = c[a0.x + 1] via mov with IDX_1 = 1.
        let mova = (0x12 << 26) | (0 << 12) | 0; // unary, src1 = v0, desc 0
        let mov_rel = (0x13 << 26) | (0 << 21) | (0x20 << 12) | (1 << 19);
        let mut s = shader(&[mova, mov_rel, END]);
        s.float_uniforms[2] = [9.0; 4];
        let mut r = Registers::default();
        r.input[0] = [2.0, 0.0, 0.0, 0.0];
        s.run(&mut r);
        assert_eq!(
            r.output[0], [9.0; 4],
            "c0 + a0.x(2) + ... = c2? no: c0+2 = c2"
        );
    }

    #[test]
    fn float24_decoding() {
        // 1.0: exponent bias is 63 -> 0x3F in bits 16..=22.
        assert_eq!(f24_to_f32(0x3F << 16), 1.0);
        assert_eq!(f24_to_f32(0xBF << 16), -1.0);
        assert_eq!(f24_to_f32(0), 0.0);
        assert_eq!(f24_to_f32((0x40 << 16) | 0x8000), 3.0);
    }

    #[test]
    fn inf_times_zero_is_zero() {
        assert_eq!(mul(f32::INFINITY, 0.0), 0.0);
        assert_eq!(clean(-0.0).to_bits(), 0.0f32.to_bits());
    }
}
