//! Turning a vertex shader program of the console's graphics processor into GLSL, so that the
//! host's graphics hardware runs it (ADR-019).
//!
//! The executor (`shader::Runner`) is the definition of what a program does. What is made here
//! does the same with the host's floats, which are not the console's in every corner (see the
//! ADR), so a draw shaded this way is close to the executor's and not equal to it.
//!
//! What a program's calls and loops do is known when it is translated and followed then.
//! Comparisons of numbers and tests of boolean constants become `if`; a jump forwards that
//! depends on one becomes a flag, and what it jumps over runs only if the flag is not set.
//! The boolean constants are a value of the program (`bools`), so the meshes that differ
//! only in them share one text. A program that cannot be written so (a jump backwards that
//! its constants never take) is written for the constants it has, following them here, as
//! `kitsune_jit::shader` does. A program that uses what is not translated (a geometry shader's
//! instructions, three rare operations, a jump backwards or into the middle of a branch) is
//! refused, and the draw is shaded on the processor as before.
//!
//! Instruction encodings and semantics follow 3dbrew's "GPU/Shader Instruction Set".

use crate::shader::{FLOAT_UNIFORMS, Shader};
use std::fmt::Write as _;

/// Most instructions of the program followed while translating, repeats included.
const MAX_FOLLOWED: usize = 3000;
/// Most calls inside calls.
const MAX_DEPTH: usize = 24;

/// A vertex program as GLSL, with what places its vertices on the target.
#[derive(Debug)]
pub struct VertexProgram {
    /// Identifies the program among those made by one [`super::Pica`].
    pub id: u64,
    /// The shader, without its `#version` line. Inputs: the registers of `inputs`, each a
    /// `vec4` at the location of its place in that list. Uniforms: `c[96]` (the float
    /// constants), `bools` (the boolean constants, a bit each), `place` and `depth` (see
    /// [`super::hw::HostVertices`]). Outputs: those of
    /// [`super::hw::VERTEX_SHADER`]; with `KITSUNE_SAME_SIDE` defined they are named `g_`
    /// instead of `v_`, for a geometry shader in between.
    pub source: String,
    /// The input registers the program reads, in ascending order.
    pub inputs: Vec<u8>,
    /// Whether the text is for any boolean constants, and not only for those the shader had
    /// when it was made.
    pub any_bools: bool,
}

struct Refused;

struct Translator<'a> {
    sh: &'a Shader,
    /// Whether the boolean constants are followed here, or else tested by the program.
    fixed_bools: bool,
    out: String,
    /// The loop counter, when it is known here.
    al: Option<i32>,
    /// Loops being repeated around the instruction translated.
    loops: usize,
    /// Branches on comparisons around the instruction translated.
    branches: usize,
    /// The program's end was reached where nothing could have gone another way.
    ended: bool,
    /// Flags made for jumps so far, and how many of them guard the instruction translated.
    flags: usize,
    guards: usize,
    followed: usize,
    depth: usize,
    /// Input registers read (bit per register).
    inputs: u16,
}

/// Component names in the order selectors count them.
const COMPONENT: [char; 4] = ['x', 'y', 'z', 'w'];

impl Translator<'_> {
    fn line(&mut self, text: &str) {
        self.out.push_str("    ");
        self.out.push_str(text);
        self.out.push('\n');
    }

    /// The expression for a source operand: register `reg` (moved by address register `idx`
    /// when it is a constant), its components chosen by `selector`, negated or not.
    fn read(&mut self, reg: u32, idx: u32, selector: u32, negate: bool) -> Result<String, Refused> {
        let mut e = match reg {
            0x00..=0x0F => {
                self.inputs |= 1 << reg;
                format!("i{reg}")
            }
            0x10..=0x1F => format!("r{}", reg - 0x10),
            _ => {
                let c = reg as i32 - 0x20;
                match idx {
                    0 => format!("c[{c}]"),
                    3 => {
                        let offset = self.al.ok_or(Refused)?;
                        let c = if (-128..=127).contains(&offset) {
                            (c + offset) & 0x7F
                        } else {
                            c
                        };
                        // Constants past the last read as ones.
                        if (c as usize) < FLOAT_UNIFORMS {
                            format!("c[{c}]")
                        } else {
                            "vec4(1.0)".to_string()
                        }
                    }
                    idx => format!("cx({c} + a.{})", if idx == 1 { 'x' } else { 'y' }),
                }
            }
        };
        if selector != 0x1B {
            e.push('.');
            for shift in [6, 4, 2, 0] {
                e.push(COMPONENT[((selector >> shift) & 3) as usize]);
            }
        }
        if negate {
            e = format!("(-{e})");
        }
        Ok(e)
    }

    /// Writes the expression `e` (four floats) to the components of register `dst` that
    /// `mask` names.
    fn write(&mut self, dst: u32, mask: u32, e: &str) {
        let name = if dst < 0x10 {
            format!("o{dst}")
        } else {
            format!("r{}", dst - 0x10)
        };
        match mask & 0xF {
            0 => {}
            0xF => self.line(&format!("{name} = {e};")),
            mask => {
                let parts: String = (0..4)
                    .filter(|c| mask & (8 >> c) != 0)
                    .map(|c| COMPONENT[c])
                    .collect();
                self.line(&format!("{name}.{parts} = ({e}).{parts};"));
            }
        }
    }

    /// The condition of a conditional instruction.
    fn condition(w: u32) -> String {
        let side = |flag: char, reference: bool| {
            if reference {
                format!("cmp.{flag}")
            } else {
                format!("!cmp.{flag}")
            }
        };
        let (x, y) = (side('x', (w >> 25) & 1 != 0), side('y', (w >> 24) & 1 != 0));
        match (w >> 22) & 3 {
            0 => format!("{x} || {y}"),
            1 => format!("{x} && {y}"),
            2 => x,
            _ => y,
        }
    }

    /// The test of boolean constant `n` in the program.
    fn constant(n: u32) -> String {
        format!("(bools & {}) != 0", 1u32 << n)
    }

    /// Translates the instructions from `start` up to `end` as what runs if `condition`
    /// holds, and those from `other` up to `last` as what runs if not.
    fn either(
        &mut self,
        condition: &str,
        (start, end): (usize, usize),
        (other, last): (usize, usize),
    ) -> Result<(), Refused> {
        self.line(&format!("if ({condition}) {{"));
        let before = self.al;
        self.branches += 1;
        self.range(start, end)?;
        let after = self.al;
        if other < last {
            self.line("} else {");
            self.al = before;
            self.range(other, last)?;
        } else {
            self.al = before;
        }
        self.branches -= 1;
        self.line("}");
        if self.al != after {
            self.al = None;
        }
        Ok(())
    }

    /// A jump to `target` if `condition` holds: what follows, up to where it lands, is
    /// guarded by a flag. Returns what to note in the range's list of jumps.
    fn jump(
        &mut self,
        condition: &str,
        pc: usize,
        target: usize,
        end: usize,
    ) -> Result<(usize, usize, Option<i32>), Refused> {
        if target <= pc {
            return Err(Refused);
        }
        let flag = self.flags;
        self.flags += 1;
        self.guards += 1;
        self.line(&format!("j{flag} = {condition};"));
        self.line(&format!("if (!j{flag}) {{"));
        // (One that lands past this range lands at its end.)
        Ok((target.min(end), flag, self.al))
    }

    /// Leaves the innermost loop, or the program if there is none.
    fn leave(&self) -> &'static str {
        if self.loops > 0 { "break;" } else { "return;" }
    }

    /// Translates what running the instructions from `start` up to `end` does.
    fn range(&mut self, start: usize, end: usize) -> Result<(), Refused> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(Refused);
        }
        // Jumps forwards on a comparison that are still over what is being translated: where
        // each lands (or past the range), its flag and the loop counter when it jumped. What
        // follows a jump is inside `if (!flag) {`, closed where it lands.
        let mut over: Vec<(usize, usize, Option<i32>)> = Vec::new();
        let mut pc = start;
        while pc < end && pc < self.sh.code.len() && !self.ended {
            if let Some(first) = over.iter().position(|&(to, ..)| to == pc) {
                // Close the outermost that lands here with all inside it, and open again
                // those that land further on.
                let inner = over.split_off(first);
                for _ in &inner {
                    self.line("}");
                }
                for (to, flag, al) in inner {
                    if to == pc {
                        self.guards -= 1;
                        if al != self.al {
                            self.al = None;
                        }
                    } else {
                        self.line(&format!("if (!j{flag}) {{"));
                        over.push((to, flag, al));
                    }
                }
            }
            self.followed += 1;
            if self.followed > MAX_FOLLOWED {
                return Err(Refused);
            }
            let w = self.sh.code[pc];
            let op = w >> 26;
            let (target, num) = (((w >> 10) & 0xFFF) as usize, (w & 0xFF) as usize);
            let bit = (w >> 22) & 0xF;
            let uniform = self.sh.bool_uniforms >> bit & 1 != 0;
            // An instruction that takes others with it (a branch, a loop) goes on after
            // them: no jump may land in between.
            let whole = |next: usize| {
                if over.iter().any(|&(to, ..)| to > pc && to < next) {
                    Err(Refused)
                } else {
                    Ok(())
                }
            };
            match op {
                0x20 => {
                    let leave = self.leave();
                    self.line(leave);
                }
                0x21 => {}
                0x22 => {
                    self.line("return;");
                    // What follows is other code (subroutines), unless a branch not taken
                    // goes on.
                    self.ended = self.branches == 0 && self.loops == 0 && self.guards == 0;
                }
                0x23 => {
                    let text = format!("if ({}) {}", Self::condition(w), self.leave());
                    self.line(&text);
                }
                0x24 => self.range(target, target + num)?,
                0x25 => {
                    self.either(&Self::condition(w), (target, target + num), (0, 0))?;
                }
                0x26 if !self.fixed_bools => {
                    self.either(&Self::constant(bit), (target, target + num), (0, 0))?;
                }
                0x26 => {
                    if uniform {
                        self.range(target, target + num)?;
                    }
                }
                0x27 if !self.fixed_bools => {
                    whole(target + num)?;
                    let condition = Self::constant(bit);
                    self.either(&condition, (pc + 1, target), (target, target + num))?;
                    pc = target + num;
                    continue;
                }
                0x27 => {
                    whole(target + num)?;
                    if uniform {
                        self.range(pc + 1, target)?;
                    } else {
                        self.range(target, target + num)?;
                    }
                    pc = target + num;
                    continue;
                }
                0x28 => {
                    whole(target + num)?;
                    let condition = Self::condition(w);
                    self.either(&condition, (pc + 1, target), (target, target + num))?;
                    pc = target + num;
                    continue;
                }
                0x29 => {
                    whole(target + 1)?;
                    let int = self.sh.int_uniforms[((w >> 22) & 3) as usize];
                    let (count, first, step) =
                        (i32::from(int[0]) + 1, i32::from(int[1]), i32::from(int[2]));
                    self.al = Some(first);
                    // A loop that runs once, so that `break` has something to leave.
                    self.line("for (int once = 0; once < 1; once++) {");
                    self.loops += 1;
                    let before = self.out.len();
                    for _ in 0..count {
                        self.range(pc + 1, target + 1)?;
                        // (A loop inside uses the same counter and leaves it changed.)
                        self.al = Some(self.al.ok_or(Refused)?.wrapping_add(step));
                    }
                    self.loops -= 1;
                    if self.out[before..].contains("break;") {
                        // A turn that breaks leaves the counter where it was.
                        self.al = None;
                    }
                    self.line("}");
                    pc = target + 1;
                    continue;
                }
                // Geometry shaders stay with the processor.
                0x2A | 0x2B => return Err(Refused),
                0x2C => {
                    let jump = self.jump(&Self::condition(w), pc, target, end)?;
                    over.push(jump);
                }
                // Bit 0 of NUM inverts the test.
                0x2D if !self.fixed_bools => {
                    let condition = if num & 1 != 0 {
                        format!("!({})", Self::constant(bit))
                    } else {
                        Self::constant(bit)
                    };
                    let jump = self.jump(&condition, pc, target, end)?;
                    over.push(jump);
                }
                0x2D => {
                    // Bit 0 of NUM inverts the test. A jump forwards skips what is in between,
                    // or the rest of this range.
                    if uniform != (num & 1 != 0) {
                        if target <= pc {
                            return Err(Refused);
                        }
                        if target >= end {
                            break;
                        }
                        whole(target)?;
                        pc = target;
                        continue;
                    }
                }
                0x2E | 0x2F => self.compare(w)?,
                0x30..=0x3F => self.multiply_add(op, w)?,
                _ => self.arithmetic(op, w)?,
            }
            pc += 1;
        }
        for (_, _, al) in over {
            self.line("}");
            self.guards -= 1;
            if al != self.al {
                self.al = None;
            }
        }
        self.depth -= 1;
        Ok(())
    }

    fn compare(&mut self, w: u32) -> Result<(), Refused> {
        let d = self.sh.desc[(w & 0x7F) as usize];
        let a = self.read(
            (w >> 12) & 0x7F,
            (w >> 19) & 3,
            (d >> 5) & 0xFF,
            (d >> 4) & 1 != 0,
        )?;
        let b = self.read((w >> 7) & 0x1F, 0, (d >> 14) & 0xFF, (d >> 13) & 1 != 0)?;
        self.line(&format!("ta = {a}; tb = {b};"));
        for (flag, how) in [('x', (w >> 24) & 7), ('y', (w >> 21) & 7)] {
            let text = match how {
                0..=5 => {
                    let op = ["==", "!=", "<", "<=", ">", ">="][how as usize];
                    format!("cmp.{flag} = ta.{flag} {op} tb.{flag};")
                }
                _ => format!("cmp.{flag} = true;"),
            };
            self.line(&text);
        }
        Ok(())
    }

    fn multiply_add(&mut self, op: u32, w: u32) -> Result<(), Refused> {
        // Opcodes 0x30-0x37 take the constant as the third operand.
        let inverted = op < 0x38;
        let d = self.sh.desc[(w & 0x1F) as usize];
        let (s1, s2, s3) = if inverted {
            ((w >> 17) & 0x1F, (w >> 12) & 0x1F, (w >> 5) & 0x7F)
        } else {
            ((w >> 17) & 0x1F, (w >> 10) & 0x7F, (w >> 5) & 0x1F)
        };
        let idx = (w >> 22) & 3;
        let (i2, i3) = if inverted { (0, idx) } else { (idx, 0) };
        let a = self.read(s1, 0, (d >> 5) & 0xFF, (d >> 4) & 1 != 0)?;
        let b = self.read(s2, i2, (d >> 14) & 0xFF, (d >> 13) & 1 != 0)?;
        let c = self.read(s3, i3, (d >> 23) & 0xFF, (d >> 22) & 1 != 0)?;
        self.write((w >> 24) & 0x1F, d & 0xF, &format!("pm({a}, {b}) + {c}"));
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
        let d = self.sh.desc[(w & 0x7F) as usize];
        let (r1, r2, i1, i2) = if inverted {
            ((w >> 14) & 0x1F, (w >> 7) & 0x7F, 0, (w >> 19) & 3)
        } else {
            ((w >> 12) & 0x7F, (w >> 7) & 0x1F, (w >> 19) & 3, 0)
        };
        let (dst, mask) = ((w >> 21) & 0x1F, d & 0xF);
        let a = self.read(r1, i1, (d >> 5) & 0xFF, (d >> 4) & 1 != 0)?;
        let two = !matches!(op, 0x05 | 0x06 | 0x0B | 0x0E | 0x0F | 0x12 | 0x13);
        let b = if two {
            self.read(r2, i2, (d >> 14) & 0xFF, (d >> 13) & 1 != 0)?
        } else {
            String::new()
        };
        let e = match op {
            0x00 => format!("{a} + {b}"),
            0x01 => format!("vec4(dp3({a}, {b}))"),
            0x02 => format!("vec4(dp4({a}, {b}))"),
            // The first operand with one as its last component.
            0x03 | 0x18 => format!("vec4(dp4(vec4(({a}).xyz, 1.0), {b}))"),
            0x05 => format!("vec4(exp2(({a}).x))"),
            0x06 => format!("vec4(log2(({a}).x))"),
            0x08 => format!("pm({a}, {b})"),
            0x09 | 0x1A => format!("vec4(greaterThanEqual({a}, {b}))"),
            0x0A | 0x1B => format!("vec4(lessThan({a}, {b}))"),
            0x0B => format!("floor({a})"),
            0x0C => format!("pmax({a}, {b})"),
            0x0D => format!("pmin({a}, {b})"),
            0x0E => format!("vec4(rcp(({a}).x))"),
            0x0F => format!("vec4(rsq(({a}).x))"),
            0x12 => {
                // The address registers from the first two components, towards zero.
                self.line(&format!("ta = {a};"));
                if mask & 8 != 0 {
                    self.line("a.x = address(ta.x);");
                }
                if mask & 4 != 0 {
                    self.line("a.y = address(ta.y);");
                }
                return Ok(());
            }
            _ => a,
        };
        self.write(dst, mask, &e);
        Ok(())
    }
}

/// What every translated program starts with: the constants, the registers and the console's
/// arithmetic where the host's own differs in a way that shows (infinity times zero is zero;
/// the greater and the lesser of two take the second when either is not a number; one over
/// zero is infinity).
const PRELUDE: &str = "\
uniform vec4 c[96];
uniform int bools;
uniform vec4 place;
uniform vec3 depth;
precise vec4 r0, r1, r2, r3, r4, r5, r6, r7, r8, r9, r10, r11, r12, r13, r14, r15;
precise vec4 o0, o1, o2, o3, o4, o5, o6, o7, o8, o9, o10, o11, o12, o13, o14, o15;
precise vec4 ta, tb;
ivec2 a;
bvec2 cmp;
vec4 cx(int i) {
    i &= 127;
    return i < 96 ? c[i] : vec4(1.0);
}
int address(float f) {
    int i = int(f);
    return i >= -128 && i <= 127 ? i : 0;
}
float pm1(float x, float y) {
    precise float p = x * y;
    return isnan(p) && !isnan(x) && !isnan(y) ? 0.0 : p;
}
vec4 pm(vec4 x, vec4 y) {
    precise vec4 p = x * y;
    if (any(isnan(p))) {
        p = vec4(pm1(x.x, y.x), pm1(x.y, y.y), pm1(x.z, y.z), pm1(x.w, y.w));
    }
    return p;
}
float dp3(vec4 x, vec4 y) {
    vec4 p = pm(x, y);
    precise float sum = p.x + p.y;
    sum += p.z;
    return sum;
}
float dp4(vec4 x, vec4 y) {
    vec4 p = pm(x, y);
    precise float sum = p.x + p.y;
    sum += p.z;
    sum += p.w;
    return sum;
}
vec4 pmax(vec4 x, vec4 y) {
    return vec4(x.x > y.x ? x.x : y.x, x.y > y.y ? x.y : y.y, x.z > y.z ? x.z : y.z,
                x.w > y.w ? x.w : y.w);
}
vec4 pmin(vec4 x, vec4 y) {
    return vec4(x.x < y.x ? x.x : y.x, x.y < y.y ? x.y : y.y, x.z < y.z ? x.z : y.z,
                x.w < y.w ? x.w : y.w);
}
float rcp(float x) {
    return x == 0.0 ? uintBitsToFloat(0x7F800000u) : 1.0 / x;
}
float rsq(float x) {
    return x == 0.0 ? uintBitsToFloat(0x7F800000u) : inversesqrt(x);
}
#ifdef KITSUNE_SAME_SIDE
#define v_color g_color
#define v_tc0 g_tc0
#define v_tc12 g_tc12
#define v_quat g_quat
#define v_view g_view
#define v_depth g_depth
#endif
// Passes over the same vertices with different programs must land on the same depth: every
// sum and product as written, in the order written (`precise`, here and above).
invariant gl_Position;
precise gl_Position;
out vec4 v_color;
out vec3 v_tc0;
out vec4 v_tc12;
out vec4 v_quat;
out vec3 v_view;
#ifdef KITSUNE_FRAGMENT_DEPTH
out float v_depth;
precise v_depth;
#endif
";

/// Where the output map sends each component of the output registers, as assignments to the
/// position `pos` and to what the fragment program reads (the layout of
/// [`super::hw::VERTEX_FLOATS`]). A later component to the same place wins, as in
/// `OutputPlan`.
fn outputs(map: &[u32; 7]) -> String {
    let mut text = String::new();
    for (o, word) in map.iter().enumerate() {
        for (c, name) in COMPONENT.iter().enumerate() {
            let sem = (word >> (8 * c)) & 0x1F;
            let to = match sem {
                0..=3 => format!("pos.{}", COMPONENT[sem as usize]),
                8..=11 => format!("v_color.{}", COMPONENT[sem as usize - 8]),
                0xC => "v_tc0.x".to_string(),
                0xD => "v_tc0.y".to_string(),
                0x10 => "v_tc0.z".to_string(),
                0xE => "v_tc12.x".to_string(),
                0xF => "v_tc12.y".to_string(),
                0x16 => "v_tc12.z".to_string(),
                0x17 => "v_tc12.w".to_string(),
                4..=7 => format!("v_quat.{}", COMPONENT[sem as usize - 4]),
                0x12..=0x14 => format!("v_view.{}", COMPONENT[sem as usize - 0x12]),
                _ => continue,
            };
            let _ = writeln!(text, "    {to} = o{o}.{name};");
        }
    }
    text
}

/// The end of every translated program: the vertex's place on the target and its depth, which
/// is what `push_triangle` works out on the processor. `place` is the viewport as factors of
/// the position's x and w, then y and w; `depth` is the factors of z and w that give the depth
/// times w, and whether that is multiplied by w once more (a w-buffer).
///
/// The console keeps what lies between `z = -w` and `z = 0`. Where the pipeline clamps depth,
/// two clip distances cut the rest away and the position carries the depth; elsewhere the
/// position's own z is such that the pipeline's clipping is the console's, and the depth
/// travels in a varying as in [`super::hw::VERTEX_SHADER`].
const PLACEMENT: &str = "\
    precise float dw = depth.x * pos.z + depth.y * pos.w;
    if (depth.z != 0.0) dw *= pos.w;
    gl_Position.x = place.x * pos.x + place.y * pos.w;
    gl_Position.y = place.z * pos.y + place.w * pos.w;
    gl_Position.w = pos.w;
#ifdef KITSUNE_FRAGMENT_DEPTH
    v_depth = dw;
    gl_Position.z = 2.0 * pos.z + pos.w;
#else
    gl_Position.z = 2.0 * dw - pos.w;
    gl_ClipDistance[0] = -pos.z;
    gl_ClipDistance[1] = pos.z + pos.w;
#endif
";

impl VertexProgram {
    /// The program of `shader` with its integer constants as they are now and the output
    /// map `map` (GPUREG_SH_OUTMAP_O0 to O6), as GLSL: for any boolean constants if it can
    /// be written so, else for those it has now. `None` if it uses what is not translated.
    pub fn new(shader: &Shader, map: &[u32; 7], id: u64) -> Option<Self> {
        translate(shader, map, id, false).or_else(|| translate(shader, map, id, true))
    }
}

fn translate(shader: &Shader, map: &[u32; 7], id: u64, fixed_bools: bool) -> Option<VertexProgram> {
    let mut t = Translator {
        sh: shader,
        fixed_bools,
        out: String::new(),
        al: Some(0),
        loops: 0,
        branches: 0,
        ended: false,
        flags: 0,
        guards: 0,
        followed: 0,
        depth: 0,
        inputs: 0,
    };
    t.range(shader.entry, shader.code.len()).ok()?;
    let inputs: Vec<u8> = (0..16u8).filter(|r| t.inputs >> r & 1 != 0).collect();
    let mut source = String::new();
    for (location, reg) in inputs.iter().enumerate() {
        let _ = writeln!(source, "layout(location = {location}) in vec4 i{reg};");
    }
    source.push_str(PRELUDE);
    source.push_str("void program() {\n");
    for flag in 0..t.flags {
        let _ = writeln!(source, "    bool j{flag};");
    }
    source.push_str(&t.out);
    source.push_str("}\nvoid main() {\n");
    for r in 0..16 {
        let _ = writeln!(source, "    r{r} = vec4(0.0); o{r} = vec4(0.0);");
    }
    source.push_str("    a = ivec2(0); cmp = bvec2(false);\n    program();\n");
    source.push_str(
        "    precise vec4 pos = vec4(0.0);\n    v_color = vec4(1.0); v_tc0 = vec3(0.0); \
         v_tc12 = vec4(0.0); v_quat = vec4(0.0); v_view = vec3(0.0);\n",
    );
    source.push_str(&outputs(map));
    source.push_str(PLACEMENT);
    source.push_str("}\n");
    Some(VertexProgram {
        id,
        source,
        inputs,
        any_bools: !fixed_bools,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shader(code: &[u32]) -> Shader {
        let mut sh = Shader::default();
        sh.code[..code.len()].copy_from_slice(code);
        // Descriptor 0: every component, as they are.
        sh.desc[0] = 0xF | (0x1B << 5) | (0x1B << 14) | (0x1B << 23);
        sh
    }

    /// Position from o0, colour from o1.
    const MAP: [u32; 7] = [0x0302_0100, 0x0B0A_0908, 0x1F1F_1F1F, 0x1F1F_1F1F, 0, 0, 0];

    #[test]
    fn a_program_becomes_assignments_between_its_registers() {
        // o0 = c5 + v0; o1 = v1; end.
        // (Opcode 0, to register 0.)
        let add = 0x25 << 12;
        let mov = (0x13 << 26) | (0x01 << 21) | (0x01 << 12);
        let p = translate(&shader(&[add, mov, 0x22 << 26]), &MAP, 7, false).expect("translated");
        assert!(p.id == 7 && p.inputs == [0, 1]);
        assert!(
            p.source.contains("layout(location = 1) in vec4 i1;"),
            "{}",
            p.source
        );
        assert!(p.source.contains("o0 = c[5] + i0;"), "{}", p.source);
        assert!(p.source.contains("o1 = i1;"), "{}", p.source);
        assert!(p.source.contains("pos.w = o0.w;"), "{}", p.source);
        assert!(p.source.contains("v_color.x = o1.x;"), "{}", p.source);
    }

    #[test]
    fn a_loop_is_repeated_with_its_counter_known() {
        // loop i0 (two turns, from 3 by 2): o0 = c[1 + aL]; end.
        let mov = (0x13 << 26) | (3 << 19) | (0x21 << 12);
        let mut sh = shader(&[(0x29 << 26) | (1 << 10), mov, 0x22 << 26]);
        sh.int_uniforms[0] = [1, 3, 2, 0];
        let p = translate(&sh, &MAP, 0, false).expect("translated");
        assert!(p.source.contains("o0 = c[4];"), "{}", p.source);
        assert!(p.source.contains("o0 = c[6];"), "{}", p.source);
    }

    #[test]
    fn what_is_not_translated_is_refused() {
        // A jump backwards on a comparison, and a geometry shader's emit.
        assert!(
            translate(
                &shader(&[0x21 << 26, 0x2C << 26, 0x22 << 26]),
                &MAP,
                0,
                false
            )
            .is_none()
        );
        assert!(translate(&shader(&[0x2A << 26, 0x22 << 26]), &MAP, 0, false).is_none());
    }

    #[test]
    fn boolean_constants_are_tested_by_the_program() {
        let mov = |dst: u32, src: u32| (0x13 << 26) | (dst << 21) | (src << 12);
        // ifu b3: o0 = v0; else: o0 = v1; then jmpu b5 over o1 = v2; end.
        let branch = (0x27 << 26) | (3 << 22) | (2 << 10) | 1;
        let jump = (0x2D << 26) | (5 << 22) | (5 << 10);
        let code = [branch, mov(0, 0), mov(0, 1), jump, mov(1, 2), 0x22 << 26];
        let mut sh = shader(&code);
        let p = VertexProgram::new(&sh, &MAP, 0).expect("translated");
        assert!(p.any_bools && p.inputs == [0, 1, 2]);
        let body = &p.source[p.source.find("void program()").expect("program")..];
        let at = |text: &str| body.find(text).unwrap_or_else(|| panic!("{text}: {body}"));
        assert!(at("if ((bools & 8) != 0) {") < at("o0 = i0;"));
        assert!(at("o0 = i0;") < at("} else {") && at("} else {") < at("o0 = i1;"));
        assert!(at("j0 = (bools & 32) != 0;") < at("o1 = i2;"));
        // The same text whatever the constants are.
        sh.bool_uniforms = 0xFFFF;
        assert_eq!(
            VertexProgram::new(&sh, &MAP, 0).expect("again").source,
            p.source
        );
    }

    #[test]
    fn a_jump_backwards_never_taken_is_followed_with_the_constants_it_has() {
        let mov = |dst: u32, src: u32| (0x13 << 26) | (dst << 21) | (src << 12);
        // o0 = v0; jmpu b2 back to the start; end.
        let sh = shader(&[mov(0, 0), (0x2D << 26) | (2 << 22), 0x22 << 26]);
        let p = VertexProgram::new(&sh, &MAP, 0).expect("translated");
        assert!(
            !p.any_bools && !p.source.contains("bools &"),
            "{}",
            p.source
        );
    }

    #[test]
    fn a_jump_on_a_comparison_guards_what_it_jumps_over() {
        // jmpc to 2; o0 = v0; o1 = v1; end.
        let mov = |dst: u32, src: u32| (0x13 << 26) | (dst << 21) | (src << 12);
        let jump = (0x2C << 26) | (2 << 22) | (1 << 25) | (2 << 10);
        let p = translate(
            &shader(&[jump, mov(0, 0), mov(1, 1), 0x22 << 26]),
            &MAP,
            0,
            false,
        )
        .expect("translated");
        let body = &p.source[p.source.find("void program()").expect("program")..];
        let at = |text: &str| body.find(text).unwrap_or_else(|| panic!("{text}: {body}"));
        assert!(at("j0 = cmp.x;") < at("if (!j0) {"));
        assert!(at("if (!j0) {") < at("o0 = i0;"));
        // The guard is closed before what the jump lands on.
        assert!(body[at("o0 = i0;")..at("o1 = i1;")].contains('}'), "{body}");
    }
}
