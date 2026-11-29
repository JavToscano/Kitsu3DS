//! The PICA200 3D pipeline: command lists, register file, vertex fetch, primitive assembly,
//! rasterisation and the fragment pipeline.
//!
//! The command-list format and the registers listed under "GPU/Internal Registers" on 3dbrew are
//! implemented; fields on parts of that page that could not be read (framebuffer and geometry
//! register bit layouts) follow commonly documented layouts and are checked by rendering, not
//! against a reference. Not implemented yet: fragment lighting, fog, procedural textures, gas,
//! shadows, stencil, the geometry shader, LOD selection (level 0 is always sampled).

// Register and attribute handling indexes several parallel arrays by one component index.
#![allow(clippy::needless_range_loop)]

use crate::format::{PixelFormat, tiled_offset};
use crate::shader::{Registers, Shader, f24_to_f32, f31_to_f32};
use crate::texture::{Sampler, Texture, TextureFormat, Wrap};
use kitsune_errors::Result;
use kitsune_memory::AddressSpace;
use std::collections::HashMap;

/// Converts a physical address (VRAM or FCRAM) to the guest virtual address the emulator maps.
pub fn phys_to_virt(phys: u32) -> Option<u32> {
    match phys {
        0x1800_0000..=0x185F_FFFF => Some(phys - 0x1800_0000 + 0x1F00_0000),
        0x2000_0000..=0x27FF_FFFF => Some(phys - 0x2000_0000 + 0x1400_0000),
        _ => None,
    }
}

/// Counters describing what a command list did (debugging and tests).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Stats {
    /// Command lists run.
    pub lists: u64,
    /// Draw calls.
    pub draws: u64,
    /// Triangles submitted to the rasteriser (after clipping).
    pub triangles: u64,
    /// Fragments written to the colour buffer.
    pub fragments: u64,
    /// Draws skipped because the render target or a resource was unusable.
    pub skipped: u64,
}

const REG_COUNT: usize = 0x400;

/// Vertex outputs after the shader and output map, ready for clipping and interpolation.
#[derive(Clone, Copy, Default)]
struct Vertex {
    /// Clip-space position.
    pos: [f32; 4],
    /// Interpolated attributes: color rgba (0..4), texcoord0 uvw (4..7), texcoord1 uv (7..9),
    /// texcoord2 uv (9..11).
    attr: [f32; 11],
}

#[derive(Clone)]
struct Target {
    addr: u32,
    width: usize,
    height: usize,
    format: PixelFormat,
    /// Colour pixels, linear, row-major from memory row 0.
    pixels: Vec<[u8; 4]>,
    dirty: bool,
}

#[derive(Clone)]
struct DepthTarget {
    addr: u32,
    bits: u32,
    stencil: bool,
    width: usize,
    height: usize,
    /// Depth as 0..=0xFFFFFF (scaled for 16-bit) and stencil bytes.
    depth: Vec<u32>,
    stencil_data: Vec<u8>,
    dirty: bool,
}

/// The GPU state machine.
pub struct Pica {
    regs: Box<[u32; REG_COUNT]>,
    vs: Shader,
    float_index: usize,
    float_words: Vec<u32>,
    float_f32: bool,
    code_index: usize,
    desc_index: usize,
    fixed_index: usize,
    fixed_words: Vec<u32>,
    fixed: [[f32; 4]; 12],
    target: Option<Target>,
    depth: Option<DepthTarget>,
    textures: HashMap<(u32, usize, usize, u32), Texture>,
    /// What has been done so far.
    pub stats: Stats,
    /// Log lines about skipped or unusual work (bounded).
    pub notes: Vec<String>,
    /// When set, every draw is described in [`Pica::notes`] (the last 200 are kept).
    pub trace: bool,
}

impl std::fmt::Debug for Pica {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pica").field("stats", &self.stats).finish()
    }
}

impl Default for Pica {
    fn default() -> Self {
        Self::new()
    }
}

fn dim(w: u32) -> (usize, usize) {
    ((w & 0xFFF) as usize, (((w >> 12) & 0xFFF) + 1) as usize)
}

impl Pica {
    /// Creates a GPU in its reset state.
    pub fn new() -> Self {
        Self {
            regs: Box::new([0; REG_COUNT]),
            vs: Shader::default(),
            float_index: 0,
            float_words: Vec::new(),
            float_f32: false,
            code_index: 0,
            desc_index: 0,
            fixed_index: 0,
            fixed_words: Vec::new(),
            fixed: [[0.0, 0.0, 0.0, 1.0]; 12],
            target: None,
            depth: None,
            textures: HashMap::new(),
            stats: Stats::default(),
            notes: Vec::new(),
            trace: false,
        }
    }

    fn note(&mut self, msg: String) {
        if self.notes.len() >= 200 {
            self.notes.remove(0);
        }
        self.notes.push(msg);
    }

    /// Runs the command list of `size` bytes at guest virtual address `addr`.
    pub fn run_list(&mut self, mem: &mut AddressSpace, addr: u32, size: u32) -> Result<()> {
        self.stats.lists += 1;
        let words = mem.read_bytes(addr, (size & !7) as usize)?;
        let word =
            |i: usize| u32::from_le_bytes(words[i * 4..i * 4 + 4].try_into().unwrap_or([0; 4]));
        let total = words.len() / 4;
        let mut i = 0;
        'list: while i + 1 < total {
            let (param, header) = (word(i), word(i + 1));
            let id = header & 0xFFFF;
            let mask = (header >> 16) & 0xF;
            let extra = ((header >> 20) & 0xFF) as usize;
            let consecutive = header >> 31 != 0;
            let mut reg = id;
            self.write_register(mem, reg, param, mask)?;
            if reg == 0x10 {
                break 'list;
            }
            for k in 0..extra {
                if consecutive {
                    reg += 1;
                }
                if i + 2 + k >= total {
                    break 'list;
                }
                self.write_register(mem, reg, word(i + 2 + k), mask)?;
            }
            // Commands are padded to a multiple of 8 bytes.
            i += (2 + extra).div_ceil(2) * 2;
        }
        self.flush(mem)?;
        // Memory fills, transfers and the CPU may change the buffers between lists.
        self.target = None;
        self.depth = None;
        self.textures.clear();
        Ok(())
    }

    /// Writes cached render targets back to memory.
    pub fn flush(&mut self, mem: &mut AddressSpace) -> Result<()> {
        if let Some(t) = self.target.as_mut().filter(|t| t.dirty) {
            if let Some(base) = phys_to_virt(t.addr) {
                let bpp = t.format.bytes();
                let mut out = vec![0u8; t.width * t.height * bpp];
                for y in 0..t.height {
                    for x in 0..t.width {
                        let at = tiled_offset(x, y, t.width, bpp);
                        t.format
                            .write(t.pixels[y * t.width + x], &mut out[at..at + bpp]);
                    }
                }
                mem.kernel_write(base, &out)?;
            }
            t.dirty = false;
        }
        if let Some(d) = self.depth.as_mut().filter(|d| d.dirty) {
            if let Some(base) = phys_to_virt(d.addr) {
                let bytes = match (d.bits, d.stencil) {
                    (16, _) => 2,
                    (_, false) => 3,
                    _ => 4,
                };
                let mut out = vec![0u8; d.width * d.height * bytes];
                for y in 0..d.height {
                    for x in 0..d.width {
                        let at = tiled_offset(x, y, d.width, bytes);
                        let z = d.depth[y * d.width + x];
                        match bytes {
                            2 => out[at..at + 2].copy_from_slice(&((z >> 8) as u16).to_le_bytes()),
                            3 => out[at..at + 3].copy_from_slice(&z.to_le_bytes()[..3]),
                            _ => {
                                let v = z | (u32::from(d.stencil_data[y * d.width + x]) << 24);
                                out[at..at + 4].copy_from_slice(&v.to_le_bytes());
                            }
                        }
                    }
                }
                mem.kernel_write(base, &out)?;
            }
            d.dirty = false;
        }
        Ok(())
    }

    fn write_register(
        &mut self,
        mem: &mut AddressSpace,
        id: u32,
        value: u32,
        mask: u32,
    ) -> Result<()> {
        let id = id as usize & (REG_COUNT - 1);
        let old = self.regs[id];
        let mut v = old;
        for b in 0..4 {
            if mask & (1 << b) != 0 {
                v = (v & !(0xFF << (8 * b))) | (value & (0xFF << (8 * b)));
            }
        }
        self.regs[id] = v;
        match id {
            // Colour/depth buffer geometry changes: write back and drop cached targets.
            0x116 | 0x117 | 0x11C | 0x11D | 0x11E => {
                self.flush(mem)?;
                self.target = None;
                self.depth = None;
            }
            0x80..=0x9E => self.textures.clear(),
            0x2B0 => self.vs.bool_uniforms = v as u16,
            0x2B1..=0x2B4 => {
                self.vs.int_uniforms[id - 0x2B1] =
                    [v as u8, (v >> 8) as u8, (v >> 16) as u8, (v >> 24) as u8];
            }
            0x2BA => self.vs.entry = (v & 0xFFFF) as usize,
            0x2C0 => {
                self.float_index = (v & 0xFF) as usize;
                self.float_f32 = v >> 31 != 0;
                self.float_words.clear();
            }
            0x2C1..=0x2C8 => self.uniform_word(value),
            0x2CB => self.code_index = (v & 0x1FF) as usize,
            0x2CC..=0x2D3 => {
                if self.code_index < self.vs.code.len() {
                    self.vs.code[self.code_index] = value;
                }
                self.code_index += 1;
            }
            0x2D5 => self.desc_index = (v & 0x7F) as usize,
            0x2D6..=0x2DD => {
                if self.desc_index < self.vs.desc.len() {
                    self.vs.desc[self.desc_index] = value;
                }
                self.desc_index += 1;
            }
            0x232 => {
                self.fixed_index = (v & 0xF) as usize;
                self.fixed_words.clear();
            }
            0x233..=0x235 => {
                self.fixed_words.push(value);
                if self.fixed_words.len() == 3 {
                    let w = std::mem::take(&mut self.fixed_words);
                    let comps = unpack_f24x4(&w);
                    if self.fixed_index < 12 {
                        self.fixed[self.fixed_index] = comps;
                    }
                    self.fixed_index += 1;
                }
            }
            0x22E => self.draw(mem, false)?,
            0x22F => self.draw(mem, true)?,
            _ => {}
        }
        Ok(())
    }

    fn uniform_word(&mut self, value: u32) {
        self.float_words.push(value);
        let need = if self.float_f32 { 4 } else { 3 };
        if self.float_words.len() == need {
            let w = std::mem::take(&mut self.float_words);
            let comps = if self.float_f32 {
                // Words arrive as w, z, y, x.
                [
                    f32::from_bits(w[3]),
                    f32::from_bits(w[2]),
                    f32::from_bits(w[1]),
                    f32::from_bits(w[0]),
                ]
            } else {
                unpack_f24x4(&w)
            };
            if self.float_index < crate::shader::FLOAT_UNIFORMS {
                self.vs.float_uniforms[self.float_index] = comps;
            }
            self.float_index += 1;
        }
    }

    fn load_target(&mut self, mem: &AddressSpace) -> bool {
        if self.target.is_some() {
            return true;
        }
        let (width, height) = dim(self.regs[0x11E]);
        let fmt = match (self.regs[0x117] >> 16) & 7 {
            0 => PixelFormat::Rgba8,
            1 => PixelFormat::Rgb8,
            2 => PixelFormat::Rgb5a1,
            3 => PixelFormat::Rgb565,
            4 => PixelFormat::Rgba4,
            _ => return false,
        };
        let addr = self.regs[0x11D] << 3;
        let Some(base) = phys_to_virt(addr) else {
            return false;
        };
        if width == 0 || height == 0 || width % 8 != 0 || height % 8 != 0 {
            return false;
        }
        let bpp = fmt.bytes();
        let Ok(raw) = mem.read_bytes(base, width * height * bpp) else {
            return false;
        };
        let mut pixels = vec![[0u8; 4]; width * height];
        for y in 0..height {
            for x in 0..width {
                let at = tiled_offset(x, y, width, bpp);
                pixels[y * width + x] = fmt.read(&raw[at..at + bpp]);
            }
        }
        self.target = Some(Target {
            addr,
            width,
            height,
            format: fmt,
            pixels,
            dirty: false,
        });
        true
    }

    fn load_depth(&mut self, mem: &AddressSpace) {
        if self.depth.is_some() {
            return;
        }
        let (width, height) = dim(self.regs[0x11E]);
        let (bits, stencil, bytes) = match self.regs[0x116] & 3 {
            0 => (16, false, 2),
            2 => (24, false, 3),
            3 => (24, true, 4),
            _ => return,
        };
        let addr = self.regs[0x11C] << 3;
        let Some(base) = phys_to_virt(addr) else {
            return;
        };
        let Ok(raw) = mem.read_bytes(base, width * height * bytes) else {
            return;
        };
        let mut depth = vec![0u32; width * height];
        let mut st = vec![0u8; width * height];
        for y in 0..height {
            for x in 0..width {
                let at = tiled_offset(x, y, width, bytes);
                let i = y * width + x;
                match bytes {
                    2 => depth[i] = u32::from(u16::from_le_bytes([raw[at], raw[at + 1]])) << 8,
                    3 => depth[i] = u32::from_le_bytes([raw[at], raw[at + 1], raw[at + 2], 0]),
                    _ => {
                        let v =
                            u32::from_le_bytes([raw[at], raw[at + 1], raw[at + 2], raw[at + 3]]);
                        depth[i] = v & 0xFF_FFFF;
                        st[i] = (v >> 24) as u8;
                    }
                }
            }
        }
        self.depth = Some(DepthTarget {
            addr,
            bits,
            stencil,
            width,
            height,
            depth,
            stencil_data: st,
            dirty: false,
        });
    }

    fn texture(&mut self, mem: &AddressSpace, unit: usize) -> Option<(Texture, Sampler)> {
        let (dim_r, param_r, addr_r, type_r, border_r) = match unit {
            0 => (0x82, 0x83, 0x85, 0x8E, 0x81),
            1 => (0x92, 0x93, 0x95, 0x96, 0x91),
            _ => (0x9A, 0x9B, 0x9D, 0x9E, 0x99),
        };
        let (height, width) = (
            (self.regs[dim_r] & 0x7FF) as usize,
            ((self.regs[dim_r] >> 16) & 0x7FF) as usize,
        );
        let param = self.regs[param_r];
        let format = TextureFormat::from_id(self.regs[type_r] & 0xF)?;
        let phys = (self.regs[addr_r] & 0x0FFF_FFFF) << 3;
        let sampler = Sampler {
            wrap_s: Wrap::from_id((param >> 12) & 7),
            wrap_t: Wrap::from_id((param >> 8) & 7),
            linear: param & 2 != 0,
            border: self.regs[border_r].to_le_bytes(),
        };
        let key = (phys, width, height, self.regs[type_r] & 0xF);
        if let Some(t) = self.textures.get(&key) {
            return Some((t.clone(), sampler));
        }
        let base = phys_to_virt(phys)?;
        if width == 0 || height == 0 {
            return None;
        }
        let data = mem.read_bytes(base, format.byte_size(width, height)).ok()?;
        let t = Texture {
            format,
            width,
            height,
            data,
        };
        self.textures.insert(key, t.clone());
        Some((t, sampler))
    }

    fn draw(&mut self, mem: &mut AddressSpace, indexed: bool) -> Result<()> {
        self.stats.draws += 1;
        if !self.load_target(mem) {
            self.stats.skipped += 1;
            self.note("draw skipped: unusable colour buffer".to_string());
            return Ok(());
        }
        self.load_depth(mem);
        let count = self.regs[0x228] as usize;
        let first = self.regs[0x22A] as usize;
        let base = (self.regs[0x200] & 0x0FFF_FFFF) << 3;
        let indices: Vec<usize> = if indexed {
            let cfg = self.regs[0x227];
            let Some(at) = phys_to_virt(base + (cfg & 0x0FFF_FFFF)) else {
                self.stats.skipped += 1;
                return Ok(());
            };
            let wide = cfg >> 31 != 0;
            let Ok(raw) = mem.read_bytes(at, count * if wide { 2 } else { 1 }) else {
                self.stats.skipped += 1;
                return Ok(());
            };
            (0..count)
                .map(|i| {
                    if wide {
                        usize::from(u16::from_le_bytes([raw[2 * i], raw[2 * i + 1]]))
                    } else {
                        usize::from(raw[i])
                    }
                })
                .collect()
        } else {
            (first..first + count).collect()
        };
        // Vertex shader per unique vertex.
        let mut cache: HashMap<usize, Vertex> = HashMap::new();
        let mut verts = Vec::with_capacity(indices.len());
        for &ix in &indices {
            let v = if let Some(v) = cache.get(&ix) {
                *v
            } else {
                let v = self.shade_vertex(mem, ix);
                cache.insert(ix, v);
                v
            };
            verts.push(v);
        }
        let mode = (self.regs[0x25E] >> 8) & 3;
        let mut tris: Vec<[Vertex; 3]> = Vec::new();
        match mode {
            1 => {
                for i in 2..verts.len() {
                    tris.push(if i % 2 == 0 {
                        [verts[i - 2], verts[i - 1], verts[i]]
                    } else {
                        [verts[i - 1], verts[i - 2], verts[i]]
                    });
                }
            }
            2 => {
                for i in 2..verts.len() {
                    tris.push([verts[0], verts[i - 1], verts[i]]);
                }
            }
            _ => {
                for c in verts.as_chunks::<3>().0 {
                    tris.push([c[0], c[1], c[2]]);
                }
            }
        }
        let units = self.texture_units(mem);
        if self.trace {
            let r = &self.regs;
            let msg = format!(
                "draw #{} {} verts mode {} indexed {} target {}x{} fmt {} regs {:#x} {:#x} {:#x} {:#x} {:#x} vp {:#x}/{:#x} off {:#x} scissor {:#x} {:#x} {:#x} cull {} depth {:#x} units {:?} blend {:#x}/{:#x}",
                self.stats.draws,
                indices.len(),
                mode,
                indexed,
                dim(r[0x11E]).0,
                dim(r[0x11E]).1,
                (r[0x117] >> 16) & 7,
                r[0x11E],
                r[0x11C],
                r[0x11D],
                r[0x116],
                r[0x117],
                r[0x41],
                r[0x43],
                r[0x68],
                r[0x65],
                r[0x66],
                r[0x67],
                r[0x40] & 3,
                r[0x107],
                units
                    .iter()
                    .map(|u| u.as_ref().map(|u| (u.0.width, u.0.height, u.0.format)))
                    .collect::<Vec<_>>(),
                r[0x100],
                r[0x101]
            );
            self.note(msg);
        }
        let before = (self.stats.triangles, self.stats.fragments);
        for t in &tris {
            self.draw_triangle(t, &units);
        }
        if self.trace {
            let n = self.stats.triangles - before.0;
            let f = self.stats.fragments - before.1;
            let mut lo = [f32::MAX; 2];
            let mut hi = [f32::MIN; 2];
            for t in &tris {
                for v in t {
                    if v.pos[3] > 0.0 {
                        for k in 0..2 {
                            let p = v.pos[k] / v.pos[3];
                            lo[k] = lo[k].min(p);
                            hi[k] = hi[k].max(p);
                        }
                    }
                }
            }
            self.note(format!(
                "  -> {} tris raster, {} fragments, ndc x {:.2}..{:.2} y {:.2}..{:.2}",
                n, f, lo[0], hi[0], lo[1], hi[1]
            ));
        }
        Ok(())
    }

    fn texture_units(&mut self, mem: &AddressSpace) -> [Option<(Texture, Sampler)>; 3] {
        let cfg = self.regs[0x80];
        [0, 1, 2].map(|u| {
            if cfg & (1 << u) != 0 {
                self.texture(mem, u)
            } else {
                None
            }
        })
    }

    /// Fetches the attributes of vertex `index` from the attribute buffers, runs the vertex
    /// shader, and maps its outputs through the output map.
    fn shade_vertex(&mut self, mem: &AddressSpace, index: usize) -> Vertex {
        let base = (self.regs[0x200] & 0x0FFF_FFFF) << 3;
        let fmt_low = u64::from(self.regs[0x201]);
        let fmt_high = u64::from(self.regs[0x202]);
        let formats = fmt_low | (fmt_high << 32);
        let fixed_mask = (self.regs[0x202] >> 16) & 0xFFF;
        let perm = u64::from(self.regs[0x2BB]) | (u64::from(self.regs[0x2BC]) << 32);
        let mut regs = Registers::default();
        // Fixed attributes first, then buffer-sourced ones overwrite.
        for a in 0..12usize {
            if fixed_mask & (1 << a) != 0 {
                let reg = ((perm >> (4 * a)) & 0xF) as usize;
                regs.input[reg] = self.fixed[a];
            }
        }
        for b in 0..12usize {
            let off = self.regs[0x203 + 3 * b];
            let c1 = self.regs[0x204 + 3 * b];
            let c2 = self.regs[0x205 + 3 * b];
            let n = (c2 >> 28) as usize;
            let stride = ((c2 >> 16) & 0xFF) as usize;
            if n == 0 {
                continue;
            }
            let comps = u64::from(c1) | (u64::from(c2 & 0xFFFF) << 32);
            let mut at = base + off + (index * stride) as u32;
            for k in 0..n {
                let id = ((comps >> (4 * k)) & 0xF) as usize;
                if id >= 12 {
                    at += 4 * (id as u32 - 11);
                    continue;
                }
                let f = (formats >> (4 * id)) & 0xF;
                let (ty, cnt) = ((f & 3) as u32, (f >> 2 & 3) as usize + 1);
                let size = [1usize, 1, 2, 4][ty as usize];
                let mut value = [0.0, 0.0, 0.0, 1.0];
                if let Some(va) = phys_to_virt(at)
                    && let Ok(raw) = mem.read_bytes(va, size * cnt)
                {
                    for (c, v) in value.iter_mut().enumerate().take(cnt) {
                        let r = &raw[c * size..(c + 1) * size];
                        *v = match ty {
                            0 => f32::from(r[0] as i8),
                            1 => f32::from(r[0]),
                            2 => f32::from(i16::from_le_bytes([r[0], r[1]])),
                            _ => f32::from_bits(u32::from_le_bytes([r[0], r[1], r[2], r[3]])),
                        };
                    }
                }
                if fixed_mask & (1 << id) == 0 {
                    let reg = ((perm >> (4 * id)) & 0xF) as usize;
                    regs.input[reg] = value;
                }
                at += (size * cnt) as u32;
            }
        }
        self.vs.run(&mut regs);
        // Output map: which semantic each output register component carries.
        let mut v = Vertex::default();
        v.attr[0..4].copy_from_slice(&[1.0; 4]);
        for o in 0..7usize {
            let word = self.regs[0x50 + o];
            for c in 0..4 {
                let sem = (word >> (8 * c)) & 0x1F;
                let val = regs.output[o][c];
                match sem {
                    0..=3 => v.pos[sem as usize] = val,
                    8..=11 => v.attr[(sem - 8) as usize] = val,
                    0xC => v.attr[4] = val,
                    0xD => v.attr[5] = val,
                    0x10 => v.attr[6] = val,
                    0xE => v.attr[7] = val,
                    0xF => v.attr[8] = val,
                    0x16 => v.attr[9] = val,
                    0x17 => v.attr[10] = val,
                    _ => {}
                }
            }
        }
        v
    }

    fn draw_triangle(&mut self, tri: &[Vertex; 3], units: &[Option<(Texture, Sampler)>; 3]) {
        // Clip against the near (z <= 0) and far (z >= -w) planes in homogeneous space.
        let mut poly: Vec<Vertex> = tri.to_vec();
        for plane in 0..2 {
            poly = clip(&poly, plane);
            if poly.len() < 3 {
                return;
            }
        }
        for i in 1..poly.len() - 1 {
            self.stats.triangles += 1;
            self.raster(&[poly[0], poly[i], poly[i + 1]], units);
        }
    }

    fn raster(&mut self, tri: &[Vertex; 3], units: &[Option<(Texture, Sampler)>; 3]) {
        let half_w = f24_to_f32(self.regs[0x41] & 0xFF_FFFF);
        let half_h = f24_to_f32(self.regs[0x43] & 0xFF_FFFF);
        let _ = f31_to_f32;
        let vp = self.regs[0x68];
        let vp_x = (((vp & 0x3FF) as i32) << 22 >> 22) as f32;
        let vp_y = ((((vp >> 16) & 0x3FF) as i32) << 22 >> 22) as f32;
        let transform = self.regs[0x4C] & 1 != 0;
        let scale = f24_to_f32(self.regs[0x4D] & 0xFF_FFFF);
        let offset = f24_to_f32(self.regs[0x4E] & 0xFF_FFFF);
        let w_buffer = self.regs[0x6D] & 1 == 0;
        // Screen-space positions.
        let mut s = [[0.0f32; 3]; 3];
        let mut inv_w = [0.0f32; 3];
        for (i, v) in tri.iter().enumerate() {
            let w = v.pos[3];
            if w <= 0.0 {
                return;
            }
            inv_w[i] = 1.0 / w;
            let (nx, ny, nz) = (v.pos[0] / w, v.pos[1] / w, v.pos[2] / w);
            let mut depth = if transform { scale * nz + offset } else { -nz };
            if w_buffer {
                depth *= w;
            }
            s[i] = [
                vp_x + half_w * (nx + 1.0),
                vp_y + half_h * (ny + 1.0),
                depth,
            ];
        }
        let area =
            (s[1][0] - s[0][0]) * (s[2][1] - s[0][1]) - (s[2][0] - s[0][0]) * (s[1][1] - s[0][1]);
        if area == 0.0 {
            return;
        }
        match self.regs[0x40] & 3 {
            1 if area > 0.0 => return,
            2 if area < 0.0 => return,
            _ => {}
        }
        let (tw, th) = match &self.target {
            Some(t) => (t.width as i32, t.height as i32),
            None => return,
        };
        let min_x = (s.iter().map(|p| p[0]).fold(f32::MAX, f32::min).floor() as i32).max(0);
        let max_x = (s.iter().map(|p| p[0]).fold(f32::MIN, f32::max).ceil() as i32).min(tw - 1);
        let min_y = (s.iter().map(|p| p[1]).fold(f32::MAX, f32::min).floor() as i32).max(0);
        let max_y = (s.iter().map(|p| p[1]).fold(f32::MIN, f32::max).ceil() as i32).min(th - 1);
        let (mut sx0, mut sy0, mut sx1, mut sy1) = (0, 0, tw, th);
        if self.regs[0x65] & 3 == 3 {
            let (pos, end) = (self.regs[0x66], self.regs[0x67]);
            sx0 = (pos & 0x3FF) as i32;
            sy0 = ((pos >> 16) & 0x3FF) as i32;
            sx1 = ((end & 0x3FF) + 1) as i32;
            sy1 = (((end >> 16) & 0x3FF) + 1) as i32;
        }
        for y in min_y.max(sy0)..=max_y.min(sy1 - 1) {
            for x in min_x.max(sx0)..=max_x.min(sx1 - 1) {
                let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                let w0 = ((s[1][0] - px) * (s[2][1] - py) - (s[2][0] - px) * (s[1][1] - py)) / area;
                let w1 = ((s[2][0] - px) * (s[0][1] - py) - (s[0][0] - px) * (s[2][1] - py)) / area;
                let w2 = 1.0 - w0 - w1;
                if w0 < 0.0 || w1 < 0.0 || w2 < 0.0 {
                    continue;
                }
                let depth = w0 * s[0][2] + w1 * s[1][2] + w2 * s[2][2];
                // Perspective-correct attributes.
                let (b0, b1, b2) = (w0 * inv_w[0], w1 * inv_w[1], w2 * inv_w[2]);
                let norm = b0 + b1 + b2;
                let mut attr = [0.0f32; 11];
                for (k, a) in attr.iter_mut().enumerate() {
                    *a = (b0 * tri[0].attr[k] + b1 * tri[1].attr[k] + b2 * tri[2].attr[k]) / norm;
                }
                // Window y counts from the bottom; memory row 0 is the top of the render target, so
                // a viewport that is shorter than the target ends up in its last rows.
                self.fragment(x as usize, (th - 1 - y) as usize, depth, &attr, units);
            }
        }
    }
}

fn unpack_f24x4(w: &[u32]) -> [f32; 4] {
    // Three words hold four 24-bit floats, most significant first: w, z, y, x.
    let (a, b, c) = (w[0], w[1], w[2]);
    let wv = a >> 8;
    let z = ((a & 0xFF) << 16) | (b >> 16);
    let y = ((b & 0xFFFF) << 8) | (c >> 24);
    let x = c & 0xFF_FFFF;
    [f24_to_f32(x), f24_to_f32(y), f24_to_f32(z), f24_to_f32(wv)]
}

/// Clips a polygon against one homogeneous plane: 0 = near (z <= 0), 1 = far (z >= -w).
fn clip(poly: &[Vertex], plane: usize) -> Vec<Vertex> {
    let dist = |v: &Vertex| {
        if plane == 0 {
            -v.pos[2]
        } else {
            v.pos[2] + v.pos[3]
        }
    };
    let mut out = Vec::with_capacity(poly.len() + 1);
    for i in 0..poly.len() {
        let (a, b) = (poly[i], poly[(i + 1) % poly.len()]);
        let (da, db) = (dist(&a), dist(&b));
        if da >= 0.0 {
            out.push(a);
        }
        if (da >= 0.0) != (db >= 0.0) {
            let t = da / (da - db);
            let mut v = Vertex::default();
            for k in 0..4 {
                v.pos[k] = a.pos[k] + (b.pos[k] - a.pos[k]) * t;
            }
            for k in 0..11 {
                v.attr[k] = a.attr[k] + (b.attr[k] - a.attr[k]) * t;
            }
            out.push(v);
        }
    }
    out
}

fn compare(func: u32, a: u32, b: u32) -> bool {
    match func {
        0 => false,
        1 => true,
        2 => a == b,
        3 => a != b,
        4 => a < b,
        5 => a <= b,
        6 => a > b,
        _ => a >= b,
    }
}

fn clamp01(v: f32) -> f32 {
    v.clamp(0.0, 1.0)
}

fn unpack_color(c: u32) -> [f32; 4] {
    [
        (c & 0xFF) as f32 / 255.0,
        ((c >> 8) & 0xFF) as f32 / 255.0,
        ((c >> 16) & 0xFF) as f32 / 255.0,
        (c >> 24) as f32 / 255.0,
    ]
}

impl Pica {
    /// Runs the fragment pipeline for pixel `(x, y)` with interpolated `attr`.
    fn fragment(
        &mut self,
        x: usize,
        y: usize,
        depth: f32,
        attr: &[f32; 11],
        units: &[Option<(Texture, Sampler)>; 3],
    ) {
        let primary = [
            clamp01(attr[0]),
            clamp01(attr[1]),
            clamp01(attr[2]),
            clamp01(attr[3]),
        ];
        let cfg = self.regs[0x80];
        let tex2_uses_tc1 = cfg & (1 << 13) != 0;
        let coords = [
            (attr[4], attr[5]),
            (attr[7], attr[8]),
            if tex2_uses_tc1 {
                (attr[7], attr[8])
            } else {
                (attr[9], attr[10])
            },
        ];
        let mut tex = [[0.0f32; 4]; 4];
        for (i, unit) in units.iter().enumerate() {
            if let Some((t, s)) = unit {
                tex[i] = t.sample(s, coords[i].0, coords[i].1);
            }
        }
        let color = self.texenv(primary, &tex);

        // Alpha test.
        let a8 = (clamp01(color[3]) * 255.0 + 0.5) as u32;
        let at = self.regs[0x104];
        if at & 1 != 0 && !compare((at >> 4) & 7, a8, (at >> 8) & 0xFF) {
            return;
        }
        // Depth test.
        let dm = self.regs[0x107];
        let d24 = (clamp01(depth) * 16_777_215.0) as u32;
        let depth_enabled = dm & 1 != 0;
        let mut write_depth = false;
        if let Some(d) = self.depth.as_mut() {
            let i = y * d.width + x;
            if depth_enabled {
                if !compare((dm >> 4) & 7, d24, d.depth[i]) {
                    return;
                }
                write_depth = dm & (1 << 12) != 0 && self.regs[0x115] != 0;
            }
            if write_depth {
                d.depth[i] = d24;
                d.dirty = true;
            }
        }
        // Colour write with blending.
        if self.regs[0x113] & 0xF == 0 {
            return;
        }
        let mask = (dm >> 8) & 0xF;
        let blend = (self.regs[0x100] >> 8) & 1 != 0;
        let func = self.regs[0x101];
        let blend_color = unpack_color(self.regs[0x103]);
        let Some(t) = self.target.as_mut() else {
            return;
        };
        let dst = t.pixels[y * t.width + x].map(|c| f32::from(c) / 255.0);
        let src = color.map(clamp01);
        let out = if blend {
            let factor = |f: u32, rgb: bool| -> [f32; 3] {
                let a = |v: f32| [v; 3];
                match f {
                    0 => a(0.0),
                    1 => a(1.0),
                    2 => [src[0], src[1], src[2]],
                    3 => [1.0 - src[0], 1.0 - src[1], 1.0 - src[2]],
                    4 => [dst[0], dst[1], dst[2]],
                    5 => [1.0 - dst[0], 1.0 - dst[1], 1.0 - dst[2]],
                    6 => a(src[3]),
                    7 => a(1.0 - src[3]),
                    8 => a(dst[3]),
                    9 => a(1.0 - dst[3]),
                    10 => [blend_color[0], blend_color[1], blend_color[2]],
                    11 => [
                        1.0 - blend_color[0],
                        1.0 - blend_color[1],
                        1.0 - blend_color[2],
                    ],
                    12 => a(blend_color[3]),
                    13 => a(1.0 - blend_color[3]),
                    14 => a(if rgb { src[3].min(1.0 - dst[3]) } else { 1.0 }),
                    _ => a(1.0),
                }
            };
            let eq = |e: u32, s: f32, d: f32, sf: f32, df: f32| match e {
                1 => s * sf - d * df,
                2 => d * df - s * sf,
                3 => s.min(d),
                4 => s.max(d),
                _ => s * sf + d * df,
            };
            let (re, ae) = (func & 7, (func >> 8) & 7);
            let (rs, rd) = (
                factor((func >> 16) & 0xF, true),
                factor((func >> 20) & 0xF, true),
            );
            let (as_, ad) = (
                factor((func >> 24) & 0xF, false),
                factor((func >> 28) & 0xF, false),
            );
            [
                eq(re, src[0], dst[0], rs[0], rd[0]),
                eq(re, src[1], dst[1], rs[1], rd[1]),
                eq(re, src[2], dst[2], rs[2], rd[2]),
                eq(ae, src[3], dst[3], as_[0], ad[0]),
            ]
        } else {
            src
        };
        let px = &mut t.pixels[y * t.width + x];
        for c in 0..4 {
            if mask & (1 << c) != 0 {
                px[c] = (clamp01(out[c]) * 255.0 + 0.5) as u8;
            }
        }
        t.dirty = true;
        self.stats.fragments += 1;
    }

    /// The six texture combiner stages.
    fn texenv(&self, primary: [f32; 4], tex: &[[f32; 4]; 4]) -> [f32; 4] {
        let mut previous = [0.0f32; 4];
        let mut buffer = unpack_color(self.regs[0xFD]);
        let update = self.regs[0xE0];
        for stage in 0..6usize {
            let b = if stage < 4 {
                0xC0 + 8 * stage
            } else {
                0xF0 + 8 * (stage - 4)
            };
            let (source, operand, combiner, constant, scale) = (
                self.regs[b],
                self.regs[b + 1],
                self.regs[b + 2],
                unpack_color(self.regs[b + 3]),
                self.regs[b + 4],
            );
            let fetch = |id: u32| -> [f32; 4] {
                match id {
                    0 | 1 => primary,
                    2 => [0.0; 4],
                    3..=6 => tex[(id - 3) as usize],
                    13 => buffer,
                    14 => constant,
                    15 => {
                        if stage == 0 {
                            tex[0]
                        } else {
                            previous
                        }
                    }
                    _ => [0.0; 4],
                }
            };
            let rgb_op = |v: [f32; 4], op: u32| -> [f32; 3] {
                let one = |x: f32| 1.0 - x;
                match op {
                    0 => [v[0], v[1], v[2]],
                    1 => [one(v[0]), one(v[1]), one(v[2])],
                    2 => [v[3]; 3],
                    3 => [one(v[3]); 3],
                    4 => [v[0]; 3],
                    5 => [one(v[0]); 3],
                    8 => [v[1]; 3],
                    9 => [one(v[1]); 3],
                    12 => [v[2]; 3],
                    13 => [one(v[2]); 3],
                    _ => [v[0], v[1], v[2]],
                }
            };
            let alpha_op = |v: [f32; 4], op: u32| -> f32 {
                match op {
                    0 => v[3],
                    1 => 1.0 - v[3],
                    2 => v[0],
                    3 => 1.0 - v[0],
                    4 => v[1],
                    5 => 1.0 - v[1],
                    6 => v[2],
                    7 => 1.0 - v[2],
                    _ => v[3],
                }
            };
            let rgb: Vec<[f32; 3]> = (0..3)
                .map(|i| rgb_op(fetch((source >> (4 * i)) & 0xF), (operand >> (4 * i)) & 0xF))
                .collect();
            let al: Vec<f32> = (0..3)
                .map(|i| {
                    alpha_op(
                        fetch((source >> (16 + 4 * i)) & 0xF),
                        (operand >> (12 + 4 * i)) & 7,
                    )
                })
                .collect();
            let combine_rgb = combiner & 0xF;
            let combine_a = (combiner >> 16) & 0xF;
            let mut out = [0.0f32; 4];
            let mut dot3 = None;
            if (6..=7).contains(&combine_rgb) {
                let d = 4.0
                    * ((rgb[0][0] - 0.5) * (rgb[1][0] - 0.5)
                        + (rgb[0][1] - 0.5) * (rgb[1][1] - 0.5)
                        + (rgb[0][2] - 0.5) * (rgb[1][2] - 0.5));
                dot3 = Some(clamp01(d));
            }
            for c in 0..3 {
                out[c] = match (combine_rgb, dot3) {
                    (6 | 7, Some(d)) => d,
                    _ => combine(combine_rgb, rgb[0][c], rgb[1][c], rgb[2][c]),
                };
            }
            out[3] = match (combine_a, combine_rgb, dot3) {
                (_, 7, Some(d)) => d,
                _ => combine(combine_a, al[0], al[1], al[2]),
            };
            let rs = [1.0, 2.0, 4.0, 1.0][(scale & 3) as usize];
            let as_ = [1.0, 2.0, 4.0, 1.0][((scale >> 16) & 3) as usize];
            for c in 0..3 {
                out[c] = clamp01(clamp01(out[c]) * rs);
            }
            out[3] = clamp01(clamp01(out[3]) * as_);
            // The "previous buffer" holds the output of the stage before one whose update bit is set.
            if stage < 5 {
                let next = stage + 1;
                if (1..=4).contains(&next) {
                    if update & (1 << (7 + next)) != 0 {
                        buffer[..3].copy_from_slice(&out[..3]);
                    }
                    if update & (1 << (11 + next)) != 0 {
                        buffer[3] = out[3];
                    }
                }
            }
            previous = out;
        }
        previous
    }
}

/// One scalar combiner function on three inputs.
fn combine(func: u32, a0: f32, a1: f32, a2: f32) -> f32 {
    match func {
        0 => a0,
        1 => a0 * a1,
        2 => a0 + a1,
        3 => a0 + a1 - 0.5,
        4 => a0 * a2 + a1 * (1.0 - a2),
        5 => a0 - a1,
        8 => a0 * a1 + a2,
        9 => (a0 + a1) * a2,
        _ => a0,
    }
}
