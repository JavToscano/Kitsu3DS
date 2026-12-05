//! The PICA200 vertex shader virtual machine.
//!
//! Instruction encodings, operand descriptors, register files and control-flow semantics follow
//! 3dbrew's "GPU/Shader Instruction Set" page. Arithmetic uses `f32` rather than the hardware's
//! 7-bit-exponent / 16-bit-mantissa float, except that results are made to follow the page's
//! documented special cases where cheap (`inf * 0 = 0`, no negative zero).

#![allow(clippy::needless_range_loop)]

use crate::lanes::{F4, Keep, Pick, mul};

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

/// What an instruction does, worked out once from its word and its operand descriptor.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// Not looked at yet.
    Raw,
    Nop,
    Add,
    Dp3,
    Dp4,
    Dph,
    Dst,
    DstInverted,
    Ex2,
    Lg2,
    Lit,
    Mul,
    Sge,
    Slt,
    Flr,
    Max,
    Min,
    Rcp,
    Rsq,
    Mova,
    Mov,
    Mad,
    Cmp,
    End,
    Break,
    BreakC,
    Call,
    CallC,
    CallU,
    IfU,
    IfC,
    Loop,
    Emit,
    SetEmit,
    JmpC,
    JmpU,
}

/// A source operand: its place in the register file, the address register that moves it (0 for
/// none), and the components taken and whether negated.
#[derive(Clone, Copy)]
struct Src {
    reg: u8,
    idx: u8,
    pick: Pick,
}

impl Src {
    /// `reg` is 0x00-0x1F for inputs and temporaries and 0x20-0x7F for constants; only
    /// constants are moved by an address register.
    fn new(reg: u32, idx: u32, selector: u32, negate: bool) -> Src {
        Src {
            reg: (reg & 0x7F) as u8,
            idx: if reg >= 0x20 { (idx & 3) as u8 } else { 0 },
            pick: Pick::new(selector as u8, negate),
        }
    }
}

/// A decoded instruction.
#[derive(Clone, Copy)]
struct Op {
    kind: Kind,
    /// Place of the destination in the register file.
    dst: u8,
    mask: u8,
    /// The components of the destination that `mask` says are written.
    keep: Keep,
    /// Condition operator, comparison of x, or which boolean or integer constant.
    x: u8,
    /// Reference for x of a condition, comparison of y, or the inverted test of `JMPU`.
    y: u8,
    /// Reference for y of a condition.
    z: u8,
    target: u16,
    num: u16,
    a: Src,
    b: Src,
    c: Src,
}

impl Op {
    /// An instruction not looked at yet.
    fn raw() -> Op {
        let none = Src::new(0, 0, 0x1B, false);
        Op {
            kind: Kind::Raw,
            dst: 0,
            mask: 0,
            keep: Keep::new(0),
            x: 0,
            y: 0,
            z: 0,
            target: 0,
            num: 0,
            a: none,
            b: none,
            c: none,
        }
    }

    fn decode(sh: &Shader, pc: usize) -> Op {
        let w = sh.code[pc];
        let op = w >> 26;
        let mut out = Op {
            kind: Kind::Nop,
            target: ((w >> 10) & 0xFFF) as u16,
            num: (w & 0xFF) as u16,
            ..Op::raw()
        };
        // Destinations 0x00-0x0F are output registers, 0x10-0x1F temporaries.
        let place = |dst: u32| {
            if dst < 0x10 {
                (OUTPUTS as u32 + dst) as u8
            } else {
                dst as u8
            }
        };
        let condition = |out: &mut Op| {
            out.x = ((w >> 22) & 3) as u8;
            out.y = ((w >> 25) & 1) as u8;
            out.z = ((w >> 24) & 1) as u8;
        };
        let uniform = |out: &mut Op| out.x = ((w >> 22) & 0xF) as u8;
        match op {
            0x20 => out.kind = Kind::Break,
            0x21 => {}
            0x22 => out.kind = Kind::End,
            0x23 => {
                out.kind = Kind::BreakC;
                condition(&mut out);
            }
            0x24 => out.kind = Kind::Call,
            0x25 => {
                out.kind = Kind::CallC;
                condition(&mut out);
            }
            0x26 => {
                out.kind = Kind::CallU;
                uniform(&mut out);
            }
            0x27 => {
                out.kind = Kind::IfU;
                uniform(&mut out);
            }
            0x28 => {
                out.kind = Kind::IfC;
                condition(&mut out);
            }
            0x29 => {
                out.kind = Kind::Loop;
                out.x = ((w >> 22) & 3) as u8;
            }
            0x2A => out.kind = Kind::Emit,
            0x2B => {
                // SETEMIT(vertex id, winding flag, primitive-emit flag)
                out.kind = Kind::SetEmit;
                out.x = ((w >> 24) & 3) as u8;
                out.y = ((w >> 22) & 1) as u8;
                out.z = ((w >> 23) & 1) as u8;
            }
            0x2C => {
                out.kind = Kind::JmpC;
                condition(&mut out);
            }
            0x2D => {
                out.kind = Kind::JmpU;
                uniform(&mut out);
                // Bit 0 of NUM inverts the test.
                out.y = (w & 1) as u8;
            }
            0x2E | 0x2F => {
                let d = sh.desc[(w & 0x7F) as usize];
                out.kind = Kind::Cmp;
                out.x = ((w >> 24) & 7) as u8;
                out.y = ((w >> 21) & 7) as u8;
                out.a = Src::new(
                    (w >> 12) & 0x7F,
                    (w >> 19) & 3,
                    (d >> 5) & 0xFF,
                    (d >> 4) & 1 != 0,
                );
                out.b = Src::new((w >> 7) & 0x1F, 0, (d >> 14) & 0xFF, (d >> 13) & 1 != 0);
            }
            0x30..=0x3F => {
                // Opcodes 0x30-0x37 are MADI: the constant is the third operand.
                let inverted = op < 0x38;
                let d = sh.desc[(w & 0x1F) as usize];
                let (s1, s2, s3) = if inverted {
                    ((w >> 17) & 0x1F, (w >> 12) & 0x1F, (w >> 5) & 0x7F)
                } else {
                    ((w >> 17) & 0x1F, (w >> 10) & 0x7F, (w >> 5) & 0x1F)
                };
                let idx = (w >> 22) & 3;
                let (i2, i3) = if inverted { (0, idx) } else { (idx, 0) };
                out.kind = Kind::Mad;
                out.a = Src::new(s1, 0, (d >> 5) & 0xFF, (d >> 4) & 1 != 0);
                out.b = Src::new(s2, i2, (d >> 14) & 0xFF, (d >> 13) & 1 != 0);
                out.c = Src::new(s3, i3, (d >> 23) & 0xFF, (d >> 22) & 1 != 0);
                out.dst = place((w >> 24) & 0x1F);
                out.mask = (d & 0xF) as u8;
                out.keep = Keep::new(out.mask);
            }
            _ => {
                out.kind = match op {
                    0x00 => Kind::Add,
                    0x01 => Kind::Dp3,
                    0x02 => Kind::Dp4,
                    0x03 | 0x18 => Kind::Dph,
                    0x04 => Kind::Dst,
                    0x19 => Kind::DstInverted,
                    0x05 => Kind::Ex2,
                    0x06 => Kind::Lg2,
                    0x07 => Kind::Lit,
                    0x08 => Kind::Mul,
                    0x09 | 0x1A => Kind::Sge,
                    0x0A | 0x1B => Kind::Slt,
                    0x0B => Kind::Flr,
                    0x0C => Kind::Max,
                    0x0D => Kind::Min,
                    0x0E => Kind::Rcp,
                    0x0F => Kind::Rsq,
                    0x12 => Kind::Mova,
                    0x13 => Kind::Mov,
                    _ => return out,
                };
                // Opcodes 0x18-0x1B take the constant as their second operand.
                let inverted = matches!(op, 0x18..=0x1B);
                let d = sh.desc[(w & 0x7F) as usize];
                let (r1, r2, i1, i2) = if inverted {
                    ((w >> 14) & 0x1F, (w >> 7) & 0x7F, 0, (w >> 19) & 3)
                } else {
                    ((w >> 12) & 0x7F, (w >> 7) & 0x1F, (w >> 19) & 3, 0)
                };
                out.a = Src::new(r1, i1, (d >> 5) & 0xFF, (d >> 4) & 1 != 0);
                out.b = Src::new(r2, i2, (d >> 14) & 0xFF, (d >> 13) & 1 != 0);
                out.dst = place((w >> 21) & 0x1F);
                out.mask = (d & 0xF) as u8;
                out.keep = Keep::new(out.mask);
            }
        }
        out
    }
}

/// Where the output registers sit in the register file.
const OUTPUTS: usize = 0xA0;

const STEP_LIMIT: u32 = 200_000;

/// The part of a [`Runner`] that executes: the decoded program and the register file.
struct Core<'a> {
    sh: &'a Shader,
    /// Instructions decoded so far, by address.
    ops: [Op; MAX_CODE],
    /// Every register an operand can name, at the number operands name it by: inputs at 0x00,
    /// temporaries at 0x10, constants at 0x20 (those past c95 read as ones), then the outputs
    /// at [`OUTPUTS`]. The size is what a byte can index.
    file: [F4; 256],
    ended: bool,
    breaking: bool,
    loop_exit: bool,
    steps: u32,
}

impl Core<'_> {
    /// Reads a source operand: relative addressing, the component selector and negation.
    #[inline(always)]
    fn read(&self, r: &Registers, s: &Src) -> F4 {
        let at = if s.idx == 0 {
            s.reg as usize
        } else {
            let offset = match s.idx {
                1 => r.a[0],
                2 => r.a[1],
                _ => r.al,
            };
            let mut c = i32::from(s.reg) - 0x20;
            if (-128..=127).contains(&offset) {
                c = (c + offset) & 0x7F;
            }
            0x20 + c as usize
        };
        self.file[at & 0xFF].pick(&s.pick)
    }

    /// The first component of a source operand, or all four as plain numbers.
    #[inline(always)]
    fn numbers(&self, r: &Registers, s: &Src) -> [f32; 4] {
        self.read(r, s).to_array()
    }

    #[inline(always)]
    fn condition(r: &Registers, op: &Op) -> bool {
        let (x, y) = (r.cmp[0] == (op.y != 0), r.cmp[1] == (op.z != 0));
        match op.x {
            0 => x || y,
            1 => x && y,
            2 => x,
            _ => y,
        }
    }

    fn outputs(&self) -> [[f32; 4]; 16] {
        std::array::from_fn(|i| self.file[OUTPUTS + i].to_array())
    }

    fn run(&mut self, r: &mut Registers, mut pc: usize, end: usize) {
        while pc < end && pc < MAX_CODE && !self.ended && !self.breaking {
            self.steps += 1;
            if self.steps > STEP_LIMIT {
                self.ended = true;
                return;
            }
            if self.ops[pc].kind == Kind::Raw {
                self.ops[pc] = Op::decode(self.sh, pc);
            }
            // By reference: an instruction is several times the size of what one use reads.
            let op = &self.ops[pc];
            let (target, num) = (op.target as usize, op.num as usize);
            let out = match op.kind {
                Kind::Raw | Kind::Nop => {
                    pc += 1;
                    continue;
                }
                Kind::Mov => self.read(r, &op.a),
                Kind::Add => self.read(r, &op.a).add(self.read(r, &op.b)),
                Kind::Mul => self.read(r, &op.a).mul(self.read(r, &op.b)),
                Kind::Mad => self
                    .read(r, &op.a)
                    .mul(self.read(r, &op.b))
                    .add(self.read(r, &op.c)),
                Kind::Dp3 => self.read(r, &op.a).dot(self.read(r, &op.b), 3),
                Kind::Dp4 => self.read(r, &op.a).dot(self.read(r, &op.b), 4),
                Kind::Dph => {
                    let a = self.numbers(r, &op.a);
                    F4::from_array([a[0], a[1], a[2], 1.0]).dot(self.read(r, &op.b), 4)
                }
                Kind::Dst => {
                    let (a, b) = (self.numbers(r, &op.a), self.numbers(r, &op.b));
                    F4::from_array([1.0, mul(a[1], b[1]), a[2], b[3]])
                }
                Kind::DstInverted => {
                    let (a, b) = (self.numbers(r, &op.a), self.numbers(r, &op.b));
                    F4::from_array([1.0, mul(b[1], a[1]), b[2], a[3]])
                }
                Kind::Ex2 => F4::from_array([self.numbers(r, &op.a)[0].exp2(); 4]),
                Kind::Lg2 => F4::from_array([self.numbers(r, &op.a)[0].log2(); 4]),
                Kind::Lit => {
                    let a = self.numbers(r, &op.a);
                    r.cmp = [a[0] >= 0.0, a[3] >= 0.0];
                    F4::from_array([
                        a[0].max(0.0),
                        a[1].clamp(-127.9961, 127.9961),
                        0.0,
                        a[3].max(0.0),
                    ])
                }
                Kind::Sge => self.read(r, &op.a).at_least(self.read(r, &op.b)),
                Kind::Slt => self.read(r, &op.a).below(self.read(r, &op.b)),
                Kind::Flr => self.read(r, &op.a).floor(),
                Kind::Max => self.read(r, &op.a).larger(self.read(r, &op.b)),
                Kind::Min => self.read(r, &op.a).smaller(self.read(r, &op.b)),
                Kind::Rcp => {
                    let x = self.numbers(r, &op.a)[0];
                    F4::from_array([if x == 0.0 { f32::INFINITY } else { 1.0 / x }; 4])
                }
                Kind::Rsq => {
                    let x = self.numbers(r, &op.a)[0];
                    F4::from_array(
                        [if x <= 0.0 {
                            if x == 0.0 { f32::INFINITY } else { f32::NAN }
                        } else {
                            1.0 / x.sqrt()
                        }; 4],
                    )
                }
                Kind::Mova => {
                    let a = self.numbers(r, &op.a);
                    if op.mask & 8 != 0 {
                        r.a[0] = a[0] as i32;
                    }
                    if op.mask & 4 != 0 {
                        r.a[1] = a[1] as i32;
                    }
                    pc += 1;
                    continue;
                }
                Kind::Cmp => {
                    let (a, b) = (self.numbers(r, &op.a), self.numbers(r, &op.b));
                    let cmp = |how: u8, a: f32, b: f32| match how {
                        0 => a == b,
                        1 => a != b,
                        2 => a < b,
                        3 => a <= b,
                        4 => a > b,
                        5 => a >= b,
                        _ => true,
                    };
                    r.cmp = [cmp(op.x, a[0], b[0]), cmp(op.y, a[1], b[1])];
                    pc += 1;
                    continue;
                }
                Kind::SetEmit => {
                    r.setemit = (op.x as usize, op.y != 0, op.z != 0);
                    pc += 1;
                    continue;
                }
                // EMIT: copy the output registers to the chosen slot; with the primitive flag, a
                // triangle of slots 0, 1, 2 is complete (winding swaps the first two).
                Kind::Emit => {
                    let (id, winding, prim) = r.setemit;
                    r.emit_slots[id & 3] = self.outputs();
                    if prim {
                        let s = &r.emit_slots;
                        let tri = if winding {
                            [s[1], s[0], s[2]]
                        } else {
                            [s[0], s[1], s[2]]
                        };
                        r.emitted.push(tri);
                    }
                    pc += 1;
                    continue;
                }
                Kind::End => {
                    self.ended = true;
                    pc += 1;
                    continue;
                }
                Kind::Break => {
                    self.breaking = true;
                    pc += 1;
                    continue;
                }
                Kind::BreakC => {
                    if Self::condition(r, op) {
                        self.breaking = true;
                    }
                    pc += 1;
                    continue;
                }
                Kind::Call => {
                    self.run(r, target, target + num);
                    pc += 1;
                    continue;
                }
                Kind::CallC => {
                    if Self::condition(r, op) {
                        self.run(r, target, target + num);
                    }
                    pc += 1;
                    continue;
                }
                Kind::CallU => {
                    if self.sh.bool_uniforms >> op.x & 1 != 0 {
                        self.run(r, target, target + num);
                    }
                    pc += 1;
                    continue;
                }
                Kind::IfU | Kind::IfC => {
                    let c = if op.kind == Kind::IfU {
                        self.sh.bool_uniforms >> op.x & 1 != 0
                    } else {
                        Self::condition(r, op)
                    };
                    if c {
                        self.run(r, pc + 1, target);
                    } else {
                        self.run(r, target, target + num);
                    }
                    pc = target + num;
                    continue;
                }
                Kind::Loop => {
                    let int = self.sh.int_uniforms[op.x as usize];
                    let (count, start, step) = (int[0] as i32 + 1, int[1] as i32, int[2] as i32);
                    r.al = start;
                    for _ in 0..count {
                        self.run(r, pc + 1, target + 1);
                        if self.breaking {
                            self.breaking = false;
                            self.loop_exit = true;
                        }
                        if self.ended || self.loop_exit {
                            break;
                        }
                        r.al += step;
                    }
                    self.loop_exit = false;
                    pc = target + 1;
                    continue;
                }
                Kind::JmpC => {
                    pc = if Self::condition(r, op) {
                        target
                    } else {
                        pc + 1
                    };
                    continue;
                }
                Kind::JmpU => {
                    let b = self.sh.bool_uniforms >> op.x & 1 != 0;
                    pc = if b != (op.y != 0) { target } else { pc + 1 };
                    continue;
                }
            };
            let target = &mut self.file[op.dst as usize];
            *target = target.merge(out, &op.keep);
            pc += 1;
        }
    }
}

/// Runs one program many times: an instruction is decoded the first time it is reached and the
/// constants are laid out once, so a draw pays for that once and not per vertex. The program
/// and its constants cannot change while a runner lives.
pub struct Runner<'a> {
    core: Core<'a>,
    /// The address registers and comparison flags of [`Runner::shade`].
    scratch: Registers,
}

impl<'a> Runner<'a> {
    /// A runner for `shader` as it is now.
    pub fn new(shader: &'a Shader) -> Self {
        let mut file = [F4::from_array([0.0; 4]); 256];
        for (to, constant) in file[0x20..].iter_mut().zip(&shader.float_uniforms) {
            *to = F4::from_array(*constant);
        }
        for ones in &mut file[0x20 + FLOAT_UNIFORMS..OUTPUTS] {
            *ones = F4::from_array([1.0; 4]);
        }
        Self {
            core: Core {
                sh: shader,
                ops: [Op::raw(); MAX_CODE],
                file,
                ended: false,
                breaking: false,
                loop_exit: false,
                steps: 0,
            },
            scratch: Registers::default(),
        }
    }

    fn start(&mut self, input: &[[f32; 4]; 16], output: &[[f32; 4]; 16]) {
        let core = &mut self.core;
        for i in 0..16 {
            core.file[i] = F4::from_array(input[i]);
            core.file[16 + i] = F4::from_array([0.0; 4]);
            core.file[OUTPUTS + i] = F4::from_array(output[i]);
        }
        (core.ended, core.breaking, core.loop_exit, core.steps) = (false, false, false, 0);
    }

    /// Runs the program once on `regs` (inputs set by the caller), leaving results in
    /// `regs.output`.
    pub fn run(&mut self, regs: &mut Registers) {
        self.start(&regs.input, &regs.output);
        regs.temp = [[0.0; 4]; 16];
        self.core.run(regs, self.core.sh.entry, MAX_CODE);
        regs.temp = std::array::from_fn(|i| self.core.file[16 + i].to_array());
        regs.output = self.core.outputs();
    }

    /// The output registers the program leaves for a vertex with these inputs, starting from
    /// cleared outputs, address registers and comparison flags.
    pub fn shade(&mut self, input: &[[f32; 4]; 16]) -> [[f32; 4]; 16] {
        self.start(input, &[[0.0; 4]; 16]);
        self.scratch.a = [0; 2];
        self.scratch.al = 0;
        self.scratch.cmp = [false; 2];
        self.core
            .run(&mut self.scratch, self.core.sh.entry, MAX_CODE);
        self.core.outputs()
    }
}

/// A program as host code (`kitsune_jit::shader`), for the constants it had when translated.
pub type Native = kitsune_jit::shader::ShaderCode;

impl Shader {
    /// The program as host code, if this host is translated for and the program uses only
    /// what the translator takes. The code is for the program and its boolean and integer
    /// constants as they are now; float constants are read when it runs.
    pub fn native(&self) -> Option<Native> {
        Native::translate(&kitsune_jit::shader::Program {
            code: &self.code,
            desc: &self.desc,
            entry: self.entry,
            bools: self.bool_uniforms,
            ints: self.int_uniforms,
        })
    }
}

/// Runs a program's host code many times, as [`Runner`] runs the program itself.
pub struct NativeRunner<'a> {
    code: &'a Native,
    file: [[f32; 4]; 256],
}

impl<'a> NativeRunner<'a> {
    /// A runner of `code`, which is `shader` translated, with the float constants `shader`
    /// has now.
    pub fn new(code: &'a Native, shader: &Shader) -> Self {
        let mut file = [[0.0; 4]; 256];
        file[0x20..0x20 + FLOAT_UNIFORMS].copy_from_slice(&shader.float_uniforms);
        for ones in &mut file[0x20 + FLOAT_UNIFORMS..OUTPUTS] {
            *ones = [1.0; 4];
        }
        Self { code, file }
    }

    /// What [`Runner::shade`] gives.
    pub fn shade(&mut self, input: &[[f32; 4]; 16]) -> [[f32; 4]; 16] {
        self.file[..16].copy_from_slice(input);
        self.file[16..32].fill([0.0; 4]);
        self.file[OUTPUTS..OUTPUTS + 16].fill([0.0; 4]);
        self.code.run(&mut self.file);
        let mut out = [[0.0; 4]; 16];
        out.copy_from_slice(&self.file[OUTPUTS..OUTPUTS + 16]);
        out
    }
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
    /// `regs.output`. To run it many times, keep a [`Runner`].
    pub fn run(&self, regs: &mut Registers) {
        Runner::new(self).run(regs);
    }
}

/// The executor this module had before programs were decoded ahead: every instruction taken
/// apart each time it runs. Kept as what [`Runner`] must agree with, bit for bit.
#[cfg(test)]
mod reference {
    use super::{MAX_CODE, MAX_DESC, Registers, STEP_LIMIT, Shader};
    use crate::lanes::{clean, mul};

    struct Machine<'a> {
        sh: &'a Shader,
        r: &'a mut Registers,
        ended: bool,
        breaking: bool,
        loop_exit: bool,
        steps: u32,
    }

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
                        let c =
                            self.condition((w >> 22) & 3, (w >> 25) & 1 != 0, (w >> 24) & 1 != 0);
                        if c {
                            self.breaking = true;
                        }
                    }
                    0x24 => {
                        self.run(dst_off, dst_off + num);
                    }
                    0x25 => {
                        let c =
                            self.condition((w >> 22) & 3, (w >> 25) & 1 != 0, (w >> 24) & 1 != 0);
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
                        let (count, start, step) =
                            (int[0] as i32 + 1, int[1] as i32, int[2] as i32);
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

    pub fn run(sh: &Shader, regs: &mut Registers) {
        regs.temp = [[0.0; 4]; 16];
        let mut m = Machine {
            sh,
            r: regs,
            ended: false,
            breaking: false,
            loop_exit: false,
            steps: 0,
        };
        m.run(sh.entry, MAX_CODE);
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
        assert_eq!(crate::lanes::clean(-0.0).to_bits(), 0.0f32.to_bits());
    }

    /// A small generator of the same numbers every run.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u32 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (self.0 >> 32) as u32
        }

        fn below(&mut self, n: u32) -> u32 {
            self.next() % n
        }

        fn float(&mut self) -> f32 {
            match self.below(16) {
                0 => 0.0,
                1 => -0.0,
                2 => f32::INFINITY,
                3 => f32::NEG_INFINITY,
                4 => f32::NAN,
                5 => f32::MIN_POSITIVE / 4.0,
                6 => 1.0,
                7 => self.below(200) as f32 - 100.0,
                _ => (self.next() as f32 / u32::MAX as f32 - 0.5) * 64.0,
            }
        }

        fn vec(&mut self) -> [f32; 4] {
            [self.float(), self.float(), self.float(), self.float()]
        }
    }

    /// A program of random instructions, with random descriptors and constants that include
    /// the awkward numbers. Calls, branches and loops only reach forwards, which bounds how
    /// deep they nest. A `tame` one has none of the instructions the translator to host code
    /// refuses.
    fn random_program(rng: &mut Rng, tame: bool) -> Shader {
        let mut s = Shader::default();
        let len = 24 + rng.below(40) as usize;
        for pc in 0..len {
            let ahead = |rng: &mut Rng| (pc as u32 + 1 + rng.below(6)).min(len as u32);
            let op = match rng.below(12) {
                0 => 0x20 + rng.below(16),
                1 => 0x30 + rng.below(16),
                _ => rng.below(0x20),
            };
            // What the translator leaves to the executor, swapped for what it takes.
            let op = match op {
                _ if !tame => op,
                0x04 | 0x07 | 0x19 => 0x08,
                0x2A | 0x2B => 0x21,
                _ => op,
            };
            let mut w = (op << 26) | (rng.next() & 0x03FF_FFFF);
            if (0x23..=0x2D).contains(&op) && op != 0x2A && op != 0x2B {
                let target = ahead(rng);
                let num = rng.below(4);
                w = (w & !0x003F_FCFF) | (target << 10) | num;
            }
            s.code[pc] = w;
        }
        s.code[len] = END;
        for d in &mut s.desc {
            // Identity selectors half the time, as real programs mostly have.
            *d = if rng.below(2) == 0 {
                (rng.next() & 0x8040_201F) | IDENT & !0x1F
            } else {
                rng.next()
            };
        }
        for c in &mut s.float_uniforms {
            *c = rng.vec();
        }
        for i in &mut s.int_uniforms {
            *i = [
                rng.below(4) as u8,
                rng.below(8) as u8,
                rng.below(3) as u8,
                0,
            ];
        }
        s.bool_uniforms = rng.next() as u16;
        s
    }

    /// Programs of random instructions, with random descriptors and constants that include the
    /// awkward numbers, must leave the same numbers, bit for bit, as the executor that decodes nothing ahead.
    /// Calls, branches and loops only reach forwards, which bounds how deep they nest.
    #[test]
    fn decoding_ahead_changes_no_result() {
        let mut rng = Rng(0x3D5);
        for round in 0..400 {
            let s = random_program(&mut rng, false);
            let mut runner = Runner::new(&s);
            for vertex in 0..6 {
                let mut input = [[0.0; 4]; 16];
                for v in &mut input {
                    *v = rng.vec();
                }
                let mut old = Registers::default();
                old.start_vertex(&input);
                reference::run(&s, &mut old);
                let mut new = Registers::default();
                new.start_vertex(&input);
                runner.run(&mut new);
                // A NaN is a NaN: which sign and payload an operation gives one is the host's
                // business (it differs between processors) and nothing reads it.
                let bits = |regs: &[[f32; 4]; 16]| {
                    regs.map(|v| v.map(|c| if c.is_nan() { u32::MAX } else { c.to_bits() }))
                };
                assert_eq!(bits(&new.output), bits(&old.output), "{round}/{vertex}");
                assert_eq!(bits(&runner.shade(&input)), bits(&old.output));
                assert_eq!((new.a, new.al, new.cmp), (old.a, old.al, old.cmp));
                assert_eq!(new.emitted.len(), old.emitted.len());
            }
        }
    }

    /// Host code for a program must leave the outputs the executor leaves, bit for bit (a
    /// NaN is a NaN), for the programs the translator takes; and it must take most programs
    /// that have nothing it refuses by design.
    #[test]
    fn host_code_changes_no_result() {
        if !cfg!(all(unix, target_arch = "aarch64")) {
            return;
        }
        let mut rng = Rng(0x7A1);
        let (mut taken, mut tame_taken) = (0, 0);
        for round in 0..3000 {
            let tame = round % 4 != 0;
            let s = random_program(&mut rng, tame);
            let Some(code) = s.native() else { continue };
            taken += 1;
            tame_taken += u32::from(tame);
            let mut runner = Runner::new(&s);
            let mut native = NativeRunner::new(&code, &s);
            for vertex in 0..6 {
                let mut input = [[0.0; 4]; 16];
                for v in &mut input {
                    *v = rng.vec();
                }
                let bits = |regs: &[[f32; 4]; 16]| {
                    regs.map(|v| v.map(|c| if c.is_nan() { u32::MAX } else { c.to_bits() }))
                };
                assert_eq!(
                    bits(&native.shade(&input)),
                    bits(&runner.shade(&input)),
                    "{round}/{vertex}"
                );
            }
        }
        assert!(
            tame_taken > 1500,
            "{tame_taken} of 2250 tame programs, {taken} in all"
        );
    }
}
