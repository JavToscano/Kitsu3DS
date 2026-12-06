//! What a game's files say about the graphics programs it will ask for, without running it.
//!
//! Games keep the set-up of their materials as command lists, the same words they later
//! send to the graphics processor. This module finds such lists in a piece of a file, puts
//! them on the registers of a [`Pica`] and has it write the fragment program a draw would
//! get then: the same text, by the same code, as when the game draws.
//!
//! What a list does not say (it is the game's code that decides it while running) is left as
//! a blank console has it, but for fragment lighting: a material's program is given both
//! with it off and with it on.

use super::hw::fragment_code;
use super::vertex_glsl::VertexProgram;
use super::{Pica, REG_COUNT};
use crate::shader::Shader;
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
    /// The shader files noted, each once.
    shaders: Vec<(Shader, Vec<Entry>)>,
    /// The boolean constants of the meshes noted.
    bools: BTreeSet<u16>,
    /// The fragment programs of the materials taken in.
    fragments: BTreeSet<String>,
}

/// The programs a game's files foretell: the text of each as a draw would ask for it (a
/// [`VertexProgram`]'s source, a [`super::hw::Program`]'s fragment shader).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Foretold {
    /// Vertex programs.
    pub vertex: Vec<String>,
    /// Fragment programs.
    pub fragment: Vec<String>,
}

/// What a file of foretold programs starts with. The number goes up whenever the text of
/// the programs made here changes: what an earlier version foretold is then of no use.
const FORETOLD_MAGIC: &[u8; 8] = b"KITSUFT1";

impl Foretold {
    /// The programs as the bytes of a file: for each, its stage (0 for a vertex program, 1
    /// for a fragment program) and the length of its text as 32-bit numbers, and the text.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut bytes = FORETOLD_MAGIC.to_vec();
        for (stage, texts) in [(0u32, &self.vertex), (1, &self.fragment)] {
            for text in texts {
                bytes.extend_from_slice(&stage.to_le_bytes());
                bytes.extend_from_slice(&(text.len() as u32).to_le_bytes());
                bytes.extend_from_slice(text.as_bytes());
            }
        }
        bytes
    }

    /// The programs in the bytes of such a file; `None` if it is not one of this version,
    /// or is cut short.
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let mut rest = bytes.strip_prefix(FORETOLD_MAGIC)?;
        let mut foretold = Self::default();
        while !rest.is_empty() {
            let (stage, after) = rest.split_first_chunk::<4>()?;
            let (len, after) = after.split_first_chunk::<4>()?;
            let len = u32::from_le_bytes(*len) as usize;
            let text = String::from_utf8(after.get(..len)?.to_vec()).ok()?;
            match u32::from_le_bytes(*stage) {
                0 => foretold.vertex.push(text),
                1 => foretold.fragment.push(text),
                _ => return None,
            }
            rest = &after[len..];
        }
        Some(foretold)
    }
}

impl Default for Foreseer {
    fn default() -> Self {
        Self {
            pica: Pica::new(),
            texture: Arc::new(Texture::new(TextureFormat::Rgba8, 8, 8, vec![0; 256])),
            shaders: Vec::new(),
            bools: BTreeSet::new(),
            fragments: BTreeSet::new(),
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
            // Whether fragment lighting is on is the game's to say while it draws; how the
            // lights are set up does not change the text, so both cases are all there is.
            for lit in [0, 1] {
                pica.regs[0x8F] = lit;
                let state = pica.draw_state(units.clone(), 240, 400);
                if let Some(source) = fragment_code(&state, true).2 {
                    programs.insert(source);
                }
            }
        }
        materials
    }
}

/// A vertex program in a shader file: what the game puts on the registers to use it.
struct Entry {
    /// First instruction.
    main: usize,
    /// The integer constants the file gives.
    ints: [[u8; 4]; 4],
    /// GPUREG_SH_OUTMAP_O0 to O6.
    map: [u32; 7],
}

/// The vertex programs of the shader file (`DVLB`) that starts `data`: its instructions and
/// operand descriptors, and its entries. `None` if it is not one, or is cut short.
///
/// Layout, all little-endian: `DVLB`, how many entries, and the offset of each; then
/// `DVLP`, with (at 8) where its instruction words are and how many, and (at 16) the same
/// for its operand descriptors, eight bytes each; each entry is `DVLE`, with its kind at 6
/// (0 for a vertex program), its first instruction at 8, and at 24 and 40 where its tables
/// of constants (20 bytes each) and of outputs (8 bytes each) are and how many they hold.
fn shader_file(data: &[u8]) -> Option<(Shader, Vec<Entry>)> {
    let u32_at = |at: usize| Some(word(data.get(at..at.checked_add(4)?)?, 0) as usize);
    let u16_at = |at: usize| Some(u32_at(at)? & 0xFFFF);
    if data.get(..4)? != b"DVLB" {
        return None;
    }
    let count = u32_at(4)?.min(64);
    let dvlp = 8 + 4 * count;
    if data.get(dvlp..dvlp + 4)? != b"DVLP" {
        return None;
    }
    let mut shader = Shader::default();
    let (code, words) = (dvlp + u32_at(dvlp + 8)?, u32_at(dvlp + 12)?);
    for (i, w) in shader.code.iter_mut().enumerate().take(words) {
        *w = u32_at(code + 4 * i)? as u32;
    }
    let (descs, n) = (dvlp + u32_at(dvlp + 16)?, u32_at(dvlp + 20)?);
    for (i, d) in shader.desc.iter_mut().enumerate().take(n) {
        *d = u32_at(descs + 8 * i)? as u32;
    }
    let mut entries = Vec::new();
    for i in 0..count {
        let at = u32_at(8 + 4 * i)?;
        if data.get(at..at + 4)? != b"DVLE" || data.get(at + 6)? != &0 {
            continue;
        }
        let mut entry = Entry {
            main: u32_at(at + 8)?,
            ints: [[0; 4]; 4],
            map: [0x1F1F_1F1F; 7],
        };
        let (constants, n) = (at + u32_at(at + 24)?, u32_at(at + 28)?);
        for k in 0..n.min(256) {
            let c = constants + 20 * k;
            let (kind, reg) = (u16_at(c)?, u16_at(c + 2)?);
            if kind == 1 && reg < 4 {
                entry.ints[reg].copy_from_slice(data.get(c + 4..c + 8)?);
            }
        }
        let (outputs, n) = (at + u32_at(at + 40)?, u32_at(at + 44)?);
        for k in 0..n.min(64) {
            let o = outputs + 8 * k;
            let (kind, reg, mask) = (u16_at(o)?, u16_at(o + 2)?, u16_at(o + 4)?);
            // What each kind of output carries, component after component.
            let carried: &[u32] = match kind {
                0 => &[0, 1, 2, 3],
                1 => &[4, 5, 6, 7],
                2 => &[8, 9, 10, 11],
                3 => &[0xC, 0xD],
                4 => &[0x10],
                5 => &[0xE, 0xF],
                6 => &[0x16, 0x17],
                8 => &[0x12, 0x13, 0x14],
                _ => &[],
            };
            let Some(word) = entry.map.get_mut(reg) else {
                continue;
            };
            let components = (0..4).filter(|c| mask >> c & 1 != 0);
            for (c, what) in components.zip(carried) {
                *word = *word & !(0xFF << (8 * c)) | what << (8 * c);
            }
        }
        entries.push(entry);
    }
    Some((shader, entries))
}

impl Foreseer {
    /// The vertex programs the shader files in `data` hold, as the meshes in `data` use
    /// them, added to `programs`: each is the text of a `VertexProgram`. Returns how many
    /// shader files were found.
    pub fn vertex_programs(&mut self, data: &[u8], programs: &mut BTreeSet<String>) -> usize {
        let mut files = 0;
        let mut bools: Option<BTreeSet<u16>> = None;
        let mut at = 0;
        while let Some(found) = data[at..].windows(4).position(|w| w == b"DVLB") {
            at += found;
            if let Some((mut shader, entries)) = shader_file(&data[at..]) {
                files += 1;
                // The boolean constants are the mesh's: every value a list here gives them.
                let bools = bools.get_or_insert_with(|| {
                    lists(data)
                        .iter()
                        .flat_map(|list| &list.writes)
                        .filter(|w| w.0 == 0x2B0 && w.2 == 0xF && w.1 >> 16 == 0x7FFF)
                        .map(|w| w.1 as u16)
                        .collect()
                });
                for entry in &entries {
                    shader.entry = entry.main;
                    shader.int_uniforms = entry.ints;
                    for &mesh in bools.iter() {
                        shader.bool_uniforms = mesh;
                        let Some(p) = VertexProgram::new(&shader, &entry.map, 0) else {
                            continue;
                        };
                        programs.insert(p.source);
                        // One text for whatever the constants are.
                        if p.any_bools {
                            break;
                        }
                    }
                }
            }
            at += 4;
        }
        files
    }
}

impl Foreseer {
    /// Takes in a piece of a game's files: its materials, shader files and meshes.
    pub fn take(&mut self, data: &[u8]) {
        let mut fragments = std::mem::take(&mut self.fragments);
        self.fragment_programs(data, &mut fragments);
        self.fragments = fragments;
        self.note(data);
    }

    /// The programs of everything taken in.
    pub fn foretold(&self) -> Foretold {
        let mut vertex = BTreeSet::new();
        self.every_vertex_program(&mut vertex);
        Foretold {
            vertex: vertex.into_iter().collect(),
            fragment: self.fragments.iter().cloned().collect(),
        }
    }

    /// Takes in the shader files and the meshes of `data`, for
    /// [`Foreseer::every_vertex_program`]: a mesh need not be in the file its shader is in.
    pub fn note(&mut self, data: &[u8]) {
        let mut at = 0;
        while let Some(found) = data[at..].windows(4).position(|w| w == b"DVLB") {
            at += found;
            if let Some((shader, entries)) = shader_file(&data[at..])
                && !self
                    .shaders
                    .iter()
                    .any(|(known, _)| known.code == shader.code && known.desc == shader.desc)
            {
                self.shaders.push((shader, entries));
            }
            at += 4;
        }
        for list in lists(data) {
            for w in list.writes {
                if w.0 == 0x2B0 && w.2 == 0xF && w.1 >> 16 == 0x7FFF {
                    self.bools.insert(w.1 as u16);
                }
            }
        }
    }

    /// Every vertex program of the shader files noted, under one light and under two; those
    /// whose text is for given boolean constants only, with the constants of every mesh
    /// noted.
    pub fn every_vertex_program(&self, programs: &mut BTreeSet<String>) {
        for (shader, entries) in &self.shaders {
            let mut shader = shader.clone();
            for entry in entries {
                shader.entry = entry.main;
                for first in [entry.ints[0], [0, 0, 1, 0], [1, 0, 0, 0]] {
                    shader.int_uniforms = entry.ints;
                    shader.int_uniforms[0] = first;
                    for &mesh in &self.bools {
                        shader.bool_uniforms = mesh;
                        let Some(p) = VertexProgram::new(&shader, &entry.map, 0) else {
                            continue;
                        };
                        programs.insert(p.source);
                        if p.any_bools {
                            break;
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command(reg: u32, values: &[u32]) -> Vec<u8> {
        let header = reg | 0xF << 16 | (values.len() as u32 - 1) << 20 | 1 << 31;
        let mut words = vec![values[0], header];
        words.extend_from_slice(&values[1..]);
        if !words.len().is_multiple_of(2) {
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

    /// A shader file with one vertex program: `o0 = v0; end`, position from `o0`.
    fn shader() -> Vec<u8> {
        let words = |w: &[u32]| -> Vec<u8> { w.iter().flat_map(|w| w.to_le_bytes()).collect() };
        // MOV from input register 0 to output register 0, with descriptor 0.
        let mov = 0x13 << 26;
        let mut file = b"DVLB".to_vec();
        // One entry, 68 bytes on; then DVLP: code at 40 (2 words), descriptors at 48 (1).
        file.extend(words(&[1, 68]));
        file.extend(b"DVLP");
        file.extend(words(&[0, 40, 2, 48, 1, 0, 0, 0, 0]));
        file.extend(words(&[mov, 0x22 << 26]));
        file.extend(words(&[0xF | (0x1B << 5) | (0x1B << 14) | (0x1B << 23), 0]));
        assert_eq!(file.len(), 68);
        // DVLE: a vertex program from instruction 0; no constants; one output at 64.
        file.extend(b"DVLE");
        file.extend(words(&[0, 0, 1, 0, 0, 64, 0, 0, 0, 64, 1, 0, 0, 0, 0]));
        // Output: position, register 0, all four components.
        file.extend([0, 0, 0, 0, 0xF, 0, 0, 0]);
        file
    }

    #[test]
    fn a_shader_file_gives_its_vertex_program_with_the_constants_of_a_mesh() {
        let mut data = vec![0xEE; 8];
        data.extend(shader());
        while !data.len().is_multiple_of(4) {
            data.push(0xEE);
        }
        // A mesh's list: the boolean constants, then something else.
        data.extend(command(0x2B0, &[0x7FFF_0001]));
        data.extend(command(0x25F, &[1]));
        let mut foreseer = Foreseer::default();
        let mut programs = BTreeSet::new();
        assert_eq!(foreseer.vertex_programs(&data, &mut programs), 1);
        assert_eq!(programs.len(), 1);
        let source = programs.iter().next().unwrap();
        assert!(source.contains("o0 = i0;"), "{source}");
        assert!(source.contains("pos.w = o0.w;"), "{source}");
        // The same through what is noted, a file at a time.
        let mut every = BTreeSet::new();
        foreseer.note(&shader());
        foreseer.note(&command(0x2B0, &[0x7FFF_0001, 0]).repeat(2));
        foreseer.every_vertex_program(&mut every);
        assert_eq!(every, programs);
        // A file cut short gives nothing.
        assert_eq!(foreseer.vertex_programs(&shader()[..80], &mut every), 0);
        // All of it at once, and through the bytes of a file.
        let mut foreseer = Foreseer::default();
        foreseer.take(&data);
        foreseer.take(&file(0));
        let foretold = foreseer.foretold();
        assert_eq!(foretold.vertex, programs.into_iter().collect::<Vec<_>>());
        assert_eq!(foretold.fragment.len(), 1);
        let bytes = foretold.to_bytes();
        assert_eq!(Foretold::from_bytes(&bytes), Some(foretold));
        assert_eq!(Foretold::from_bytes(&bytes[..bytes.len() - 1]), None);
        assert_eq!(Foretold::from_bytes(b"KITSUFT0"), None);
    }
}
