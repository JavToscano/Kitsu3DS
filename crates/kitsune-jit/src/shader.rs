//! Turning a vertex shader program of the console's graphics processor into host code.
//!
//! A program is a few hundred instructions that each work on registers of four floats, run
//! once per vertex, hundreds of thousands of times a second. The executor in `kitsune-gpu`
//! (`shader::Runner`) is the definition of what a program does; the code made here does the
//! same to the same registers, on the host's vector registers and with nothing left to find
//! out at run time about what an instruction is.
//!
//! What a program's calls, branches on boolean constants and loops do is known when it is
//! translated, so they are followed then: a subroutine's code is repeated where it is called
//! and a loop's body once per turn. Only comparisons of numbers are left as branches. A
//! program that uses what is not translated here (a geometry shader's instructions, three
//! rare operations, a jump backwards) is refused, and the executor runs it.
//!
//! Instruction encodings and semantics follow 3dbrew's "GPU/Shader Instruction Set"; host
//! encodings follow Arm's "A64 Instruction Set Architecture" reference.

use crate::arena::Arena;
use crate::asm::{Asm, Patch};
use std::collections::HashMap;

/// Registers in the file translated code works on: what an operand can name, at the number
/// it names it by (inputs at 0x00, temporaries at 0x10, constants at 0x20), then the outputs.
pub const FILE: usize = 256;
/// Where the output registers are in the file.
pub const OUTPUTS: usize = 0xA0;

/// A program and the constants that decide which of its instructions run.
pub struct Program<'a> {
    /// Instruction words.
    pub code: &'a [u32],
    /// Operand descriptors.
    pub desc: &'a [u32],
    /// First instruction executed.
    pub entry: usize,
    /// Boolean constants b0-b15.
    pub bools: u16,
    /// Integer constants i0-i3.
    pub ints: [[u8; 4]; 4],
}

/// Most instructions of the program followed while translating, repeats included.
const MAX_FOLLOWED: usize = 6000;
/// Most calls inside calls.
const MAX_DEPTH: usize = 24;

// Host registers. x0 is the register file; the rest hold the program's address registers and
// comparison flags, and scratch values (x16 the address of a function called).
const A0: u32 = 1;
const A1: u32 = 2;
const CMP_X: u32 = 3;
const CMP_Y: u32 = 4;
const W: u32 = 9;
const INDEX: u32 = 10;
// Vector registers: three for operands and results, three scratch, four constants.
const MIN: u32 = 16;
const ONE: u32 = 17;
const SIGN: u32 = 18;
const INF: u32 = 19;

/// A jump whose target is not known yet.
enum Jump {
    Always(usize),
    If(Patch),
}

/// Why a program is not translated: nothing to report, the executor runs it.
struct Refused;

struct Translator<'a> {
    p: &'a Program<'a>,
    a: Asm,
    /// Sixteen-byte constants put after the code, and the loads that refer to them.
    pool: Vec<[u32; 4]>,
    pool_loads: Vec<(usize, usize)>,
    /// Jumps to the end of the program.
    exits: Vec<Jump>,
    /// For each loop being translated, the jumps out of it.
    loops: Vec<Vec<Jump>>,
    /// Products that came out as NaN go here to see whether they are zero by the console's
    /// rules: the jump and where to come back to.
    products: Vec<(Patch, usize)>,
    /// The loop counter register, when every way to here leaves the same number in it.
    al: Option<i32>,
    followed: usize,
    depth: usize,
}

/// A source operand as an instruction and its descriptor give it.
#[derive(Clone, Copy)]
struct Src {
    reg: u32,
    idx: u32,
    selector: u32,
    negate: bool,
}

impl Translator<'_> {
    fn v3(&mut self, base: u32, rd: u32, rn: u32, rm: u32) {
        self.a.word(base | (rm << 16) | (rn << 5) | rd);
    }

    fn v2(&mut self, base: u32, rd: u32, rn: u32) {
        self.a.word(base | (rn << 5) | rd);
    }

    fn jump(&mut self) -> Jump {
        self.a.word(0x1400_0000);
        Jump::Always(self.a.here() - 1)
    }

    fn land(&mut self, jump: Jump) {
        match jump {
            Jump::Always(at) => self.a.code[at] |= (self.a.here() - at) as u32 & 0x03FF_FFFF,
            Jump::If(patch) => self.a.land(patch),
        }
    }

    fn constant(&mut self, rd: u32, words: [u32; 4]) {
        let at = self
            .pool
            .iter()
            .position(|c| *c == words)
            .unwrap_or_else(|| {
                self.pool.push(words);
                self.pool.len() - 1
            });
        self.pool_loads.push((self.a.here(), at));
        self.a.word(0x9C00_0000 | rd);
    }

    /// Fills the vector registers that hold constants: the smallest normal number, one, the
    /// sign bit and infinity, in every component.
    fn constants(&mut self) {
        for (register, bits) in [
            (MIN, f32::MIN_POSITIVE.to_bits()),
            (ONE, 1.0f32.to_bits()),
            (SIGN, 1 << 31),
            (INF, f32::INFINITY.to_bits()),
        ] {
            self.a.mov_imm(W, bits);
            self.a.word(0x4E04_0C00 | (W << 5) | register);
        }
    }

    /// Calls `function` on the first component of vector register 0, which gets the result.
    /// What a called function may change and this code needs after is put on the stack or
    /// made again.
    fn call(&mut self, function: extern "C" fn(f32) -> f32) {
        self.a.push_pair(0, 1, 48);
        self.a.store_pair(2, 3, 16);
        self.a.store_pair(4, 30, 32);
        self.a.mov_imm_x(16, function as usize as u64);
        self.a.blr(16);
        self.a.load_pair(2, 3, 16);
        self.a.load_pair(4, 30, 32);
        self.a.pop_pair(0, 1, 48);
        self.constants();
    }

    /// The register `s` names into vector register `rd`, with its components chosen and its
    /// sign as the descriptor says.
    fn read(&mut self, s: Src, rd: u32) -> Result<(), Refused> {
        // Only constants are moved by an address register.
        let idx = if s.reg >= 0x20 { s.idx } else { 0 };
        let moved = |offset: i32| {
            let mut c = s.reg as i32 - 0x20;
            if (-128..=127).contains(&offset) {
                c = (c + offset) & 0x7F;
            }
            (0x20 + c) as u32
        };
        match idx {
            0 => self.a.word(0x3DC0_0000 | (s.reg << 10) | rd),
            3 => {
                let at = moved(self.al.ok_or(Refused)?);
                self.a.word(0x3DC0_0000 | (at << 10) | rd);
            }
            _ => {
                let address = if idx == 1 { A0 } else { A1 };
                // The register as named if the address register is outside -128..=127.
                self.a.mov_imm(INDEX, s.reg);
                self.a.add_imm(W, address, 128, false, false);
                self.a.add_imm(31, W, 256, true, true);
                let outside = self.a.b_cond(2);
                self.a.add_imm(INDEX, address, s.reg - 0x20, false, false);
                self.a.word(0x1200_1800 | (INDEX << 5) | INDEX);
                self.a.add_imm(INDEX, INDEX, 0x20, false, false);
                self.a.land(outside);
                self.a.word(0x3CE0_7800 | (INDEX << 16) | rd);
            }
        }
        if s.selector != 0x1B {
            // The four bytes of component c are 4c to 4c + 3.
            let from =
                [6, 4, 2, 0].map(|shift| 0x0302_0100 + 0x0404_0404 * ((s.selector >> shift) & 3));
            self.constant(5, from);
            self.v3(0x4E00_0000, rd, rd, 5);
        }
        if s.negate {
            self.v3(0x6E20_1C00, rd, rd, SIGN);
        }
        Ok(())
    }

    /// Writes vector register `rs` to the components of register `dst` that `mask` says,
    /// without negative zeros or subnormals. Uses vector registers 3 to 5.
    fn write(&mut self, dst: u32, mask: u32, rs: u32) {
        let place = if dst < 0x10 {
            OUTPUTS as u32 + dst
        } else {
            dst
        };
        if mask == 0 {
            return;
        }
        self.v2(0x4EA0_F800, 3, rs);
        self.v3(0x6EA0_E400, 3, MIN, 3);
        self.v3(0x4E60_1C00, rs, rs, 3);
        if mask == 0xF {
            self.a.word(0x3D80_0000 | (place << 10) | rs);
            return;
        }
        self.a.word(0x3DC0_0000 | (place << 10) | 4);
        self.constant(
            5,
            [8, 4, 2, 1].map(|bit| if mask & bit != 0 { u32::MAX } else { 0 }),
        );
        self.v3(0x6EA0_1C00, 4, rs, 5);
        self.a.word(0x3D80_0000 | (place << 10) | 4);
    }

    /// The products of vector registers 0 and 1 into 2, by the console's rules: infinity
    /// times zero is zero, and no negative zeros or subnormals.
    fn multiply(&mut self) {
        self.v3(0x6E20_DC00, 2, 0, 1);
        // All four are numbers if each equals itself.
        self.v3(0x4E20_E400, 3, 2, 2);
        self.v2(0x6EB1_A800, 3, 3);
        self.v2(0x1E26_0000, W, 3);
        let odd = self.a.cbz(W);
        self.products.push((odd, self.a.here()));
        self.v2(0x4EA0_F800, 3, 2);
        self.v3(0x6EA0_E400, 3, MIN, 3);
        self.v3(0x4E60_1C00, 2, 2, 3);
    }

    /// The sum of the first `n` products of vector registers 0 and 1, added in order, in
    /// every component of 2.
    fn dot(&mut self, n: u32) {
        self.multiply();
        self.v2(0x5E04_0400, 3, 2);
        for lane in 1..n {
            self.v2(0x5E04_0400 | (lane << 19), 4, 2);
            self.v3(0x1E20_2800, 3, 3, 4);
        }
        self.v2(0x4E04_0400, 2, 3);
    }

    /// Whether the condition of a conditional instruction holds, into `W` (0 or 1).
    fn condition(&mut self, w: u32) {
        let (op, ref_x, ref_y) = ((w >> 22) & 3, (w >> 25) & 1 != 0, (w >> 24) & 1 != 0);
        let side = |t: &mut Self, flag: u32, reference: bool, to: u32| {
            if reference {
                t.a.mov(to, flag);
            } else {
                t.a.word(0x5200_0000 | (flag << 5) | to);
            }
        };
        match op {
            0 | 1 => {
                side(self, CMP_X, ref_x, W);
                side(self, CMP_Y, ref_y, INDEX);
                if op == 0 {
                    self.a.orr(W, W, INDEX);
                } else {
                    self.a.and(W, W, INDEX);
                }
            }
            2 => side(self, CMP_X, ref_x, W),
            _ => side(self, CMP_Y, ref_y, W),
        }
    }

    fn if_zero(&mut self) -> Jump {
        Jump::If(self.a.cbz(W))
    }

    fn if_not_zero(&mut self) -> Jump {
        Jump::If(self.a.cbnz(W))
    }

    /// Leaves the innermost loop, or the program if there is none.
    fn leave_loop(&mut self, jump: Jump) {
        match self.loops.last_mut() {
            Some(out) => out.push(jump),
            None => self.exits.push(jump),
        }
    }

    /// Translates what running the instructions from `start` up to `end` does.
    fn range(&mut self, start: usize, end: usize) -> Result<(), Refused> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(Refused);
        }
        // Jumps forwards inside this range: where to, and the loop counter when they jump.
        let mut pending: HashMap<usize, Vec<(Jump, Option<i32>)>> = HashMap::new();
        let mut leaving: Vec<(Jump, Option<i32>)> = Vec::new();
        let mut pc = start;
        while pc < end && pc < self.p.code.len() {
            for (jump, al) in pending.remove(&pc).unwrap_or_default() {
                self.land(jump);
                if al != self.al {
                    self.al = None;
                }
            }
            self.followed += 1;
            if self.followed > MAX_FOLLOWED {
                return Err(Refused);
            }
            let w = self.p.code[pc];
            let op = w >> 26;
            let (target, num) = (((w >> 10) & 0xFFF) as usize, (w & 0xFF) as usize);
            let uniform = self.p.bools >> ((w >> 22) & 0xF) & 1 != 0;
            // A jump forwards stays in this range or leaves it by its end.
            let mut go = |t: &mut Self, jump: Jump| {
                if target <= pc {
                    return Err(Refused);
                }
                if target >= end {
                    leaving.push((jump, t.al));
                } else {
                    pending.entry(target).or_default().push((jump, t.al));
                }
                Ok(())
            };
            match op {
                0x20 => {
                    let jump = self.jump();
                    self.leave_loop(jump);
                }
                0x21 => {}
                0x22 => {
                    let jump = self.jump();
                    self.exits.push(jump);
                }
                0x23 => {
                    self.condition(w);
                    let jump = self.if_not_zero();
                    self.leave_loop(jump);
                }
                0x24 => self.range(target, target + num)?,
                0x25 => {
                    self.condition(w);
                    let skip = self.if_zero();
                    let before = self.al;
                    self.range(target, target + num)?;
                    self.land(skip);
                    if self.al != before {
                        self.al = None;
                    }
                }
                0x26 => {
                    if uniform {
                        self.range(target, target + num)?;
                    }
                }
                0x27 => {
                    if uniform {
                        self.range(pc + 1, target)?;
                    } else {
                        self.range(target, target + num)?;
                    }
                    pc = target + num;
                    continue;
                }
                0x28 => {
                    self.condition(w);
                    let otherwise = self.if_zero();
                    let before = self.al;
                    self.range(pc + 1, target)?;
                    let done = self.jump();
                    self.land(otherwise);
                    let after = std::mem::replace(&mut self.al, before);
                    self.range(target, target + num)?;
                    self.land(done);
                    if self.al != after {
                        self.al = None;
                    }
                    pc = target + num;
                    continue;
                }
                0x29 => {
                    let int = self.p.ints[((w >> 22) & 3) as usize];
                    let (count, first, step) =
                        (i32::from(int[0]) + 1, i32::from(int[1]), i32::from(int[2]));
                    self.al = Some(first);
                    self.loops.push(Vec::new());
                    for _ in 0..count {
                        self.range(pc + 1, target + 1)?;
                        // (A loop inside uses the same counter and leaves it changed.)
                        self.al = Some(self.al.ok_or(Refused)?.wrapping_add(step));
                    }
                    let out = self.loops.pop().unwrap_or_default();
                    if !out.is_empty() {
                        // A turn that breaks leaves the counter where it was.
                        self.al = None;
                    }
                    for jump in out {
                        self.land(jump);
                    }
                    pc = target + 1;
                    continue;
                }
                // Geometry shaders stay with the executor.
                0x2A | 0x2B => return Err(Refused),
                0x2C => {
                    self.condition(w);
                    let jump = self.if_not_zero();
                    go(self, jump)?;
                }
                0x2D => {
                    // Bit 0 of NUM inverts the test.
                    if uniform != (num & 1 != 0) {
                        let jump = self.jump();
                        go(self, jump)?;
                    }
                }
                0x2E | 0x2F => self.compare(w)?,
                0x30..=0x3F => self.multiply_add(op, w)?,
                _ => self.arithmetic(op, w)?,
            }
            pc += 1;
        }
        // A jump to somewhere this range never reached by going forwards.
        if !pending.is_empty() {
            return Err(Refused);
        }
        for (jump, al) in leaving {
            self.land(jump);
            if al != self.al {
                self.al = None;
            }
        }
        self.depth -= 1;
        Ok(())
    }

    fn compare(&mut self, w: u32) -> Result<(), Refused> {
        let d = self.p.desc[(w & 0x7F) as usize];
        self.read(
            Src {
                reg: (w >> 12) & 0x7F,
                idx: (w >> 19) & 3,
                selector: (d >> 5) & 0xFF,
                negate: (d >> 4) & 1 != 0,
            },
            0,
        )?;
        self.read(
            Src {
                reg: (w >> 7) & 0x1F,
                idx: 0,
                selector: (d >> 14) & 0xFF,
                negate: (d >> 13) & 1 != 0,
            },
            1,
        )?;
        // Host conditions after a comparison of floats, false when one is a NaN (but "not
        // equal", which is then true): equal, not equal, less, less or equal, greater,
        // greater or equal.
        let set = |t: &mut Self, how: u32, to: u32| match how {
            0..=5 => {
                let cond = [0, 1, 4, 9, 12, 10][how as usize];
                t.a.word(0x1A9F_07E0 | ((cond ^ 1) << 12) | to);
            }
            _ => t.a.mov_imm(to, 1),
        };
        self.v3(0x1E20_2000, 0, 0, 1);
        set(self, (w >> 24) & 7, CMP_X);
        self.v2(0x5E0C_0400, 3, 0);
        self.v2(0x5E0C_0400, 4, 1);
        self.v3(0x1E20_2000, 0, 3, 4);
        set(self, (w >> 21) & 7, CMP_Y);
        Ok(())
    }

    fn multiply_add(&mut self, op: u32, w: u32) -> Result<(), Refused> {
        // Opcodes 0x30-0x37 take the constant as the third operand.
        let inverted = op < 0x38;
        let d = self.p.desc[(w & 0x1F) as usize];
        let (s1, s2, s3) = if inverted {
            ((w >> 17) & 0x1F, (w >> 12) & 0x1F, (w >> 5) & 0x7F)
        } else {
            ((w >> 17) & 0x1F, (w >> 10) & 0x7F, (w >> 5) & 0x1F)
        };
        let idx = (w >> 22) & 3;
        let (i2, i3) = if inverted { (0, idx) } else { (idx, 0) };
        let src = |reg, idx, at: u32| Src {
            reg,
            idx,
            selector: (d >> (at + 1)) & 0xFF,
            negate: (d >> at) & 1 != 0,
        };
        self.read(src(s1, 0, 4), 0)?;
        self.read(src(s2, i2, 13), 1)?;
        self.read(src(s3, i3, 22), 6)?;
        self.multiply();
        self.v3(0x4E20_D400, 2, 2, 6);
        self.write((w >> 24) & 0x1F, d & 0xF, 2);
        Ok(())
    }

    fn arithmetic(&mut self, op: u32, w: u32) -> Result<(), Refused> {
        // What the executor does not know does nothing; a few rare operations are left to it.
        match op {
            0x00..=0x03 | 0x05 | 0x06 | 0x08..=0x0F | 0x12 | 0x13 | 0x18 | 0x1A | 0x1B => {}
            0x04 | 0x07 | 0x19 => return Err(Refused),
            _ => return Ok(()),
        }
        // Opcodes 0x18-0x1B take the constant as their second operand.
        let inverted = matches!(op, 0x18..=0x1B);
        let d = self.p.desc[(w & 0x7F) as usize];
        let (r1, r2, i1, i2) = if inverted {
            ((w >> 14) & 0x1F, (w >> 7) & 0x7F, 0, (w >> 19) & 3)
        } else {
            ((w >> 12) & 0x7F, (w >> 7) & 0x1F, (w >> 19) & 3, 0)
        };
        let a = Src {
            reg: r1,
            idx: i1,
            selector: (d >> 5) & 0xFF,
            negate: (d >> 4) & 1 != 0,
        };
        let b = Src {
            reg: r2,
            idx: i2,
            selector: (d >> 14) & 0xFF,
            negate: (d >> 13) & 1 != 0,
        };
        let (dst, mask) = ((w >> 21) & 0x1F, d & 0xF);
        self.read(a, 0)?;
        let two = !matches!(op, 0x05 | 0x06 | 0x0B | 0x0E | 0x0F | 0x12 | 0x13);
        if two {
            self.read(b, 1)?;
        }
        let result = match op {
            0x00 => {
                self.v3(0x4E20_D400, 2, 0, 1);
                2
            }
            0x01 => {
                self.dot(3);
                2
            }
            0x02 => {
                self.dot(4);
                2
            }
            0x03 | 0x18 => {
                // The first operand with one as its last component.
                self.v2(0x6E1C_6400, 0, ONE);
                self.dot(4);
                2
            }
            0x05 | 0x06 => {
                // Two to the power of the first component, or its logarithm, in all four.
                self.call(if op == 0x05 { exp2 } else { log2 });
                self.v2(0x4E04_0400, 2, 0);
                2
            }
            0x08 => {
                self.multiply();
                2
            }
            0x09 | 0x1A => {
                self.v3(0x6E20_E400, 2, 0, 1);
                self.v3(0x4E20_1C00, 2, 2, ONE);
                2
            }
            0x0A | 0x1B => {
                self.v3(0x6EA0_E400, 2, 1, 0);
                self.v3(0x4E20_1C00, 2, 2, ONE);
                2
            }
            0x0B => {
                self.v2(0x4E21_9800, 2, 0);
                2
            }
            // The first where it is greater (less), the second elsewhere.
            0x0C => {
                self.v3(0x6EA0_E400, 2, 0, 1);
                self.v3(0x6E60_1C00, 2, 0, 1);
                2
            }
            0x0D => {
                self.v3(0x6EA0_E400, 2, 1, 0);
                self.v3(0x6E60_1C00, 2, 0, 1);
                2
            }
            0x0E | 0x0F => {
                // One over the number, or over its square root; infinity for either zero.
                if op == 0x0F {
                    self.v2(0x6EA1_F800, 2, 0);
                    self.v3(0x6E20_FC00, 2, ONE, 2);
                } else {
                    self.v3(0x6E20_FC00, 2, ONE, 0);
                }
                self.v2(0x4EA0_D800, 3, 0);
                self.v3(0x6EA0_1C00, 2, INF, 3);
                self.v2(0x4E04_0400, 2, 2);
                2
            }
            0x12 => {
                // The address registers from the first two components, towards zero.
                if mask & 8 != 0 {
                    self.v2(0x1E38_0000, A0, 0);
                }
                if mask & 4 != 0 {
                    self.v2(0x5E0C_0400, 3, 0);
                    self.v2(0x1E38_0000, A1, 3);
                }
                return Ok(());
            }
            _ => 0,
        };
        self.write(dst, mask, result);
        Ok(())
    }
}

extern "C" fn exp2(x: f32) -> f32 {
    x.exp2()
}

extern "C" fn log2(x: f32) -> f32 {
    x.log2()
}

/// A program as host code.
pub struct ShaderCode {
    arena: Arena,
}

// SAFETY: the mapping is written once, in `translate`, before the value exists for anyone
// else; from then on it is only executed, which any number of threads may do at once.
unsafe impl Send for ShaderCode {}
// SAFETY: as above.
unsafe impl Sync for ShaderCode {}

impl ShaderCode {
    /// Host code for `program`, or nothing if this host is not translated for, the program
    /// uses what is not translated, or the system gives no memory to put code in.
    pub fn translate(program: &Program<'_>) -> Option<ShaderCode> {
        if !cfg!(all(unix, target_arch = "aarch64"))
            || program.code.len() > 4096
            || program.desc.len() < 128
        {
            return None;
        }
        let mut t = Translator {
            p: program,
            a: Asm::default(),
            pool: Vec::new(),
            pool_loads: Vec::new(),
            exits: Vec::new(),
            loops: Vec::new(),
            products: Vec::new(),
            al: Some(0),
            followed: 0,
            depth: 0,
        };
        // The address registers and the comparison flags start cleared.
        for register in [A0, A1, CMP_X, CMP_Y] {
            t.a.mov_imm(register, 0);
        }
        t.constants();
        t.range(program.entry, program.code.len()).ok()?;
        for jump in std::mem::take(&mut t.exits) {
            t.land(jump);
        }
        t.a.ret();
        // Products with a NaN among them: zero where one operand is an infinity and the
        // other a zero.
        for (from, back) in std::mem::take(&mut t.products) {
            t.a.land(from);
            t.v2(0x4EA0_F800, 3, 0);
            t.v3(0x4E20_E400, 3, 3, INF);
            t.v2(0x4EA0_D800, 4, 1);
            t.v3(0x4E20_1C00, 3, 3, 4);
            t.v2(0x4EA0_F800, 4, 1);
            t.v3(0x4E20_E400, 4, 4, INF);
            t.v2(0x4EA0_D800, 5, 0);
            t.v3(0x4E20_1C00, 4, 4, 5);
            t.v3(0x4EA0_1C00, 3, 3, 4);
            t.v3(0x4E60_1C00, 2, 2, 3);
            let words = back as i64 - t.a.here() as i64;
            t.a.b(words);
        }
        // The constants, and the loads that reach them.
        let pool_at = t.a.here();
        for (load, constant) in std::mem::take(&mut t.pool_loads) {
            let words = (pool_at + 4 * constant - load) as u32;
            if words >= 1 << 18 {
                return None;
            }
            t.a.code[load] |= words << 5;
        }
        for constant in std::mem::take(&mut t.pool) {
            for word in constant {
                t.a.word(word);
            }
        }
        let mut arena = Arena::new(t.a.code.len())?;
        arena.push(&t.a.code)?;
        Some(ShaderCode { arena })
    }

    /// Runs the program once on `file`: the inputs, cleared temporaries, the constants and
    /// cleared outputs go in, the outputs come out (and the temporaries as the program
    /// left them).
    pub fn run(&self, file: &mut [[f32; 4]; FILE]) {
        // SAFETY: the mapping holds a complete function made by `translate`, which takes the
        // address of a register file in x0 by the C convention, uses only registers a callee
        // may change, calls nothing but `exp2` and `log2` above (with the stack pointer a
        // multiple of sixteen, and keeping its own return address) and returns. It reads and writes memory only through
        // that address, at register numbers below `FILE`: an operand's number is at most
        // 0x7F as an instruction holds it, 0x20 to 0x9F once an address register moves it,
        // and a destination's at most 0xAF. `file` is exclusively borrowed for the call.
        unsafe {
            let entry: extern "C" fn(*mut [f32; 4]) = std::mem::transmute(self.arena.address(0));
            entry(file.as_mut_ptr());
        }
    }
}
