//! What a game's files say about the graphics programs it will ask for, without running it.
//!
//! Games keep the set-up of their materials as command lists, the same words they later
//! send to the graphics processor. This module finds such lists in a piece of a file, puts
//! them on the registers of a [`Pica`] and has it write the fragment program a draw would
//! get then: the same text, by the same code, as when the game draws.
//!
//! What a list does not say (it is the game's code that decides it while running) is left as
//! a blank console has it; fragment lighting, for one, is off.

use super::hw::fragment_code;
use super::{Pica, REG_COUNT};
use crate::texture::{Sampler, Texture, TextureFormat, Wrap};
use std::collections::BTreeSet;
use std::sync::Arc;

/// Lists shorter than this are not taken for a material's.
const LEAST_COMMANDS: usize = 6;

/// One command list found in a file: its register writes, in order.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct List {
    /// (register, value, which of the value's bytes are written).
    pub writes: Vec<(u32, u32, u32)>,
}

impl List {
    fn writes_to(&self, register: u32) -> bool {
        self.writes.iter().any(|w| w.0 == register)
    }

    /// Whether the list sets the first two combiner stages, as a material's does.
    pub fn is_material(&self) -> bool {
        self.writes_to(0xC0) && self.writes_to(0xC8)
    }
}

fn word(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

/// The command lists in `data`: every run of at least two words that read as commands, at
/// offsets that are multiples of four.
pub fn lists(data: &[u8]) -> Vec<List> {
    let mut found = Vec::new();
    let mut at = 0;
    while at + 8 <= data.len() {
        let mut list = List::default();
        let mut end = at;
        let mut commands = 0;
        while end + 8 <= data.len() {
            let header = word(data, end + 4);
            let (reg, mask) = (header & 0xFFFF, header >> 16 & 0xF);
            let extra = (header >> 20 & 0xFF) as usize;
            let size = (8 + 4 * extra + 7) & !7;
            if reg as usize >= REG_COUNT - 0x100
                || header >> 28 & 7 != 0
                || mask == 0
                || (reg == 0 && extra == 0)
                || end + size > data.len()
            {
                break;
            }
            let consecutive = header >> 31 != 0;
            list.writes.push((reg, word(data, end), mask));
            for k in 0..extra {
                let reg = if consecutive { reg + 1 + k as u32 } else { reg };
                list.writes.push((reg, word(data, end + 8 + 4 * k), mask));
            }
            end += size;
            commands += 1;
        }
        if commands >= 2 {
            found.push(list);
            at = end;
        } else {
            at += 4;
        }
    }
    found
}

/// Puts the writes of `list` to the registers below `below` on `regs`.
fn apply(regs: &mut [u32; REG_COUNT], list: &List, below: u32) {
    for &(reg, value, mask) in &list.writes {
        if reg >= below {
            continue;
        }
        let bits = (0..4)
            .filter(|byte| mask >> byte & 1 != 0)
            .fold(0u32, |bits, byte| bits | 0xFF << (8 * byte));
        let r = &mut regs[reg as usize];
        *r = *r & !bits | value & bits;
    }
}

/// Reads programs out of pieces of files.
pub struct Foreseer {
    pica: Pica,
    /// Stands for whatever texture a unit will have.
    texture: Arc<Texture>,
    /// Whether the materials are taken to be drawn with fragment lighting on, under one
    /// light that shines from a direction.
    pub lit: bool,
}

impl Default for Foreseer {
    fn default() -> Self {
        Self {
            pica: Pica::new(),
            texture: Arc::new(Texture::new(TextureFormat::Rgba8, 8, 8, vec![0; 256])),
            lit: false,
        }
    }
}

impl Foreseer {
    /// The fragment programs the materials in `data` ask for, added to `programs`: each is
    /// the text of a [`super::hw::Program::fragment`]. Returns how many materials were found.
    pub fn fragment_programs(&mut self, data: &[u8], programs: &mut BTreeSet<String>) -> usize {
        let lists = lists(data);
        let mut materials = 0;
        let (pica, texture) = (&mut self.pica, &self.texture);
        for (i, list) in lists.iter().enumerate() {
            if list.writes.len() < LEAST_COMMANDS || !list.is_material() {
                continue;
            }
            materials += 1;
            *pica.regs = [0; REG_COUNT];
            apply(&mut pica.regs, list, 0x200);
            // The texture units of a material are in its own list or in the one after it.
            if !list.writes_to(0x80)
                && let Some(next) = lists.get(i + 1).filter(|next| next.writes_to(0x80))
            {
                apply(&mut pica.regs, next, 0x200);
            }
            if self.lit {
                pica.regs[0x8F] = 1;
                pica.regs[0x1C3] |= 0x8000_0000;
                pica.regs[0x1C4] = 0xFF7F_FFFF;
                pica.regs[0x149] = 1;
            }
            let r = &pica.regs;
            let units =
                [(0, 0x83, 0x81), (1, 0x93, 0x91), (2, 0x9B, 0x99)].map(|(unit, param, border)| {
                    (r[0x80] >> unit & 1 != 0).then(|| {
                        let sampler = Sampler {
                            wrap_s: Wrap::from_id(r[param] >> 12 & 7),
                            wrap_t: Wrap::from_id(r[param] >> 8 & 7),
                            linear: r[param] & 2 != 0,
                            border: r[border].to_le_bytes(),
                        };
                        (texture.clone(), sampler)
                    })
                });
            let state = pica.draw_state(units, 240, 400);
            if let Some(source) = fragment_code(&state, true).2 {
                programs.insert(source);
            }
        }
        materials
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command(reg: u32, values: &[u32]) -> Vec<u8> {
        let header = reg | 0xF << 16 | (values.len() as u32 - 1) << 20 | 1 << 31;
        let mut words = vec![values[0], header];
        words.extend_from_slice(&values[1..]);
        if words.len() % 2 != 0 {
            words.push(0);
        }
        words.iter().flat_map(|w| w.to_le_bytes()).collect()
    }

    /// A file with a material that multiplies texture 0 by the vertex colour, among bytes
    /// that are not commands.
    fn file(alpha_test: u32) -> Vec<u8> {
        let mut data = vec![0xEE; 12];
        // Stage 0: sources texture 0 and primary colour, modulate; stage 1 passes it on.
        data.extend(command(0xC0, &[0x0003_0003, 0, 0x0001_0001, 0, 0]));
        data.extend(command(0xC8, &[0x000F_000F, 0, 0, 0, 0]));
        data.extend(command(0x104, &[alpha_test]));
        data.extend(command(0x100, &[0x00E4_0100]));
        data.extend(command(0x101, &[0x7676_0000]));
        data.extend(command(0x40, &[0]));
        data.extend([0u8; 16]);
        data.extend(command(0x80, &[0x0001_1001]));
        data.extend(command(0x83, &[0x2220]));
        data.extend([0xEE; 8]);
        data
    }

    #[test]
    fn a_material_in_a_file_gives_its_fragment_program() {
        let mut programs = BTreeSet::new();
        let mut foreseer = Foreseer::default();
        let mut fragment_programs = |data: &[u8], programs: &mut BTreeSet<String>| {
            foreseer.fragment_programs(data, programs)
        };
        assert_eq!(fragment_programs(&file(0), &mut programs), 1);
        assert_eq!(programs.len(), 1);
        let source = programs.iter().next().unwrap();
        assert!(source.contains("texture(tex0"), "{source}");
        assert!(!source.contains("discard"), "{source}");
        // The same material with an alpha test is another program.
        assert_eq!(fragment_programs(&file(0x8051), &mut programs), 1);
        assert_eq!(programs.len(), 2);
        // What holds no material gives none.
        assert_eq!(fragment_programs(&[0xEE; 64], &mut programs), 0);
        assert_eq!(fragment_programs(&[], &mut programs), 0);
        assert_eq!(programs.len(), 2);
    }
}
