//! Translated code against the interpreter: random programs must leave the same registers,
//! flags and memory, instruction count for instruction count.

use crate::Jit;
use kitsune_arm::{Cpu, DecodeCache};
use kitsune_memory::{AddressSpace, Perm};

const CODE: u32 = 0x0010_0000;
const DATA: u32 = 0x0020_0000;
const DATA_SIZE: u32 = 0x2000;
const WORDS: u32 = 160;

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

    /// A condition field: mostly "always".
    fn cond(&mut self) -> u32 {
        if self.below(3) == 0 {
            self.below(14) << 28
        } else {
            0xE << 28
        }
    }

    /// A register that is not the data pointer (r10), the stack pointer or the PC.
    fn low(&mut self) -> u32 {
        self.below(10)
    }

    fn instruction(&mut self, at: u32) -> u32 {
        let cond = self.cond();
        match self.below(20) {
            // Data processing with an immediate.
            0..=5 => {
                let (op, s) = (self.below(16), self.below(2));
                let operand = self.next() & 0xFFF;
                cond | (1 << 25)
                    | (op << 21)
                    | (s << 20)
                    | (self.low() << 16)
                    | (self.low() << 12)
                    | operand
            }
            // Data processing with a register shifted by a constant (bit 4 clear).
            6..=10 => {
                let (op, s) = (self.below(16), self.below(2));
                let operand = (self.below(32) << 7) | (self.below(4) << 5) | self.low();
                cond | (op << 21) | (s << 20) | (self.low() << 16) | (self.low() << 12) | operand
            }
            // Word and byte loads and stores at an offset from the data pointer, and now and
            // then from whatever a register holds (which mostly fails, also a thing to agree
            // on).
            11..=14 => {
                let (load, byte, up) = (self.below(2), self.below(2), self.below(2));
                let wild = self.below(12) == 0;
                let (rn, pre, wb) = if wild {
                    (self.low(), self.below(2), self.below(2))
                } else {
                    (10, 1, 0)
                };
                cond | (1 << 26)
                    | (pre << 24)
                    | (up << 23)
                    | (byte << 22)
                    | (wb << 21)
                    | (load << 20)
                    | (rn << 16)
                    | (self.low() << 12)
                    | self.below(0x400)
            }
            // Halfword loads and stores.
            15 => {
                let (load, up, offset) = (self.below(2), self.below(2), self.below(0x100));
                cond | (1 << 24)
                    | (up << 23)
                    | (1 << 22)
                    | (load << 20)
                    | (10 << 16)
                    | (self.low() << 12)
                    | ((offset >> 4) << 8)
                    | 0xB0
                    | (offset & 0xF)
            }
            // A branch a few instructions ahead, sometimes with link.
            16 | 17 => {
                let ahead = self.below(4).min(WORDS - 1 - at);
                cond | (0b101 << 25)
                    | ((self.below(4) / 3) << 24)
                    | (ahead.wrapping_sub(1) & 0xFF_FFFF)
            }
            // Multiply: left to the interpreter from inside the block.
            18 => match self.below(8) {
                0 | 1 => cond | (self.low() << 16) | (self.low() << 8) | 0x90 | self.low(),
                // Loads and stores at a register offset from the data pointer.
                2 | 3 => {
                    let (load, byte, up) = (self.below(2), self.below(2), self.below(2));
                    let shift = (self.below(3) << 7) | (self.below(4) << 5);
                    cond | (0b011 << 25)
                        | (1 << 24)
                        | (up << 23)
                        | (byte << 22)
                        | (load << 20)
                        | (10 << 16)
                        | (self.low() << 12)
                        | shift
                        | self.low()
                }
                // Signed byte and halfword loads.
                4 => {
                    let (up, half, offset) = (self.below(2), self.below(2), self.below(0x100));
                    cond | (1 << 24)
                        | (up << 23)
                        | (1 << 22)
                        | (1 << 20)
                        | (10 << 16)
                        | (self.low() << 12)
                        | ((offset >> 4) << 8)
                        | 0xD0
                        | (half << 5)
                        | (offset & 0xF)
                }
                // A literal load.
                5 => {
                    cond | (0b0101 << 24)
                        | (self.below(2) << 23)
                        | (1 << 20)
                        | (15 << 16)
                        | (self.low() << 12)
                        | (self.below(64) * 4)
                }
                // Several registers to or from the stack or the data pointer, in every
                // addressing mode; now and then the PC is among those loaded.
                6 => {
                    let (load, modes) = (self.below(2), self.below(8));
                    let base = if self.below(2) == 0 { 13 } else { 10 };
                    let mut regs = self.next() & 0x3FF;
                    if load == 1 && self.below(6) == 0 {
                        regs |= 0x8000;
                    }
                    if self.below(8) == 0 {
                        regs |= 1 << base;
                    }
                    cond | (0b100 << 25)
                        | ((modes >> 1) << 23)
                        | ((modes & 1) << 21)
                        | (load << 20)
                        | (base << 16)
                        | regs.max(1)
                }
                // Branch to what a register holds, sometimes with link: usually nowhere
                // good, after a branch with link back to the instruction after it.
                _ => {
                    cond | 0x012F_FF10
                        | (self.below(2) << 5)
                        | [14, 14, self.low()][self.below(3) as usize]
                }
            },
            // Data processing with a register shifted by a register: the interpreter's too.
            _ => {
                let (op, s) = (self.below(16), self.below(2));
                let operand = (self.low() << 8) | (self.below(4) << 5) | 0x10 | self.low();
                cond | (op << 21) | (s << 20) | (self.low() << 16) | (self.low() << 12) | operand
            }
        }
    }
}

fn machine(rng: &mut Rng) -> (Cpu, AddressSpace) {
    let mut mem = AddressSpace::new();
    let mut code = Vec::new();
    for at in 0..WORDS {
        code.extend(rng.instruction(at).to_le_bytes());
    }
    // A supervisor call ends every program.
    code.extend(0xEF00_0042u32.to_le_bytes());
    mem.map_bytes(CODE, 0x1000, &code, Perm::R | Perm::X)
        .unwrap();
    let data: Vec<u8> = (0..DATA_SIZE).map(|_| rng.next() as u8).collect();
    mem.map_bytes(DATA, DATA_SIZE, &data, Perm::RW).unwrap();
    let mut cpu = Cpu::new(CODE);
    for r in &mut cpu.regs[..10] {
        *r = match rng.below(4) {
            0 => rng.below(64),
            1 => 0u32.wrapping_sub(rng.below(64)),
            _ => rng.next(),
        };
    }
    cpu.regs[10] = DATA + DATA_SIZE / 2;
    cpu.regs[13] = DATA + DATA_SIZE - 0x100;
    (cpu.n, cpu.z, cpu.c, cpu.v) = (
        rng.below(2) == 1,
        rng.below(2) == 1,
        rng.below(2) == 1,
        rng.below(2) == 1,
    );
    (cpu, mem)
}

#[test]
fn random_programs_end_as_the_interpreter_leaves_them() {
    let Some(mut jit) = Jit::new() else {
        // No translator on this host.
        return;
    };
    let mut rng = Rng(0x16);
    let mut translated = 0;
    for round in 0..300 {
        let seed = rng.0;
        let (mut a, mut mem_a) = machine(&mut rng);
        rng.0 = seed;
        let (mut b, mut mem_b) = machine(&mut rng);
        let (mut cache_a, mut cache_b) = (DecodeCache::default(), DecodeCache::default());
        jit.clear();
        for slice in 0..40 {
            // Slices of every size, so that blocks are cut short by the limit too.
            let limit = u64::from(1 + rng.below(60));
            let (done_a, result_a) = a.run_steps(&mut mem_a, &mut cache_a, limit);
            let (done_b, result_b) = jit.run_steps(&mut b, &mut mem_b, &mut cache_b, limit);
            let at = format!("round {round} slice {slice}");
            assert_eq!(done_b, done_a, "{at}");
            assert_eq!(result_b.is_err(), result_a.is_err(), "{at}");
            assert_eq!(b, a, "{at}");
            assert_eq!(
                mem_b.read_bytes(DATA, DATA_SIZE as usize).unwrap(),
                mem_a.read_bytes(DATA, DATA_SIZE as usize).unwrap(),
                "{at}"
            );
            if !matches!(result_a, Ok(None)) {
                if let (Ok(x), Ok(y)) = (result_a, result_b) {
                    assert_eq!(y, x, "{at}");
                }
                break;
            }
        }
        translated += jit.stats.translated;
    }
    assert!(translated > 10_000, "the blocks hardly ran: {translated}");
}
