//! Fragment lighting: the primary and secondary colours the combiner stages read when lighting
//! is enabled, computed per fragment from the interpolated normal quaternion and view vector.
//!
//! Register layout, look-up table ids and entry format, input selectors, scales and the table of
//! light environment configurations follow 3dbrew's "GPU/Internal Registers" (fragment lighting
//! registers). Not implemented: shadow attenuation, tangent maps, and the `cos φ` input (read
//! as 0).

use std::sync::Arc;

/// Number of look-up tables addressable through GPUREG_LIGHTING_LUT_INDEX.
pub const LUT_COUNT: usize = 24;
/// The tables as written by software: 256 entries of 24 bits each.
pub type RawLuts = [[u32; 256]; LUT_COUNT];
/// The tables decoded: `[value, difference to the next entry]`.
pub type Luts = [[[f32; 2]; 256]; LUT_COUNT];

const LUT_D0: usize = 0;
const LUT_D1: usize = 1;
const LUT_FR: usize = 3;
const LUT_RB: usize = 4;
const LUT_RG: usize = 5;
const LUT_RR: usize = 6;
const LUT_SP: usize = 8;
const LUT_DA: usize = 16;

/// Decodes the raw tables: a 12-bit unsigned value and a 12-bit signed difference per entry.
pub fn decode_luts(raw: &RawLuts) -> Box<Luts> {
    let mut out = Box::new([[[0.0f32; 2]; 256]; LUT_COUNT]);
    for (table, raw) in out.iter_mut().zip(raw) {
        for (entry, &word) in table.iter_mut().zip(raw) {
            let value = (word & 0xFFF) as f32 / 4095.0;
            let diff = (((word >> 12) & 0xFFF) as i32) << 20 >> 20;
            *entry = [value, diff as f32 / 2047.0];
        }
    }
    out
}

/// How one of the shared look-up tables is used.
#[derive(Clone, Copy, Debug)]
struct LutUse {
    table: usize,
    /// Input selector: 0 N·H, 1 V·H, 2 N·V, 3 L·N, 4 -L·P, 5 cos φ.
    input: u32,
    /// The input's absolute value indexes the table (over 0..1) instead of the signed value.
    abs: bool,
    scale: f32,
}

#[derive(Clone, Copy, Debug)]
struct Light {
    specular0: [f32; 3],
    specular1: [f32; 3],
    diffuse: [f32; 3],
    ambient: [f32; 3],
    /// Position (or direction to the light, for a directional one) in view space.
    position: [f32; 3],
    /// Spot direction as stored (negated).
    spot_dir: [f32; 3],
    directional: bool,
    two_sided: bool,
    geometric: [bool; 2],
    spot: Option<LutUse>,
    /// Distance attenuation: table, bias and scale.
    distance: Option<(usize, f32, f32)>,
}

/// The light environment of one draw.
#[derive(Clone, Debug)]
pub struct Lighting {
    ambient: [f32; 3],
    lights: Vec<Light>,
    d0: Option<LutUse>,
    d1: Option<LutUse>,
    fresnel: Option<LutUse>,
    reflection: [Option<LutUse>; 3],
    clamp_highlights: bool,
    /// Bit 0: fresnel goes to the primary alpha; bit 1: to the secondary alpha.
    fresnel_to: u32,
    /// The texture unit whose texel perturbs the normal, and whether the normal's z is
    /// recomputed from its x and y.
    bump: Option<(usize, bool)>,
    luts: Arc<Luts>,
}

/// A colour register: 8-bit channels at bits 20, 10 and 0 (red, green, blue).
fn color(reg: u32) -> [f32; 3] {
    [20, 10, 0].map(|shift| ((reg >> shift) & 0xFF) as f32 / 255.0)
}

/// A float with 1 sign, 5 exponent and 10 mantissa bits.
fn float16(bits: u32) -> f32 {
    let (sign, exp, mant) = ((bits >> 15) & 1, (bits >> 10) & 0x1F, bits & 0x3FF);
    let v = match exp {
        0 if mant == 0 => 0.0,
        0 => mant as f32 / 1024.0 * 2f32.powi(-14),
        31 => f32::INFINITY,
        _ => (1.0 + mant as f32 / 1024.0) * 2f32.powi(exp as i32 - 15),
    };
    if sign != 0 { -v } else { v }
}

/// A float with 1 sign, 7 exponent and 12 mantissa bits.
fn float20(bits: u32) -> f32 {
    let (sign, exp, mant) = ((bits >> 19) & 1, (bits >> 12) & 0x7F, bits & 0xFFF);
    let v = match exp {
        0 if mant == 0 => 0.0,
        0 => mant as f32 / 4096.0 * 2f32.powi(-62),
        127 => f32::INFINITY,
        _ => (1.0 + mant as f32 / 4096.0) * 2f32.powi(exp as i32 - 63),
    };
    if sign != 0 { -v } else { v }
}

/// A signed 13-bit fixed-point number with 11 fraction bits.
fn fixed13(bits: u32) -> f32 {
    (((bits & 0x1FFF) as i32) << 19 >> 19) as f32 / 2048.0
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn normalize(v: [f32; 3]) -> [f32; 3] {
    let len = dot(v, v).sqrt();
    if len > 0.0 { v.map(|c| c / len) } else { v }
}

impl Lighting {
    /// Reads the light environment from the registers (indexed by register id), or `None` when
    /// fragment lighting is disabled.
    pub fn from_regs(r: &[u32], luts: &Arc<Luts>) -> Option<Self> {
        if r[0x8F] & 1 == 0 {
            return None;
        }
        let (config0, config1) = (r[0x1C3], r[0x1C4]);
        let (abs, select, scale) = (r[0x1D0], r[0x1D1], r[0x1D2]);
        // Which tables the light environment configuration makes available.
        let (d0, d1, fr, rr, rg_rb, sp) = match (config0 >> 4) & 0xF {
            0 => (true, false, false, true, false, true),
            1 => (false, false, true, true, false, true),
            2 => (true, true, false, true, false, false),
            3 => (true, true, true, false, false, false),
            4 => (true, true, false, true, true, true),
            5 => (true, false, true, true, true, true),
            6 => (true, true, true, true, false, true),
            _ => (true, true, true, true, true, true),
        };
        // `nibble` is the table's position in the three input registers; `disable` its bit in
        // GPUREG_LIGHTING_CONFIG1.
        let lut = |available: bool, table: usize, nibble: u32, disable: u32| -> Option<LutUse> {
            (available && config1 & (1 << disable) == 0).then(|| LutUse {
                table,
                input: (select >> (4 * nibble)) & 7,
                abs: abs & (2 << (4 * nibble)) == 0,
                scale: match (scale >> (4 * nibble)) & 7 {
                    1 => 2.0,
                    2 => 4.0,
                    3 => 8.0,
                    6 => 0.25,
                    7 => 0.5,
                    _ => 1.0,
                },
            })
        };
        let count = (r[0x1C2] & 7) as usize + 1;
        let lights = (0..count)
            .map(|n| {
                let id = ((r[0x1D9] >> (4 * n)) & 7) as usize;
                let b = 0x140 + 0x10 * id;
                let cfg = r[b + 9];
                Light {
                    specular0: color(r[b]),
                    specular1: color(r[b + 1]),
                    diffuse: color(r[b + 2]),
                    ambient: color(r[b + 3]),
                    position: [
                        float16(r[b + 4] & 0xFFFF),
                        float16(r[b + 4] >> 16),
                        float16(r[b + 5] & 0xFFFF),
                    ],
                    spot_dir: [
                        fixed13(r[b + 6]),
                        fixed13(r[b + 6] >> 16),
                        fixed13(r[b + 7]),
                    ],
                    directional: cfg & 1 != 0,
                    two_sided: cfg & 2 != 0,
                    geometric: [cfg & 4 != 0, cfg & 8 != 0],
                    spot: lut(sp, LUT_SP + id, 2, 8 + id as u32),
                    distance: (config1 & (1 << (24 + id)) == 0).then(|| {
                        (
                            LUT_DA + id,
                            float20(r[b + 0xA] & 0xF_FFFF),
                            float20(r[b + 0xB] & 0xF_FFFF),
                        )
                    }),
                }
            })
            .collect();
        Some(Self {
            ambient: color(r[0x1C0]),
            lights,
            d0: lut(d0, LUT_D0, 0, 16),
            d1: lut(d1, LUT_D1, 1, 17),
            fresnel: lut(fr, LUT_FR, 3, 19),
            reflection: [
                lut(rr, LUT_RR, 6, 22),
                lut(rg_rb, LUT_RG, 5, 21),
                lut(rg_rb, LUT_RB, 4, 20),
            ],
            clamp_highlights: config0 & (1 << 27) != 0,
            fresnel_to: (config0 >> 2) & 3,
            bump: ((config0 >> 28) & 3 == 1)
                .then_some((((config0 >> 22) & 3) as usize, config0 & (1 << 30) == 0))
                .filter(|&(unit, _)| unit < 3),
            luts: luts.clone(),
        })
    }

    /// Reads table `table` at `x`: over 0..1 with all 256 entries when `abs`, otherwise over
    /// -1..1 with the entry index as a signed byte. Entries are interpolated linearly.
    fn read(&self, table: usize, x: f32, abs: bool) -> f32 {
        let (index, frac) = if abs {
            let pos = (x.abs() * 256.0).clamp(0.0, 255.999);
            (pos as usize, pos.fract())
        } else {
            let pos = (x * 128.0).clamp(-128.0, 127.999);
            let floor = pos.floor();
            ((floor as i32 & 0xFF) as usize, pos - floor)
        };
        let [value, diff] = self.luts[table][index];
        value + diff * frac
    }

    /// The texture unit used as a bump map, whose texel [`Lighting::shade`] then needs.
    pub fn bump_unit(&self) -> Option<usize> {
        self.bump.map(|(unit, _)| unit)
    }

    /// The fragment primary and secondary colours for a fragment whose interpolated normal
    /// quaternion is `quat` (x, y, z, w) and whose vector to the eye is `view`. `texel` is the
    /// colour of the bump map there, when one is in use.
    pub fn shade(
        &self,
        quat: [f32; 4],
        view: [f32; 3],
        texel: Option<[f32; 4]>,
    ) -> ([f32; 4], [f32; 4]) {
        let len = quat.iter().map(|c| c * c).sum::<f32>().sqrt();
        let [x, y, z, w] = if len > 0.0 {
            quat.map(|c| c / len)
        } else {
            [0.0, 0.0, 0.0, 1.0]
        };
        // The normal in the surface's own frame: its z axis, or what the bump map says there
        // (colour channels as coordinates over -1..1).
        let local = match (self.bump, texel) {
            (Some((_, recompute_z)), Some(t)) => {
                let [bx, by, bz] = [t[0], t[1], t[2]].map(|c| 2.0 * c - 1.0);
                if recompute_z {
                    [bx, by, (1.0 - bx * bx - by * by).max(0.0).sqrt()]
                } else {
                    [bx, by, bz]
                }
            }
            _ => [0.0, 0.0, 1.0],
        };
        // The surface normal is that vector rotated by the quaternion:
        // n + 2w(q × n) + 2q × (q × n).
        let q = [x, y, z];
        let cross = |a: [f32; 3], b: [f32; 3]| {
            [
                a[1] * b[2] - a[2] * b[1],
                a[2] * b[0] - a[0] * b[2],
                a[0] * b[1] - a[1] * b[0],
            ]
        };
        let qn = cross(q, local);
        let qqn = cross(q, qn);
        let normal = normalize([0, 1, 2].map(|k| local[k] + 2.0 * (w * qn[k] + qqn[k])));
        let v = normalize(view);
        let nv = dot(normal, v);
        let mut primary = [self.ambient[0], self.ambient[1], self.ambient[2], 1.0];
        let mut secondary = [0.0, 0.0, 0.0, 1.0];
        // The inputs of the last light, for the fresnel term.
        let mut last = [0.0f32; 5];
        for light in &self.lights {
            let to_light = if light.directional {
                light.position
            } else {
                [0, 1, 2].map(|k| light.position[k] + view[k])
            };
            let l = normalize(to_light);
            let half = [0, 1, 2].map(|k| l[k] + v[k]);
            let h = normalize(half);
            let ln = dot(l, normal);
            let inputs = [dot(normal, h), dot(v, h), nv, ln, dot(l, light.spot_dir)];
            last = inputs;
            let input = |u: &LutUse| inputs.get(u.input as usize).copied().unwrap_or(0.0);
            let shared = |u: &Option<LutUse>| {
                u.as_ref()
                    .map(|u| self.read(u.table, input(u), u.abs) * u.scale)
            };
            let spot = shared(&light.spot).unwrap_or(1.0);
            let distance = light.distance.map_or(1.0, |(table, bias, scale)| {
                let d = (bias + scale * dot(to_light, to_light).sqrt()).clamp(0.0, 1.0);
                self.read(table, d, true)
            });
            let attenuation = spot * distance;
            let diffuse = if light.two_sided {
                ln.abs()
            } else {
                ln.max(0.0)
            };
            // The geometric factor, when a term asks for it: L·N over the squared length of the
            // unnormalised half vector.
            let half_sq = dot(half, half);
            let geometric = if half_sq > 0.0 {
                (ln / half_sq).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let term = |k: usize| if light.geometric[k] { geometric } else { 1.0 };
            let d0 = shared(&self.d0).unwrap_or(1.0) * term(0);
            let d1 = shared(&self.d1).unwrap_or(1.0) * term(1);
            // Without a red reflection table the reflection is 1; green and blue follow red
            // unless they have tables of their own.
            let red = shared(&self.reflection[0]).unwrap_or(1.0);
            let reflection = [
                red,
                shared(&self.reflection[1]).unwrap_or(red),
                shared(&self.reflection[2]).unwrap_or(red),
            ];
            let highlight = if self.clamp_highlights && ln <= 0.0 {
                0.0
            } else {
                1.0
            };
            for c in 0..3 {
                primary[c] += (light.ambient[c] + light.diffuse[c] * diffuse) * attenuation;
                secondary[c] += (light.specular0[c] * d0 + light.specular1[c] * reflection[c] * d1)
                    * highlight
                    * attenuation;
            }
        }
        if let Some(u) = &self.fresnel {
            let x = last.get(u.input as usize).copied().unwrap_or(0.0);
            let f = (self.read(u.table, x, u.abs) * u.scale).clamp(0.0, 1.0);
            if self.fresnel_to & 1 != 0 {
                primary[3] = f;
            }
            if self.fresnel_to & 2 != 0 {
                secondary[3] = f;
            }
        }
        (
            primary.map(|c| c.clamp(0.0, 1.0)),
            secondary.map(|c| c.clamp(0.0, 1.0)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Registers for one directional light along +z with white diffuse, grey ambient and no
    /// look-up tables in use.
    fn regs() -> Vec<u32> {
        let mut r = vec![0u32; 0x300];
        r[0x8F] = 1;
        r[0x1C0] = (0x20 << 20) | (0x20 << 10) | 0x20; // scene ambient 0x20
        r[0x1C2] = 0; // one light
        r[0x1C3] = 0; // configuration 0
        r[0x1C4] = 0xFFFF_FFFF; // every table, spot and attenuation disabled
        r[0x1D9] = 0;
        r[0x142] = (0xFF << 20) | (0xFF << 10) | 0xFF; // diffuse white
        r[0x144] = 0; // x = y = 0
        r[0x145] = 0x3C00; // z = 1.0
        r[0x149] = 1; // directional
        r
    }

    fn luts() -> Arc<Luts> {
        Arc::from(decode_luts(&[[0; 256]; LUT_COUNT]))
    }

    #[test]
    fn number_formats_decode() {
        assert_eq!(float16(0x3C00), 1.0);
        assert_eq!(float16(0xC000), -2.0);
        assert_eq!(float16(0), 0.0);
        assert_eq!(float20(0x3F000), 1.0);
        assert_eq!(float20(0x40800), 3.0);
        assert_eq!(fixed13(0x800), 1.0);
        assert_eq!(fixed13(0x1800), -1.0);
        assert_eq!(color(0x0FF0_0000 | (0x80 << 10)), [1.0, 128.0 / 255.0, 0.0]);
    }

    #[test]
    fn lighting_is_off_unless_enabled() {
        let mut r = regs();
        r[0x8F] = 0;
        assert!(Lighting::from_regs(&r, &luts()).is_none());
    }

    #[test]
    fn a_surface_facing_the_light_gets_ambient_plus_diffuse() {
        let l = Lighting::from_regs(&regs(), &luts()).unwrap();
        // Identity quaternion: the normal is +z, straight at the light.
        let (primary, secondary) = l.shade([0.0, 0.0, 0.0, 1.0], [0.0, 0.0, 1.0], None);
        assert_eq!(primary, [1.0, 1.0, 1.0, 1.0]);
        assert_eq!(secondary, [0.0, 0.0, 0.0, 1.0]);
        // Rotated half a turn about x: the normal is -z, so only the ambient remains.
        let (primary, _) = l.shade([1.0, 0.0, 0.0, 0.0], [0.0, 0.0, 1.0], None);
        let a = 0x20 as f32 / 255.0;
        assert_eq!(primary, [a, a, a, 1.0]);
        // A quarter turn about x leaves the normal at a right angle... and 60 degrees gives half.
        let (s, c) = (30f32.to_radians().sin(), 30f32.to_radians().cos());
        let (primary, _) = l.shade([s, 0.0, 0.0, c], [0.0, 0.0, 1.0], None);
        assert!((primary[0] - (a + 0.5)).abs() < 1e-3, "{primary:?}");
    }

    #[test]
    fn a_bump_map_replaces_the_surface_normal() {
        let mut r = regs();
        r[0x1C3] = (1 << 28) | (2 << 22) | (1 << 30); // bump map in unit 2, z as stored
        let l = Lighting::from_regs(&r, &luts()).unwrap();
        assert_eq!(l.bump_unit(), Some(2));
        let a = 0x20 as f32 / 255.0;
        // A texel of (0.5, 0.5, 1) is the z axis: full light. (1, 0.5, 0.5) is the x axis, at
        // a right angle to the light: ambient only.
        let (primary, _) = l.shade(
            [0.0, 0.0, 0.0, 1.0],
            [0.0, 0.0, 1.0],
            Some([0.5, 0.5, 1.0, 1.0]),
        );
        assert_eq!(primary[0], 1.0);
        let (primary, _) = l.shade(
            [0.0, 0.0, 0.0, 1.0],
            [0.0, 0.0, 1.0],
            Some([1.0, 0.5, 0.5, 1.0]),
        );
        assert!((primary[0] - a).abs() < 1e-6, "{primary:?}");
        // With z recomputed, (0.5, 0.5, anything) is the z axis again.
        r[0x1C3] &= !(1 << 30);
        let l = Lighting::from_regs(&r, &luts()).unwrap();
        let (primary, _) = l.shade(
            [0.0, 0.0, 0.0, 1.0],
            [0.0, 0.0, 1.0],
            Some([0.5, 0.5, 0.0, 1.0]),
        );
        assert_eq!(primary[0], 1.0);
    }

    #[test]
    fn a_two_sided_light_lights_the_back() {
        let mut r = regs();
        r[0x149] |= 2;
        let l = Lighting::from_regs(&r, &luts()).unwrap();
        let (primary, _) = l.shade([1.0, 0.0, 0.0, 0.0], [0.0, 0.0, 1.0], None);
        assert_eq!(primary[0], 1.0);
    }

    #[test]
    fn tables_are_read_signed_or_absolute_with_interpolation() {
        let mut raw = [[0u32; 256]; LUT_COUNT];
        // Table D0: entry 0 is 0 rising by 2047/2047 to the next; entry 64 is 0xFFF; entry 0x80
        // (the signed index -128) is 0x800.
        raw[LUT_D0][0] = 0x7FF << 12;
        raw[LUT_D0][64] = 0xFFF;
        raw[LUT_D0][0x80] = 0x800;
        let l = Lighting {
            luts: Arc::from(decode_luts(&raw)),
            ..Lighting::from_regs(&regs(), &luts()).unwrap()
        };
        assert_eq!(l.read(LUT_D0, 0.25, true), 1.0);
        assert_eq!(l.read(LUT_D0, -0.25, true), 1.0);
        assert_eq!(l.read(LUT_D0, 0.5, false), 1.0);
        assert!((l.read(LUT_D0, -1.0, false) - 0x800 as f32 / 4095.0).abs() < 1e-6);
        assert!((l.read(LUT_D0, 0.5 / 256.0, true) - 0.5).abs() < 1e-6);
    }

    #[test]
    fn specular_uses_the_distribution_table_and_light_colour() {
        let mut r = regs();
        r[0x1C4] &= !(1 << 16); // D0 enabled
        r[0x1D0] = 0; // abs input
        r[0x1D1] = 0; // N·H
        r[0x140] = 0x80 << 20; // specular0: red 0x80
        let mut raw = [[0u32; 256]; LUT_COUNT];
        raw[LUT_D0][255] = 0xFFF;
        let l = Lighting::from_regs(&r, &Arc::from(decode_luts(&raw))).unwrap();
        // Normal, light and view all along +z: N·H = 1, the last entry of the table.
        let (_, secondary) = l.shade([0.0, 0.0, 0.0, 1.0], [0.0, 0.0, 1.0], None);
        assert!((secondary[0] - 128.0 / 255.0).abs() < 2e-3, "{secondary:?}");
        assert_eq!(secondary[1], 0.0);
    }
}
