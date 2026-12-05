//! Four floats at a time, for the vertex shader: the registers of a shader hold four numbers
//! and most of its instructions do the same thing to each.
//!
//! Two versions with the same functions: one in plain Rust, and one on the vector registers of
//! an ARM64 processor, which is what runs on the devices this is for. They give the same
//! numbers, bit for bit, apart from which NaN a NaN is; the tests hold one against the other.

/// No negative zero and flushed subnormals, per the console's documented behaviour. One
/// comparison covers both zeros and the subnormals; NaN compares false and stays.
#[inline(always)]
pub fn clean(v: f32) -> f32 {
    if v.abs() < f32::MIN_POSITIVE { 0.0 } else { v }
}

/// A product by the console's rules.
#[inline(always)]
pub fn mul(a: f32, b: f32) -> f32 {
    let p = a * b;
    // Infinity times zero is zero on the console. It is the only product of two numbers that
    // is NaN, so the operands are looked at only then.
    if p.is_nan() && ((a.is_infinite() && b == 0.0) || (b.is_infinite() && a == 0.0)) {
        0.0
    } else {
        clean(p)
    }
}

/// The sum of the first `n` of four products, added in order, by the console's rules.
#[inline(always)]
fn sum(p: [f32; 4], n: usize) -> f32 {
    let mut s = 0.0;
    for v in &p[..n] {
        s += v;
    }
    clean(s)
}

/// Plain Rust.
#[cfg(any(test, not(all(target_arch = "aarch64", target_feature = "neon"))))]
pub mod plain {
    use super::{clean, mul, sum};

    /// Four floats.
    #[derive(Clone, Copy)]
    pub struct F4([f32; 4]);

    /// Which component each of four takes from a register, and whether negated.
    #[derive(Clone, Copy)]
    pub struct Pick {
        from: [u8; 4],
        sign: u32,
    }

    /// Which of four components a result is written to.
    #[derive(Clone, Copy)]
    pub struct Keep([bool; 4]);

    impl Pick {
        /// `selector` holds a component number in each two bits, the first in the top two.
        pub fn new(selector: u8, negate: bool) -> Pick {
            Pick {
                from: [
                    selector >> 6,
                    (selector >> 4) & 3,
                    (selector >> 2) & 3,
                    selector & 3,
                ],
                sign: u32::from(negate) << 31,
            }
        }
    }

    impl Keep {
        /// Bit 3 of `mask` is the first component.
        pub fn new(mask: u8) -> Keep {
            Keep([0, 1, 2, 3].map(|i| mask & (8 >> i) != 0))
        }
    }

    impl F4 {
        #[allow(missing_docs)]
        #[inline(always)]
        pub fn from_array(v: [f32; 4]) -> F4 {
            F4(v)
        }

        #[allow(missing_docs)]
        #[inline(always)]
        pub fn to_array(self) -> [f32; 4] {
            self.0
        }

        /// The components `pick` says, negated if it says so.
        #[inline(always)]
        pub fn pick(self, pick: &Pick) -> F4 {
            F4(pick
                .from
                .map(|c| f32::from_bits(self.0[usize::from(c)].to_bits() ^ pick.sign)))
        }

        #[allow(missing_docs)]
        #[inline(always)]
        pub fn add(self, o: F4) -> F4 {
            F4([0, 1, 2, 3].map(|i| self.0[i] + o.0[i]))
        }

        /// Products by the console's rules ([`mul`]).
        #[inline(always)]
        pub fn mul(self, o: F4) -> F4 {
            F4([0, 1, 2, 3].map(|i| mul(self.0[i], o.0[i])))
        }

        /// The sum of the first `n` products, in every component.
        #[inline(always)]
        pub fn dot(self, o: F4, n: usize) -> F4 {
            F4([sum(self.mul(o).0, n); 4])
        }

        /// One where this is at least `o`, zero elsewhere.
        #[inline(always)]
        pub fn at_least(self, o: F4) -> F4 {
            F4([0, 1, 2, 3].map(|i| f32::from(self.0[i] >= o.0[i])))
        }

        /// One where this is below `o`, zero elsewhere.
        #[inline(always)]
        pub fn below(self, o: F4) -> F4 {
            F4([0, 1, 2, 3].map(|i| f32::from(self.0[i] < o.0[i])))
        }

        /// This where it is greater than `o`, `o` elsewhere.
        #[inline(always)]
        pub fn larger(self, o: F4) -> F4 {
            F4([0, 1, 2, 3].map(|i| {
                if self.0[i] > o.0[i] {
                    self.0[i]
                } else {
                    o.0[i]
                }
            }))
        }

        /// This where it is less than `o`, `o` elsewhere.
        #[inline(always)]
        pub fn smaller(self, o: F4) -> F4 {
            F4([0, 1, 2, 3].map(|i| {
                if self.0[i] < o.0[i] {
                    self.0[i]
                } else {
                    o.0[i]
                }
            }))
        }

        #[allow(missing_docs)]
        #[inline(always)]
        pub fn floor(self) -> F4 {
            F4(self.0.map(f32::floor))
        }

        /// This with the components `keep` says replaced by those of `new`, cleaned
        /// ([`clean`]).
        #[inline(always)]
        pub fn merge(self, new: F4, keep: &Keep) -> F4 {
            F4([0, 1, 2, 3].map(|i| {
                if keep.0[i] {
                    clean(new.0[i])
                } else {
                    self.0[i]
                }
            }))
        }
    }
}

/// On the vector registers of an ARM64 processor.
///
/// Every `unsafe` block here is a call to the processor's vector instructions through
/// `core::arch`, which Rust only lets safe code make from a function that states the feature.
/// This module is compiled only when the whole build has it (`target_feature = "neon"`, which
/// every ARM64 target of this project has): the instructions exist wherever this code runs,
/// and those that read or write memory do so within an array of the size they take.
#[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
#[allow(unsafe_code)]
pub mod vector {
    use super::{mul, sum};
    use core::arch::aarch64::{
        float32x4_t, vabsq_f32, vaddq_f32, vandq_u32, vbicq_u32, vbslq_f32, vceqq_f32, vcgeq_f32,
        vcgtq_f32, vcltq_f32, vdupq_n_f32, vdupq_n_u32, veorq_u32, vld1q_f32, vld1q_u8, vld1q_u32,
        vminvq_u32, vmulq_f32, vqtbl1q_u8, vreinterpretq_f32_u32, vreinterpretq_u8_f32,
        vreinterpretq_u32_f32, vreinterpretq_u32_u8, vrndmq_f32, vst1q_f32,
    };

    /// Four floats.
    #[derive(Clone, Copy)]
    pub struct F4(float32x4_t);

    /// Which component each of four takes from a register, and whether negated.
    #[derive(Clone, Copy)]
    pub struct Pick {
        selector: u8,
        sign: u32,
    }

    /// Which of four components a result is written to.
    #[derive(Clone, Copy)]
    pub struct Keep(u8);

    /// For every selector, the bytes of a register it takes, in order: the four bytes of
    /// component c are 4c to 4c + 3.
    static TAKEN: [[u8; 16]; 256] = {
        let mut table = [[0; 16]; 256];
        let mut selector = 0;
        while selector < 256 {
            let mut i = 0;
            while i < 16 {
                let component = (selector >> (6 - 2 * (i / 4))) & 3;
                table[selector][i] = (4 * component + i % 4) as u8;
                i += 1;
            }
            selector += 1;
        }
        table
    };

    /// For every mask, all ones in the components it writes (bit 3 is the first).
    static KEPT: [[u32; 4]; 16] = {
        let mut table = [[0; 4]; 16];
        let mut mask = 0;
        while mask < 16 {
            let mut i = 0;
            while i < 4 {
                if mask & (8 >> i) != 0 {
                    table[mask][i] = u32::MAX;
                }
                i += 1;
            }
            mask += 1;
        }
        table
    };

    impl Pick {
        /// `selector` holds a component number in each two bits, the first in the top two.
        pub fn new(selector: u8, negate: bool) -> Pick {
            Pick {
                selector,
                sign: u32::from(negate) << 31,
            }
        }
    }

    impl Keep {
        /// Bit 3 of `mask` is the first component.
        pub fn new(mask: u8) -> Keep {
            Keep(mask & 15)
        }
    }

    #[inline(always)]
    fn clean(v: float32x4_t) -> float32x4_t {
        // SAFETY: vector instructions the build has (see the module).
        unsafe {
            let small = vcltq_f32(vabsq_f32(v), vdupq_n_f32(f32::MIN_POSITIVE));
            vreinterpretq_f32_u32(vbicq_u32(vreinterpretq_u32_f32(v), small))
        }
    }

    impl F4 {
        #[allow(missing_docs)]
        #[inline(always)]
        pub fn from_array(a: [f32; 4]) -> F4 {
            // SAFETY: a vector instruction the build has (see the module), reading the four
            // floats of the array.
            F4(unsafe { vld1q_f32(a.as_ptr()) })
        }

        #[allow(missing_docs)]
        #[inline(always)]
        pub fn to_array(self) -> [f32; 4] {
            let mut a = [0.0; 4];
            // SAFETY: a vector instruction the build has (see the module), writing the four
            // floats of the array.
            unsafe { vst1q_f32(a.as_mut_ptr(), self.0) };
            a
        }

        /// The components `pick` says, negated if it says so.
        #[inline(always)]
        pub fn pick(self, pick: &Pick) -> F4 {
            // SAFETY: vector instructions the build has (see the module); the one that reads
            // memory reads the sixteen bytes of a table's entry.
            unsafe {
                let from = vld1q_u8(TAKEN[usize::from(pick.selector)].as_ptr());
                let taken = vqtbl1q_u8(vreinterpretq_u8_f32(self.0), from);
                F4(vreinterpretq_f32_u32(veorq_u32(
                    vreinterpretq_u32_u8(taken),
                    vdupq_n_u32(pick.sign),
                )))
            }
        }

        #[allow(missing_docs)]
        #[inline(always)]
        pub fn add(self, o: F4) -> F4 {
            // SAFETY: vector instructions the build has (see the module).
            F4(unsafe { vaddq_f32(self.0, o.0) })
        }

        /// Products by the console's rules ([`mul`]).
        #[inline(always)]
        pub fn mul(self, o: F4) -> F4 {
            // SAFETY: vector instructions the build has (see the module).
            let (p, numbers) = unsafe {
                let p = vmulq_f32(self.0, o.0);
                (p, vminvq_u32(vceqq_f32(p, p)) != 0)
            };
            // A product that is a NaN may have to be a zero: one at a time then.
            if !numbers {
                let (a, b) = (self.to_array(), o.to_array());
                return F4::from_array([0, 1, 2, 3].map(|i| mul(a[i], b[i])));
            }
            F4(clean(p))
        }

        /// The sum of the first `n` products, in every component.
        #[inline(always)]
        pub fn dot(self, o: F4, n: usize) -> F4 {
            let s = sum(self.mul(o).to_array(), n);
            // SAFETY: vector instructions the build has (see the module).
            F4(unsafe { vdupq_n_f32(s) })
        }

        /// One where this is at least `o`, zero elsewhere.
        #[inline(always)]
        pub fn at_least(self, o: F4) -> F4 {
            // SAFETY: vector instructions the build has (see the module).
            unsafe {
                let one = vreinterpretq_u32_f32(vdupq_n_f32(1.0));
                F4(vreinterpretq_f32_u32(vandq_u32(
                    vcgeq_f32(self.0, o.0),
                    one,
                )))
            }
        }

        /// One where this is below `o`, zero elsewhere.
        #[inline(always)]
        pub fn below(self, o: F4) -> F4 {
            // SAFETY: vector instructions the build has (see the module).
            unsafe {
                let one = vreinterpretq_u32_f32(vdupq_n_f32(1.0));
                F4(vreinterpretq_f32_u32(vandq_u32(
                    vcltq_f32(self.0, o.0),
                    one,
                )))
            }
        }

        /// This where it is greater than `o`, `o` elsewhere.
        #[inline(always)]
        pub fn larger(self, o: F4) -> F4 {
            // SAFETY: vector instructions the build has (see the module).
            F4(unsafe { vbslq_f32(vcgtq_f32(self.0, o.0), self.0, o.0) })
        }

        /// This where it is less than `o`, `o` elsewhere.
        #[inline(always)]
        pub fn smaller(self, o: F4) -> F4 {
            // SAFETY: vector instructions the build has (see the module).
            F4(unsafe { vbslq_f32(vcltq_f32(self.0, o.0), self.0, o.0) })
        }

        #[allow(missing_docs)]
        #[inline(always)]
        pub fn floor(self) -> F4 {
            // SAFETY: vector instructions the build has (see the module).
            F4(unsafe { vrndmq_f32(self.0) })
        }

        /// This with the components `keep` says replaced by those of `new`, cleaned.
        #[inline(always)]
        pub fn merge(self, new: F4, keep: &Keep) -> F4 {
            // SAFETY: vector instructions the build has (see the module); the one that reads
            // memory reads the four words of a table's entry.
            F4(unsafe {
                let kept = vld1q_u32(KEPT[usize::from(keep.0)].as_ptr());
                vbslq_f32(kept, clean(new.0), self.0)
            })
        }
    }
}

#[cfg(not(all(target_arch = "aarch64", target_feature = "neon")))]
pub use plain::{F4, Keep, Pick};
#[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
pub use vector::{F4, Keep, Pick};

#[cfg(all(test, target_arch = "aarch64", target_feature = "neon"))]
mod tests {
    use super::{plain, vector};

    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u32 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (self.0 >> 32) as u32
        }

        fn float(&mut self) -> f32 {
            match self.next() % 20 {
                0 => 0.0,
                1 => -0.0,
                2 => f32::INFINITY,
                3 => f32::NEG_INFINITY,
                4 => f32::NAN,
                5 => f32::MIN_POSITIVE / 4.0,
                6 => -f32::MIN_POSITIVE / 2.0,
                7 => f32::MIN_POSITIVE,
                8 => f32::MAX,
                9 => 1.0e-20,
                10 => -1.0e20,
                11 => (self.next() % 200) as f32 - 100.0,
                12 => (self.next() % 200) as f32 / 8.0 - 12.5,
                _ => f32::from_bits(self.next()),
            }
        }

        fn four(&mut self) -> [f32; 4] {
            [self.float(), self.float(), self.float(), self.float()]
        }
    }

    /// A NaN is a NaN: which one is the host's business.
    fn bits(v: [f32; 4]) -> [u32; 4] {
        v.map(|c| if c.is_nan() { u32::MAX } else { c.to_bits() })
    }

    #[test]
    fn the_vector_version_gives_what_plain_rust_gives() {
        let mut rng = Rng(0x51);
        for round in 0..200_000 {
            let (a, b) = (rng.four(), rng.four());
            let (selector, negate, mask) =
                (rng.next() as u8, rng.next() & 1 == 1, rng.next() as u8 & 15);
            let (pa, pb) = (plain::F4::from_array(a), plain::F4::from_array(b));
            let (va, vb) = (vector::F4::from_array(a), vector::F4::from_array(b));
            let pick = (
                plain::Pick::new(selector, negate),
                vector::Pick::new(selector, negate),
            );
            let keep = (plain::Keep::new(mask), vector::Keep::new(mask));
            let n = 3 + (round & 1);
            let pairs = [
                ("pick", pa.pick(&pick.0), va.pick(&pick.1)),
                ("add", pa.add(pb), va.add(vb)),
                ("mul", pa.mul(pb), va.mul(vb)),
                ("dot", pa.dot(pb, n), va.dot(vb, n)),
                ("at_least", pa.at_least(pb), va.at_least(vb)),
                ("below", pa.below(pb), va.below(vb)),
                ("larger", pa.larger(pb), va.larger(vb)),
                ("smaller", pa.smaller(pb), va.smaller(vb)),
                ("floor", pa.floor(), va.floor()),
                ("merge", pa.merge(pb, &keep.0), va.merge(vb, &keep.1)),
            ];
            for (name, plain, vector) in pairs {
                assert_eq!(
                    bits(vector.to_array()),
                    bits(plain.to_array()),
                    "{name} of {a:?} and {b:?} (round {round})"
                );
            }
        }
    }
}
