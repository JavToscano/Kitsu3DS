//! `ldr:ro`, the dynamic-module loader: CRS (the static module's symbol table) and CRO modules.
//!
//! Command headers and the "map address" convention follow 3dbrew's "RO Services" page; module
//! structure and relocation formulas follow its "CRO0" page. The pages do not give the IPC
//! parameter layouts, so those were inferred and are checked against what the target actually
//! sends (anything that does not fit is refused and reported).
//!
//! In-process model: the loader's address aliasing is a *copy*. A module image is copied from the
//! caller's buffer to the "map address" the caller computed, relocated there, and the caller then
//! uses the alias addresses. Writes the caller makes to its original buffer afterwards are not
//! reflected in the alias.

use kitsune_errors::Result;
use kitsune_formats::cro::{CroHeader, Segment, c_string, segment_type, segments, split_tag};
use kitsune_kernel::{HleService, IpcRequest, IpcResponse, ResultCode, ServiceContext};
use kitsune_memory::{AddressSpace, Memory, Perm};

mod cmd {
    pub const INITIALIZE: u16 = 0x0001;
    pub const LOAD_CRR: u16 = 0x0002;
    pub const UNLOAD_CRR: u16 = 0x0003;
    pub const LOAD_CRO: u16 = 0x0004;
    pub const UNLOAD_CRO: u16 = 0x0005;
    pub const LINK_CRO: u16 = 0x0006;
    pub const UNLINK_CRO: u16 = 0x0007;
    pub const SHUTDOWN: u16 = 0x0008;
    pub const LOAD_CRO_NEW: u16 = 0x0009;
}

/// Address is misaligned (documented).
const ERR_MISALIGNED: ResultCode = ResultCode(0xD901_2FF1);
/// Service is already initialised (documented).
const ERR_ALREADY_INITIALIZED: ResultCode = ResultCode(0xE0A1_2FF9);
/// Relocation target is out of branch range (documented).
const ERR_RANGE: ResultCode = ResultCode(0xD901_2C23);
/// Unknown relocation type (documented).
const ERR_BAD_RELOCATION: ResultCode = ResultCode(0xD901_2C22);
/// The module image is malformed or does not fit its buffers. The pages list no value for this,
/// so the number is an **assumed placeholder**.
const ERR_INVALID_MODULE: ResultCode = ResultCode(0xD901_2C01);
/// The service has not been initialised. **Assumed placeholder** (no documented value).
const ERR_NOT_INITIALIZED: ResultCode = ResultCode(0xD901_2C02);
/// Module already loaded / not found. **Assumed placeholder** (no documented value).
const ERR_MODULE_STATE: ResultCode = ResultCode(0xD901_2C03);

const PAGE: u32 = 0x1000;
/// Lowest address of the region the loader maps modules into.
const MAP_LOW: u32 = 0x0010_0000;
/// End of that region.
const MAP_HIGH: u32 = 0x0400_0000;

#[derive(Debug, Clone, Copy)]
struct Reloc {
    tag: u32,
    kind: u8,
    last: bool,
    segment: u8,
    addend: u32,
}

#[derive(Debug, Clone)]
struct ImportModule {
    name: String,
    indexed: std::ops::Range<usize>,
    anonymous: std::ops::Range<usize>,
}

#[derive(Debug, Clone)]
struct Module {
    name: String,
    base: u32,
    size: u32,
    is_crs: bool,
    segment_base: Vec<u32>,
    exports: Vec<(String, u32)>,
    indexed_exports: Vec<u32>,
    import_modules: Vec<ImportModule>,
    /// (name, first relocation index)
    named_imports: Vec<(String, usize)>,
    /// (export index, first relocation index)
    indexed_imports: Vec<(u32, usize)>,
    /// (segment tag in the exporting module, first relocation index)
    anonymous_imports: Vec<(u32, usize)>,
    import_relocs: Vec<Reloc>,
    internal_relocs: Vec<Reloc>,
    on_unresolved: Option<u32>,
    named_done: Vec<bool>,
    indexed_done: Vec<bool>,
    anonymous_done: Vec<bool>,
    /// Name of the module that satisfied each import (same order as the `*_done` vectors).
    named_src: Vec<Option<String>>,
    indexed_src: Vec<Option<String>>,
    anonymous_src: Vec<Option<String>>,
    linked: bool,
    /// Address ranges mapped for this module.
    ranges: Vec<(u32, u32)>,
}

fn align_up(v: u32) -> u32 {
    v.wrapping_add(PAGE - 1) & !(PAGE - 1)
}

/// The whole pages that hold `size` bytes at `base`: (first page, length in bytes). A segment
/// need not start on a page boundary, so its last byte can be one page further than its size
/// alone suggests.
fn page_span(base: u32, size: u32) -> (u32, u32) {
    let start = base & !(PAGE - 1);
    (start, align_up(base + size) - start)
}

fn rd(file: &[u8], at: u32) -> u32 {
    let at = at as usize;
    file.get(at..at + 4)
        .map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn put(img: &mut [u8], at: u32, v: u32) {
    let at = at as usize;
    if let Some(b) = img.get_mut(at..at + 4) {
        b.copy_from_slice(&v.to_le_bytes());
    }
}

/// Reads a relocation list element.
fn read_reloc(file: &[u8], at: u32) -> Reloc {
    Reloc {
        tag: rd(file, at),
        kind: file.get(at as usize + 4).copied().unwrap_or(0),
        last: file.get(at as usize + 5).copied().unwrap_or(0) != 0,
        segment: file.get(at as usize + 5).copied().unwrap_or(0),
        addend: rd(file, at + 8),
    }
}

impl Module {
    fn tag_address(&self, tag: u32) -> Option<u32> {
        if tag == u32::MAX {
            return None;
        }
        let (segment, offset) = split_tag(tag);
        self.segment_base
            .get(segment as usize)
            .map(|b| b.wrapping_add(offset))
    }

    fn export_address(&self, name: &str) -> Option<u32> {
        self.exports
            .iter()
            .find(|(n, _)| n == name)
            .and_then(|(_, tag)| self.tag_address(*tag))
    }

    /// Parses `file` (the image as read from disk) for a module mapped at `base`, with its data
    /// and bss segments placed at `data_address` and `bss_address`. Returns the module and the
    /// image with every offset turned into an address.
    fn parse(
        file: &[u8],
        base: u32,
        data_address: u32,
        bss_address: u32,
        is_crs: bool,
    ) -> std::result::Result<(Self, Vec<u8>, Vec<Segment>), ResultCode> {
        let header = CroHeader::parse(file).map_err(|_| ERR_INVALID_MODULE)?;
        let segs = segments(file, &header);
        let segment_base: Vec<u32> = segs
            .iter()
            .map(|s| match s.kind {
                _ if is_crs => s.offset,
                segment_type::DATA => data_address,
                segment_type::BSS => bss_address,
                _ => base.wrapping_add(s.offset),
            })
            .collect();
        let name = c_string(file, header.module_name.0).unwrap_or_default();
        let mut m = Module {
            name,
            base,
            size: header.file_size,
            is_crs,
            segment_base,
            exports: Vec::new(),
            indexed_exports: Vec::new(),
            import_modules: Vec::new(),
            named_imports: Vec::new(),
            indexed_imports: Vec::new(),
            anonymous_imports: Vec::new(),
            import_relocs: Vec::new(),
            internal_relocs: Vec::new(),
            on_unresolved: None,
            named_done: Vec::new(),
            indexed_done: Vec::new(),
            anonymous_done: Vec::new(),
            named_src: Vec::new(),
            indexed_src: Vec::new(),
            anonymous_src: Vec::new(),
            linked: false,
            ranges: Vec::new(),
        };
        let text = |off: u32| c_string(file, off).unwrap_or_default();
        for i in 0..header.named_exports.count {
            let at = header.named_exports.entry(i).ok_or(ERR_INVALID_MODULE)?;
            m.exports.push((text(rd(file, at)), rd(file, at + 4)));
        }
        for i in 0..header.indexed_exports.count {
            let at = header.indexed_exports.entry(i).ok_or(ERR_INVALID_MODULE)?;
            m.indexed_exports.push(rd(file, at));
        }
        let first = |t: &kitsune_formats::cro::Table, off: u32| {
            (off.wrapping_sub(t.offset) / t.entry_size) as usize
        };
        for i in 0..header.named_imports.count {
            let at = header.named_imports.entry(i).ok_or(ERR_INVALID_MODULE)?;
            m.named_imports.push((
                text(rd(file, at)),
                first(&header.import_relocations, rd(file, at + 4)),
            ));
        }
        for i in 0..header.indexed_imports.count {
            let at = header.indexed_imports.entry(i).ok_or(ERR_INVALID_MODULE)?;
            m.indexed_imports.push((
                rd(file, at),
                first(&header.import_relocations, rd(file, at + 4)),
            ));
        }
        for i in 0..header.anonymous_imports.count {
            let at = header
                .anonymous_imports
                .entry(i)
                .ok_or(ERR_INVALID_MODULE)?;
            m.anonymous_imports.push((
                rd(file, at),
                first(&header.import_relocations, rd(file, at + 4)),
            ));
        }
        for i in 0..header.import_modules.count {
            let at = header.import_modules.entry(i).ok_or(ERR_INVALID_MODULE)?;
            let (ioff, inum, aoff, anum) = (
                rd(file, at + 4),
                rd(file, at + 8) as usize,
                rd(file, at + 12),
                rd(file, at + 16) as usize,
            );
            let i0 = first(&header.indexed_imports, ioff);
            let a0 = first(&header.anonymous_imports, aoff);
            if i0 + inum > m.indexed_imports.len() || a0 + anum > m.anonymous_imports.len() {
                return Err(ERR_INVALID_MODULE);
            }
            m.import_modules.push(ImportModule {
                name: text(rd(file, at)),
                indexed: i0..i0 + inum,
                anonymous: a0..a0 + anum,
            });
        }
        for i in 0..header.import_relocations.count {
            let at = header
                .import_relocations
                .entry(i)
                .ok_or(ERR_INVALID_MODULE)?;
            m.import_relocs.push(read_reloc(file, at));
        }
        for i in 0..header.internal_relocations.count {
            let at = header
                .internal_relocations
                .entry(i)
                .ok_or(ERR_INVALID_MODULE)?;
            m.internal_relocs.push(read_reloc(file, at));
        }
        m.on_unresolved = m.tag_address(header.on_unresolved);
        m.named_done = vec![false; m.named_imports.len()];
        m.indexed_done = vec![false; m.indexed_imports.len()];
        m.anonymous_done = vec![false; m.anonymous_imports.len()];
        m.named_src = vec![None; m.named_imports.len()];
        m.indexed_src = vec![None; m.indexed_imports.len()];
        m.anonymous_src = vec![None; m.anonymous_imports.len()];

        // The image software sees: every offset becomes an address, tags become addresses.
        let mut img = file[..header.file_size as usize].to_vec();
        let add = |img: &mut Vec<u8>, at: u32| {
            let v = rd(img, at);
            if v != 0 {
                put(img, at, v.wrapping_add(base));
            }
        };
        for field in [
            0x84, 0xB0, 0xB8, 0xC0, 0xC8, 0xD0, 0xD8, 0xE0, 0xE8, 0xF0, 0xF8, 0x100, 0x108, 0x110,
            0x118, 0x120, 0x128, 0x130,
        ] {
            add(&mut img, field);
        }
        // The control object and the OnLoad / OnExit / OnUnresolved fields stay segment tags:
        // software decodes them itself through the (rebased) segment table.
        for (i, s) in m.segment_base.iter().enumerate() {
            if let Some(at) = header.segments.entry(i as u32) {
                put(&mut img, at, *s);
            }
        }
        for i in 0..header.named_exports.count {
            let at = header.named_exports.entry(i).ok_or(ERR_INVALID_MODULE)?;
            put(&mut img, at, rd(file, at).wrapping_add(base));
            if let Some(addr) = m.tag_address(rd(file, at + 4)) {
                put(&mut img, at + 4, addr);
            }
        }
        for i in 0..header.indexed_exports.count {
            let at = header.indexed_exports.entry(i).ok_or(ERR_INVALID_MODULE)?;
            if let Some(addr) = m.tag_address(rd(file, at)) {
                put(&mut img, at, addr);
            }
        }
        for i in 0..header.import_modules.count {
            let at = header.import_modules.entry(i).ok_or(ERR_INVALID_MODULE)?;
            for k in [0, 4, 12] {
                add(&mut img, at + k);
            }
        }
        for i in 0..header.named_imports.count {
            let at = header.named_imports.entry(i).ok_or(ERR_INVALID_MODULE)?;
            add(&mut img, at);
            add(&mut img, at + 4);
        }
        for t in [&header.indexed_imports, &header.anonymous_imports] {
            for i in 0..t.count {
                let at = t.entry(i).ok_or(ERR_INVALID_MODULE)?;
                add(&mut img, at + 4);
            }
        }
        Ok((m, img, segs))
    }
}

/// Computes the word a relocation writes at `out` (see the formulas on 3dbrew's CRO0 page).
/// `base` is the address of the symbol (or of the referred segment), `current` the word now at
/// `out`.
fn relocation_value(
    kind: u8,
    addend: u32,
    base: u32,
    out: u32,
    current: u32,
) -> std::result::Result<Option<u32>, ResultCode> {
    let branch = out.wrapping_sub(base) as i32;
    let mut offset = base.wrapping_add(addend).wrapping_sub(out);
    Ok(match kind {
        0 => None,
        2 | 38 => Some(base.wrapping_add(addend)),
        3 => Some(offset),
        10 => {
            if branch >= 0x40_0000 || branch <= -0x40_0000 {
                return Err(ERR_RANGE);
            }
            if base & 1 != 0 {
                Some((((offset >> 12) | 0xF000) << 16) | ((offset << 4) >> 5) | 0xF800)
            } else {
                if offset & 2 != 0 {
                    offset = offset.wrapping_add(2);
                }
                Some((((offset >> 12) | 0xF000) << 16) | ((offset << 4) >> 5) | 0xE800)
            }
        }
        28 => {
            if branch >= 0x200_0000 || branch <= -0x200_0000 {
                return Err(ERR_RANGE);
            }
            if base & 1 != 0 {
                Some(((offset << 23) & 0x0100_0000) | ((offset << 6) >> 8) | 0xFA00_0000)
            } else {
                Some(0xEB00_0000 | ((offset << 6) >> 8))
            }
        }
        29 => {
            if branch >= 0x200_0000 || branch <= -0x200_0000 || base & 1 != 0 {
                return Err(ERR_RANGE);
            }
            Some((current & 0xFF00_0000) | ((offset << 6) >> 8))
        }
        42 => Some(addend.wrapping_add((base << 1) >> 1).wrapping_sub(out)),
        _ => return Err(ERR_BAD_RELOCATION),
    })
}

fn write_relocation(
    mem: &mut AddressSpace,
    reloc: &Reloc,
    out: u32,
    base: u32,
) -> std::result::Result<(), ResultCode> {
    let current = mem.read_u32(out).unwrap_or(0);
    if let Some(v) = relocation_value(reloc.kind, reloc.addend, base, out, current)? {
        mem.kernel_write(out, &v.to_le_bytes())
            .map_err(|_| ERR_INVALID_MODULE)?;
    }
    Ok(())
}

/// The module loader service.
#[derive(Debug, Default)]
pub struct Ro {
    /// The CRS plus every loaded CRO, in load order (the CRS is first once initialised).
    modules: Vec<Module>,
    initialized: bool,
    /// Messages produced while linking, flushed to the log by the next command.
    pending_log: Vec<String>,
    /// Distance between a heap address and its alias address, learned from `Initialize`
    /// (3dbrew: addresses at or above 0x08000000 are shifted by a constant).
    map_delta: u32,
}

impl Ro {
    /// Service name.
    pub const NAME: &'static str = "ldr:ro";

    /// Creates the service.
    pub fn new() -> Self {
        Self::default()
    }

    /// Applies the relocation list of `modules[importer]` starting at `start`, with symbol
    /// address `symbol`.
    fn apply_list(
        &self,
        mem: &mut AddressSpace,
        importer: usize,
        start: usize,
        symbol: u32,
    ) -> std::result::Result<(), ResultCode> {
        let m = &self.modules[importer];
        let mut i = start;
        while let Some(r) = m.import_relocs.get(i) {
            let out = m.tag_address(r.tag).ok_or(ERR_INVALID_MODULE)?;
            write_relocation(mem, r, out, symbol)?;
            if r.last {
                break;
            }
            i += 1;
        }
        Ok(())
    }

    /// Points every import other modules resolved against `modules[idx]` back at the static
    /// module's OnUnresolved handler, and marks `modules[idx]` unlinked.
    fn unlink(
        &mut self,
        mem: &mut AddressSpace,
        idx: usize,
    ) -> std::result::Result<(), ResultCode> {
        let name = self.modules[idx].name.clone();
        let handler = self
            .modules
            .iter()
            .find_map(|m| m.is_crs.then_some(m.on_unresolved).flatten());
        for other in 0..self.modules.len() {
            if other == idx {
                continue;
            }
            for k in 0..self.modules[other].named_imports.len() {
                if self.modules[other].named_src[k].as_deref() == Some(&name) {
                    let start = self.modules[other].named_imports[k].1;
                    if let Some(h) = handler {
                        self.apply_list(mem, other, start, h)?;
                    }
                    self.modules[other].named_done[k] = false;
                    self.modules[other].named_src[k] = None;
                }
            }
            for k in 0..self.modules[other].indexed_imports.len() {
                if self.modules[other].indexed_src[k].as_deref() == Some(&name) {
                    let start = self.modules[other].indexed_imports[k].1;
                    if let Some(h) = handler {
                        self.apply_list(mem, other, start, h)?;
                    }
                    self.modules[other].indexed_done[k] = false;
                    self.modules[other].indexed_src[k] = None;
                }
            }
            for k in 0..self.modules[other].anonymous_imports.len() {
                if self.modules[other].anonymous_src[k].as_deref() == Some(&name) {
                    let start = self.modules[other].anonymous_imports[k].1;
                    if let Some(h) = handler {
                        self.apply_list(mem, other, start, h)?;
                    }
                    self.modules[other].anonymous_done[k] = false;
                    self.modules[other].anonymous_src[k] = None;
                }
            }
        }
        self.modules[idx].linked = false;
        Ok(())
    }

    fn find(&self, name: &str) -> Option<usize> {
        self.modules.iter().position(|m| m.name == name)
    }

    /// Resolves what `modules[idx]` imports from already-loaded modules, and what loaded modules
    /// import from `modules[idx]`.
    fn link(&mut self, mem: &mut AddressSpace, idx: usize) -> std::result::Result<(), ResultCode> {
        let unresolved = self
            .modules
            .iter()
            .find_map(|m| m.is_crs.then_some(m.on_unresolved).flatten());
        // 1. this module's imports.
        let imports = self.modules[idx].import_modules.clone();
        for im in &imports {
            let Some(target) = self.find(&im.name) else {
                continue;
            };
            for k in im.indexed.clone() {
                let (index, start) = self.modules[idx].indexed_imports[k];
                let tag = self.modules[target].indexed_exports.get(index as usize);
                if let Some(addr) = tag.and_then(|t| self.modules[target].tag_address(*t)) {
                    self.apply_list(mem, idx, start, addr)?;
                    self.modules[idx].indexed_done[k] = true;
                    self.modules[idx].indexed_src[k] = Some(self.modules[target].name.clone());
                }
            }
            for k in im.anonymous.clone() {
                let (tag, start) = self.modules[idx].anonymous_imports[k];
                if let Some(addr) = self.modules[target].tag_address(tag) {
                    self.apply_list(mem, idx, start, addr)?;
                    self.modules[idx].anonymous_done[k] = true;
                    self.modules[idx].anonymous_src[k] = Some(self.modules[target].name.clone());
                }
            }
        }
        for k in 0..self.modules[idx].named_imports.len() {
            let (name, start) = self.modules[idx].named_imports[k].clone();
            let found = self
                .modules
                .iter()
                .enumerate()
                .filter(|(i, m)| *i != idx && (m.linked || m.is_crs))
                .find_map(|(_, m)| m.export_address(&name).map(|a| (a, m.name.clone())));
            if let Some((addr, provider)) = found {
                self.apply_list(mem, idx, start, addr)?;
                self.modules[idx].named_done[k] = true;
                self.modules[idx].named_src[k] = Some(provider);
            }
        }
        // Anything still unresolved calls the static module's OnUnresolved handler.
        if let Some(handler) = unresolved {
            for k in 0..self.modules[idx].named_imports.len() {
                if !self.modules[idx].named_done[k] {
                    let start = self.modules[idx].named_imports[k].1;
                    self.apply_list(mem, idx, start, handler)?;
                }
            }
        }
        // 2. what already-loaded modules import from this one.
        let name = self.modules[idx].name.clone();
        for other in 0..self.modules.len() {
            if other == idx {
                continue;
            }
            let others_imports = self.modules[other].import_modules.clone();
            for im in others_imports.iter().filter(|im| im.name == name) {
                for k in im.indexed.clone() {
                    let (index, start) = self.modules[other].indexed_imports[k];
                    let tag = self.modules[idx].indexed_exports.get(index as usize);
                    if let Some(addr) = tag.and_then(|t| self.modules[idx].tag_address(*t)) {
                        self.apply_list(mem, other, start, addr)?;
                        self.modules[other].indexed_done[k] = true;
                        self.modules[other].indexed_src[k] = Some(name.clone());
                    }
                }
                for k in im.anonymous.clone() {
                    let (tag, start) = self.modules[other].anonymous_imports[k];
                    if let Some(addr) = self.modules[idx].tag_address(tag) {
                        self.apply_list(mem, other, start, addr)?;
                        self.modules[other].anonymous_done[k] = true;
                        self.modules[other].anonymous_src[k] = Some(name.clone());
                    }
                }
            }
            for k in 0..self.modules[other].named_imports.len() {
                if self.modules[other].named_done[k] {
                    continue;
                }
                let (nm, start) = self.modules[other].named_imports[k].clone();
                if let Some(addr) = self.modules[idx].export_address(&nm) {
                    self.apply_list(mem, other, start, addr)?;
                    self.modules[other].named_done[k] = true;
                    self.modules[other].named_src[k] = Some(name.clone());
                }
            }
        }
        self.modules[idx].linked = true;
        if std::env::var_os("KITSUNE_RO_IMPORTS").is_some() {
            let m = &self.modules[idx];
            let mut names = Vec::new();
            for im in &m.import_modules {
                if let Some(t) = self.find(&im.name) {
                    for k in im.anonymous.clone() {
                        let tag = m.anonymous_imports[k].0;
                        let hit = self.modules[t].exports.iter().find(|(_, tg)| *tg == tag);
                        names.push(match hit {
                            Some((n, _)) => n.clone(),
                            None => format!("{}+{tag:#x}", im.name),
                        });
                    }
                }
            }
            self.pending_log
                .push(format!("\"{}\" imports: {}", m.name, names.join(", ")));
        }
        let m = &self.modules[idx];
        let missing: Vec<&str> = m
            .named_imports
            .iter()
            .zip(&m.named_done)
            .filter(|(_, done)| !**done)
            .map(|((n, _), _)| n.as_str())
            .collect();
        let anon_missing = m.anonymous_done.iter().filter(|d| !**d).count();
        let idx_missing = m.indexed_done.iter().filter(|d| !**d).count();
        if !missing.is_empty() || anon_missing + idx_missing > 0 {
            let shown: Vec<&str> = missing.iter().take(12).copied().collect();
            let line = format!(
                "\"{}\": unresolved after link: {} named {:?}, {} indexed, {} anonymous",
                m.name,
                missing.len(),
                shown,
                idx_missing,
                anon_missing
            );
            self.pending_log.push(line);
        }
        Ok(())
    }

    /// The alias of an address the caller passed: addresses at or above the heap base are shifted
    /// by the constant learned at `Initialize`.
    fn alias(&self, address: u32) -> u32 {
        if address >= 0x0800_0000 {
            address.wrapping_sub(self.map_delta)
        } else {
            address
        }
    }

    /// Maps whatever pages of `[address, address + size)` are not mapped yet (zero-filled,
    /// read/write) and copies `bytes` to `address`. Unlike [`Ro::install`] the range need not be
    /// page-aligned.
    fn place(
        mem: &mut AddressSpace,
        address: u32,
        size: u32,
        bytes: &[u8],
        ranges: &mut Vec<(u32, u32)>,
    ) -> std::result::Result<(), ResultCode> {
        let end = u64::from(address) + u64::from(size.max(bytes.len() as u32));
        if address < MAP_LOW || end > u64::from(MAP_HIGH) {
            return Err(ERR_MISALIGNED);
        }
        let mut page = address & !(PAGE - 1);
        while u64::from(page) < end {
            if mem.query(page).2.is_none() {
                mem.map_zeroed(page, PAGE, Perm::RW)
                    .map_err(|_| ERR_INVALID_MODULE)?;
                ranges.push((page, PAGE));
            }
            page += PAGE;
        }
        mem.kernel_write(address, bytes)
            .map_err(|_| ERR_INVALID_MODULE)
    }

    /// Copies `image` to `address` (mapping the pages if they are not mapped yet).
    fn install(
        mem: &mut AddressSpace,
        address: u32,
        size: u32,
        image: &[u8],
        ranges: &mut Vec<(u32, u32)>,
    ) -> std::result::Result<(), ResultCode> {
        let size = align_up(size.max(image.len() as u32));
        let end = u64::from(address) + u64::from(size);
        if !address.is_multiple_of(PAGE) || address < MAP_LOW || end > u64::from(MAP_HIGH) {
            return Err(ERR_MISALIGNED);
        }
        if mem.query(address).2.is_none() {
            let mut padded = image.to_vec();
            padded.resize(size as usize, 0);
            mem.map_bytes(address, size, &padded, Perm::RW)
                .map_err(|_| ERR_INVALID_MODULE)?;
            ranges.push((address, size));
        } else {
            mem.kernel_write(address, image)
                .map_err(|_| ERR_INVALID_MODULE)?;
        }
        Ok(())
    }

    /// Initialize(crs buffer, size, map address, process handle).
    fn initialize(
        &mut self,
        request: &IpcRequest,
        ctx: &mut ServiceContext<'_>,
    ) -> std::result::Result<IpcResponse, ResultCode> {
        if self.initialized {
            return Err(ERR_ALREADY_INITIALIZED);
        }
        let [buffer, size, address] = request.normal[..] else {
            unreachable!("length checked by the caller")
        };
        if buffer % PAGE != 0 || address % PAGE != 0 || size % PAGE != 0 {
            return Err(ERR_MISALIGNED);
        }
        let file = ctx
            .mem
            .read_bytes(buffer, size as usize)
            .map_err(|_| ERR_INVALID_MODULE)?;
        let (mut module, image, _) = Module::parse(&file, address, 0, 0, true)?;
        Self::install(ctx.mem, address, size, &image, &mut module.ranges)?;
        module.linked = true;
        self.map_delta = if buffer >= 0x0800_0000 {
            buffer.wrapping_sub(address)
        } else {
            0
        };
        ctx.log(
            Self::NAME,
            format!(
                "CRS \"{}\" at {address:#x}: {} exports, {} import modules, {} anonymous imports",
                module.name,
                module.exports.len(),
                module.import_modules.len(),
                module.anonymous_imports.len()
            ),
        );
        self.modules.push(module);
        self.initialized = true;
        Ok(IpcResponse::result(cmd::INITIALIZE, ResultCode::SUCCESS))
    }

    /// LoadCRO(buffer, map address, size, data address, <zero>, data size, bss address, bss size,
    /// auto link, fix level, CRR address, process handle) -> fixed size.
    fn load_cro(
        &mut self,
        request: &IpcRequest,
        ctx: &mut ServiceContext<'_>,
    ) -> std::result::Result<IpcResponse, ResultCode> {
        if !self.initialized {
            return Err(ERR_NOT_INITIALIZED);
        }
        let n = &request.normal;
        let (buffer, address, size) = (n[0], n[1], n[2]);
        let (data_address, data_size, bss_address, bss_size) =
            (self.alias(n[3]), n[5], self.alias(n[6]), n[7]);
        let (auto_link, fix_level) = (n[8] & 0xFF != 0, n[9]);
        ctx.log(
            Self::NAME,
            format!(
                "LoadCRO buffer {buffer:#x} map {address:#x} size {size:#x} data {data_address:#x}+{data_size:#x} bss {bss_address:#x}+{bss_size:#x} link {auto_link} fix {fix_level}"
            ),
        );
        if buffer % PAGE != 0 || address % PAGE != 0 || size % PAGE != 0 {
            return Err(ERR_MISALIGNED);
        }
        let file = ctx
            .mem
            .read_bytes(buffer, size as usize)
            .map_err(|_| ERR_INVALID_MODULE)?;
        let (mut module, mut image, segs) =
            Module::parse(&file, address, data_address, bss_address, false)?;
        if self.find(&module.name).is_some() {
            return Err(ERR_MODULE_STATE);
        }
        if fix_level != 0 {
            image[0x80..0x84].copy_from_slice(b"FIXD");
        }
        Self::install(ctx.mem, address, size, &image, &mut module.ranges)?;
        // .data starts as a copy of the file's data segment; .bss is zeroed.
        for s in segs.iter().filter(|s| s.size != 0) {
            let at = module.segment_base[segs.iter().position(|x| x == s).unwrap_or(0)];
            match s.kind {
                segment_type::DATA => {
                    let from = s.offset as usize;
                    let bytes = file.get(from..from + s.size as usize).unwrap_or(&[]);
                    Self::place(
                        ctx.mem,
                        at,
                        data_size.max(s.size),
                        bytes,
                        &mut module.ranges,
                    )?;
                }
                segment_type::BSS => {
                    Self::place(ctx.mem, at, bss_size.max(s.size), &[], &mut module.ranges)?;
                }
                _ => {}
            }
        }
        // Internal relocations: the module's own pointers.
        for r in &module.internal_relocs {
            let out = module.tag_address(r.tag).ok_or(ERR_INVALID_MODULE)?;
            let base = module
                .segment_base
                .get(r.segment as usize)
                .copied()
                .ok_or(ERR_INVALID_MODULE)?;
            write_relocation(ctx.mem, r, out, base)?;
        }
        // Code is executable and read-only; read-only segments are not writable. Code goes last
        // so a page it shares with the read-only segment stays executable.
        for (kind, perm) in [
            (segment_type::RODATA, Perm::R),
            (segment_type::CODE, Perm::RX),
        ] {
            for (i, s) in segs.iter().enumerate() {
                if s.kind == kind && s.size != 0 {
                    let (start, len) = page_span(module.segment_base[i], s.size);
                    let _ = ctx.mem.protect(start, len, perm);
                }
            }
        }
        let fixed = align_up(module.size);
        let idx = self.modules.len();
        self.modules.push(module);
        if auto_link {
            self.link(ctx.mem, idx)?;
        }
        ctx.log(
            Self::NAME,
            format!("loaded \"{}\" at {address:#x}", self.modules[idx].name),
        );
        Ok(IpcResponse::new(
            cmd::LOAD_CRO,
            &[ResultCode::SUCCESS.0, fixed],
            &[],
        ))
    }
}

impl HleService for Ro {
    fn name(&self) -> &str {
        Self::NAME
    }

    service_state!(modules, initialized, pending_log, map_delta);

    fn dispatch(
        &mut self,
        request: &IpcRequest,
        ctx: &mut ServiceContext<'_>,
    ) -> Result<IpcResponse> {
        let (n, t) = (request.normal.len(), request.translate.len());
        let reply = match request.command_id {
            cmd::INITIALIZE if n == 3 && t == 2 => self.initialize(request, ctx),
            cmd::LOAD_CRR if n == 2 && t == 2 => {
                ctx.log(
                    Self::NAME,
                    format!(
                        "LoadCRR {:x?} (accepted, hashes are not checked)",
                        request.normal
                    ),
                );
                Ok(IpcResponse::result(cmd::LOAD_CRR, ResultCode::SUCCESS))
            }
            cmd::UNLOAD_CRR if n == 1 && t == 2 => {
                Ok(IpcResponse::result(cmd::UNLOAD_CRR, ResultCode::SUCCESS))
            }
            cmd::LOAD_CRO if n == 11 && t == 2 => self.load_cro(request, ctx),
            cmd::LINK_CRO if n == 1 && t == 2 => {
                let address = request.normal[0];
                match self.modules.iter().position(|m| m.base == address) {
                    Some(i) => self
                        .link(ctx.mem, i)
                        .map(|()| IpcResponse::result(cmd::LINK_CRO, ResultCode::SUCCESS)),
                    None => Err(ERR_MODULE_STATE),
                }
            }
            cmd::SHUTDOWN if n == 1 && t == 2 => {
                self.modules.clear();
                self.initialized = false;
                Ok(IpcResponse::result(cmd::SHUTDOWN, ResultCode::SUCCESS))
            }
            // UnlinkCRO(address) and UnloadCRO(address, <zero>, buffer).
            cmd::UNLINK_CRO if n == 1 && t == 2 => {
                match self
                    .modules
                    .iter()
                    .position(|m| m.base == request.normal[0] && !m.is_crs)
                {
                    Some(i) => self
                        .unlink(ctx.mem, i)
                        .map(|()| IpcResponse::result(cmd::UNLINK_CRO, ResultCode::SUCCESS)),
                    None => Err(ERR_MODULE_STATE),
                }
            }
            cmd::UNLOAD_CRO if n == 3 && t == 2 => {
                match self
                    .modules
                    .iter()
                    .position(|m| m.base == request.normal[0] && !m.is_crs)
                {
                    Some(i) => (|| {
                        self.unlink(ctx.mem, i)?;
                        let m = self.modules.remove(i);
                        for (addr, size) in m.ranges {
                            let _ = ctx.mem.unmap(addr, size);
                        }
                        ctx.log(Self::NAME, format!("unloaded \"{}\"", m.name));
                        Ok(IpcResponse::result(cmd::UNLOAD_CRO, ResultCode::SUCCESS))
                    })(),
                    None => Err(ERR_MODULE_STATE),
                }
            }
            cmd::LOAD_CRO_NEW => Ok(ctx.unsupported_command(Self::NAME, request)),
            _ => Ok(ctx.unsupported_command(Self::NAME, request)),
        };
        for line in std::mem::take(&mut self.pending_log) {
            ctx.log(Self::NAME, line);
        }
        Ok(match reply {
            Ok(r) => r,
            Err(code) => {
                ctx.log(
                    Self::NAME,
                    format!("command {:#06x} failed: {code:?}", request.command_id),
                );
                IpcResponse::result(request.command_id, code)
            }
        })
    }
}

kitsune_memory::impl_state!(Reloc {
    tag,
    kind,
    last,
    segment,
    addend
});
kitsune_memory::impl_state!(ImportModule {
    name,
    indexed,
    anonymous
});
kitsune_memory::impl_state!(Module {
    name,
    base,
    size,
    is_crs,
    segment_base,
    exports,
    indexed_exports,
    import_modules,
    named_imports,
    indexed_imports,
    anonymous_imports,
    import_relocs,
    internal_relocs,
    on_unresolved,
    named_done,
    indexed_done,
    anonymous_done,
    named_src,
    indexed_src,
    anonymous_src,
    linked,
    ranges
});

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_segment_that_starts_inside_a_page_spans_to_the_page_of_its_last_byte() {
        assert_eq!(page_span(0x6F_3000, 0x1000), (0x6F_3000, 0x1000));
        assert_eq!(page_span(0x6F_3180, 0x5F00), (0x6F_3000, 0x7000));
        assert_eq!(page_span(0x6F_3180, 0x10), (0x6F_3000, 0x1000));
    }

    #[test]
    fn absolute_and_relative_words() {
        assert_eq!(relocation_value(2, 8, 0x1000, 0x2000, 0), Ok(Some(0x1008)));
        assert_eq!(relocation_value(38, 8, 0x1000, 0x2000, 0), Ok(Some(0x1008)));
        assert_eq!(
            relocation_value(3, 4, 0x1000, 0x2000, 0),
            Ok(Some(0x1004u32.wrapping_sub(0x2000)))
        );
        assert_eq!(relocation_value(0, 4, 0x1000, 0x2000, 7), Ok(None));
    }

    #[test]
    fn arm_call_encodes_a_bl_and_checks_range() {
        // BL to a target 0x100 bytes ahead of the output word (addend folds in the pipeline).
        let v = relocation_value(28, 0x100, 0x0010_0000, 0x0010_0000, 0).unwrap();
        assert_eq!(v, Some(0xEB00_0000 | (0x100 >> 2)));
        // A Thumb target (bit 0 set) becomes BLX with the half-word bit in bit 24.
        let v = relocation_value(28, 0x102, 0x0010_0001, 0x0010_0000, 0)
            .unwrap()
            .unwrap();
        assert_eq!(v >> 25, 0x7D, "BLX immediate form");
        // Beyond +-32 MB is refused.
        assert_eq!(
            relocation_value(28, 0, 0x0010_0000, 0x0310_0000, 0),
            Err(ERR_RANGE)
        );
        // JUMP24 keeps the condition bits of the existing instruction and refuses Thumb targets.
        let v = relocation_value(29, 0x40, 0x0010_0000, 0x0010_0000, 0xEA00_0000).unwrap();
        assert_eq!(v, Some(0xEA00_0000 | (0x40 >> 2)));
        assert_eq!(
            relocation_value(29, 0, 0x0010_0001, 0x0010_0000, 0),
            Err(ERR_RANGE)
        );
    }

    #[test]
    fn unknown_relocation_types_are_refused() {
        assert_eq!(relocation_value(99, 0, 0, 0, 0), Err(ERR_BAD_RELOCATION));
    }

    #[test]
    fn prel31_is_relative_to_the_output_word() {
        assert_eq!(
            relocation_value(42, 0x10, 0x0010_0000, 0x0010_0100, 0),
            Ok(Some(
                0x10u32.wrapping_add(0x0010_0000).wrapping_sub(0x0010_0100)
            ))
        );
    }
}
