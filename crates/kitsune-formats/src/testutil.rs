//! Synthetic fixture builders. They write only what our parsers read; the bytes are not real
//! game data and contain no copyrighted content.

use crate::smdh::SMDH_SIZE;

fn put_u16(b: &mut [u8], o: usize, v: u16) {
    b[o..o + 2].copy_from_slice(&v.to_le_bytes());
}
fn put_u32(b: &mut [u8], o: usize, v: u32) {
    b[o..o + 4].copy_from_slice(&v.to_le_bytes());
}
fn put_u64(b: &mut [u8], o: usize, v: u64) {
    b[o..o + 8].copy_from_slice(&v.to_le_bytes());
}
fn align(n: usize, a: usize) -> usize {
    n.div_ceil(a) * a
}

/// Builds an ExeFS from `(name, bytes)` files (at most 10, names at most 8 bytes).
pub fn build_exefs(files: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let mut out = vec![0u8; 0x200];
    for (i, (name, data)) in files.iter().enumerate() {
        let e = i * 16;
        out[e..e + name.len()].copy_from_slice(name.as_bytes());
        let file_off = (out.len() - 0x200) as u32;
        put_u32(&mut out, e + 8, file_off);
        put_u32(&mut out, e + 12, data.len() as u32);
        out.extend_from_slice(data);
        out.resize(align(out.len(), 0x200), 0);
    }
    out
}

/// Builds an SMDH with an English title.
pub fn build_smdh(title: &str, long: &str, publisher: &str, region_lock: u32) -> Vec<u8> {
    let mut b = vec![0u8; SMDH_SIZE];
    b[0..4].copy_from_slice(b"SMDH");
    let o = 0x8 + 0x200; // English
    for (base, text, max) in [
        (o, title, 0x40),
        (o + 0x80, long, 0x80),
        (o + 0x180, publisher, 0x40),
    ] {
        for (i, u) in text.encode_utf16().take(max).enumerate() {
            put_u16(&mut b, base + i * 2, u);
        }
    }
    put_u32(&mut b, 0x2018, region_lock);
    b
}

/// Options for [`build_ncch`].
pub struct NcchSpec {
    /// Program ID.
    pub program_id: u64,
    /// Product code (at most 16 bytes).
    pub product_code: &'static str,
    /// ExeFS files.
    pub files: Vec<(&'static str, Vec<u8>)>,
    /// When true the no-crypto flag is left unset.
    pub encrypted: bool,
    /// RomFS files as `(path, bytes)`; empty means no RomFS.
    pub romfs: Vec<(&'static str, Vec<u8>)>,
}

impl Default for NcchSpec {
    fn default() -> Self {
        Self {
            program_id: 0x0004_0000_0012_3400,
            product_code: "CTR-P-TEST",
            files: vec![
                (".code", vec![0xAB; 0x300]),
                (
                    "icon",
                    build_smdh(
                        "Test Game",
                        "A synthetic test game",
                        "Kitsu3DS",
                        0x7FFF_FFFF,
                    ),
                ),
            ],
            encrypted: false,
            romfs: Vec::new(),
        }
    }
}

/// Builds a synthetic NCCH.
pub fn build_ncch(spec: &NcchSpec) -> Vec<u8> {
    let exefs = build_exefs(&spec.files);
    let exefs_off = 0x600usize;
    let romfs = if spec.romfs.is_empty() {
        Vec::new()
    } else {
        build_romfs(&spec.romfs)
    };
    let romfs_off = exefs_off + exefs.len();
    let total = romfs_off + romfs.len();
    let mut b = vec![0u8; total];
    b[0x100..0x104].copy_from_slice(b"NCCH");
    put_u32(&mut b, 0x104, (total / 0x200) as u32);
    put_u64(&mut b, 0x108, spec.program_id);
    put_u16(&mut b, 0x112, 2);
    put_u64(&mut b, 0x118, spec.program_id);
    b[0x150..0x150 + spec.product_code.len()].copy_from_slice(spec.product_code.as_bytes());
    put_u32(&mut b, 0x180, 0x400);
    b[0x188 + 5] = 2;
    b[0x188 + 7] = if spec.encrypted { 0 } else { 0x04 };
    put_u32(&mut b, 0x1A0, (exefs_off / 0x200) as u32);
    put_u32(&mut b, 0x1A4, (exefs.len() / 0x200) as u32);
    // Extended header at 0x200.
    let x = 0x200;
    b[x..x + 4].copy_from_slice(b"TEST");
    for (o, addr, size) in [
        (0x10, 0x0010_0000u32, 0x800u32),
        (0x20, 0x0010_1000, 0x100),
        (0x30, 0x0010_2000, 0x10),
    ] {
        put_u32(&mut b, x + o, addr);
        put_u32(&mut b, x + o + 4, 1);
        put_u32(&mut b, x + o + 8, size);
    }
    put_u32(&mut b, x + 0x1C, 0x4000);
    put_u32(&mut b, x + 0x3C, 0x1000);
    put_u64(&mut b, x + 0x1C0, 0x8_0000);
    b[exefs_off..romfs_off].copy_from_slice(&exefs);
    if !romfs.is_empty() {
        put_u32(&mut b, 0x1B0, (romfs_off / 0x200) as u32);
        put_u32(&mut b, 0x1B4, (romfs.len() / 0x200) as u32);
        b[romfs_off..].copy_from_slice(&romfs);
    }
    b
}

fn utf16_padded(name: &str) -> Vec<u8> {
    let mut v: Vec<u8> = name.encode_utf16().flat_map(u16::to_le_bytes).collect();
    v.resize(align(v.len(), 4), 0);
    v
}

/// Builds a RomFS (IVFC header + level 3) from `(path, bytes)` files. Paths use `/` and may
/// contain directories. Hash levels are not generated.
pub fn build_romfs(files: &[(&str, Vec<u8>)]) -> Vec<u8> {
    const NONE: u32 = 0xFFFF_FFFF;
    // Directory names in creation order; index 0 is the root.
    let mut dirs: Vec<(String, usize)> = vec![(String::new(), 0)];
    let mut entries: Vec<(usize, String, &Vec<u8>)> = Vec::new();
    for (path, data) in files {
        let mut parent = 0usize;
        let parts: Vec<&str> = path.split('/').collect();
        for d in &parts[..parts.len() - 1] {
            parent = match dirs
                .iter()
                .position(|(n, p)| n == d && *p == parent && parent != usize::MAX)
            {
                Some(i) if i != 0 => i,
                _ => {
                    dirs.push(((*d).to_string(), parent));
                    dirs.len() - 1
                }
            };
        }
        entries.push((parent, parts[parts.len() - 1].to_string(), data));
    }
    // Offsets of each metadata entry.
    let mut dir_off = Vec::new();
    let mut o = 0u32;
    for (n, _) in &dirs {
        dir_off.push(o);
        o += 0x18 + utf16_padded(n).len() as u32;
    }
    let dir_table_len = o;
    let mut file_off = Vec::new();
    o = 0;
    for (_, n, _) in &entries {
        file_off.push(o);
        o += 0x20 + utf16_padded(n).len() as u32;
    }
    let file_table_len = o;

    let mut dir_tab = vec![0u8; dir_table_len as usize];
    for (i, (n, parent)) in dirs.iter().enumerate() {
        let e = dir_off[i] as usize;
        let sibling = (i + 1..dirs.len())
            .find(|&j| dirs[j].1 == *parent && j != 0)
            .map_or(NONE, |j| dir_off[j]);
        let child = (1..dirs.len())
            .find(|&j| dirs[j].1 == i)
            .map_or(NONE, |j| dir_off[j]);
        let first_file = entries
            .iter()
            .position(|(p, _, _)| *p == i)
            .map_or(NONE, |j| file_off[j]);
        put_u32(&mut dir_tab, e, dir_off[*parent]);
        put_u32(&mut dir_tab, e + 4, if i == 0 { NONE } else { sibling });
        put_u32(&mut dir_tab, e + 8, child);
        put_u32(&mut dir_tab, e + 12, first_file);
        put_u32(&mut dir_tab, e + 16, NONE);
        let name = utf16_padded(n);
        put_u32(&mut dir_tab, e + 20, n.encode_utf16().count() as u32 * 2);
        dir_tab[e + 24..e + 24 + name.len()].copy_from_slice(&name);
    }
    let mut file_tab = vec![0u8; file_table_len as usize];
    let mut data = Vec::new();
    for (i, (parent, n, bytes)) in entries.iter().enumerate() {
        let e = file_off[i] as usize;
        let sibling = (i + 1..entries.len())
            .find(|&j| entries[j].0 == *parent)
            .map_or(NONE, |j| file_off[j]);
        put_u32(&mut file_tab, e, dir_off[*parent]);
        put_u32(&mut file_tab, e + 4, sibling);
        put_u64(&mut file_tab, e + 8, data.len() as u64);
        put_u64(&mut file_tab, e + 16, bytes.len() as u64);
        put_u32(&mut file_tab, e + 24, NONE);
        let name = utf16_padded(n);
        put_u32(&mut file_tab, e + 28, n.encode_utf16().count() as u32 * 2);
        file_tab[e + 32..e + 32 + name.len()].copy_from_slice(&name);
        data.extend_from_slice(bytes);
        data.resize(align(data.len(), 0x10), 0);
    }

    // Level 3: header, directory hash, directory table, file hash, file table, data.
    let mut l3 = vec![0u8; 0x28];
    let dir_hash = l3.len() as u32;
    l3.extend_from_slice(&NONE.to_le_bytes());
    let dir_meta = l3.len() as u32;
    l3.extend_from_slice(&dir_tab);
    let file_hash = l3.len() as u32;
    l3.extend_from_slice(&NONE.to_le_bytes());
    let file_meta = l3.len() as u32;
    l3.extend_from_slice(&file_tab);
    let data_off = align(l3.len(), 0x10) as u32;
    l3.resize(data_off as usize, 0);
    l3.extend_from_slice(&data);
    for (i, v) in [
        0x28,
        dir_hash,
        4,
        dir_meta,
        dir_table_len,
        file_hash,
        4,
        file_meta,
        file_table_len,
        data_off,
    ]
    .into_iter()
    .enumerate()
    {
        put_u32(&mut l3, i * 4, v);
    }

    let mut out = vec![0u8; 0x1000];
    out[0..4].copy_from_slice(b"IVFC");
    put_u32(&mut out, 4, 0x1_0000);
    put_u32(&mut out, 8, 0x40);
    put_u64(&mut out, 0x3C, 0x2000); // logical offset: ignored by the parser, as on real dumps
    put_u64(&mut out, 0x44, l3.len() as u64);
    put_u32(&mut out, 0x4C, 12);
    put_u32(&mut out, 0x54, 0x5C);
    out.extend_from_slice(&l3);
    out.resize(align(out.len(), 0x200), 0);
    out
}

/// Builds a minimal valid backwards-LZ stream of `plain[prefix..]`, with `plain[..prefix]` stored
/// raw. Test-only greedy encoder; the output decompresses back to `plain`.
pub fn compress_blz(plain: &[u8], prefix: usize) -> Vec<u8> {
    let n = plain.len();
    // Ops are produced from the end of the data towards the start.
    let mut ops: Vec<Vec<u8>> = Vec::new();
    let mut flags: Vec<bool> = Vec::new();
    let mut dst = n;
    while dst > prefix {
        let mut best = (0usize, 0usize);
        for disp in 3..=0x1002usize {
            let mut len = 0;
            while len < 18
                && dst - len > prefix
                && dst - 1 - len + disp < n
                && plain[dst - 1 - len] == plain[dst - 1 - len + disp]
            {
                len += 1;
            }
            if len > best.0 {
                best = (len, disp);
            }
        }
        if best.0 >= 3 {
            let v = (((best.0 - 3) as u16) << 12) | (best.1 - 3) as u16;
            ops.push(vec![(v >> 8) as u8, v as u8]);
            flags.push(true);
            dst -= best.0;
        } else {
            ops.push(vec![plain[dst - 1]]);
            flags.push(false);
            dst -= 1;
        }
    }
    let mut read_order: Vec<u8> = Vec::new();
    for (chunk_ops, chunk_flags) in ops.chunks(8).zip(flags.chunks(8)) {
        let mut f = 0u8;
        for (i, &is_match) in chunk_flags.iter().enumerate() {
            if is_match {
                f |= 0x80 >> i;
            }
        }
        read_order.push(f);
        for op in chunk_ops {
            read_order.extend_from_slice(op);
        }
    }
    read_order.reverse();
    let mut out = plain[..prefix].to_vec();
    out.extend_from_slice(&read_order);
    let comp_len = read_order.len() + 8;
    let total = out.len() + 8;
    out.extend_from_slice(&(comp_len as u32 | (8u32 << 24)).to_le_bytes());
    out.extend_from_slice(&((n - total) as u32).to_le_bytes());
    out
}

/// Wraps an NCCH as partition 0 of a synthetic NCSD.
pub fn build_ncsd(ncch: &[u8]) -> Vec<u8> {
    let part_off = 0x4000usize;
    let total = align(part_off + ncch.len(), 0x200);
    let mut b = vec![0u8; total];
    b[0x100..0x104].copy_from_slice(b"NCSD");
    put_u32(&mut b, 0x104, (total / 0x200) as u32);
    put_u64(&mut b, 0x108, 0x1234);
    put_u32(&mut b, 0x120, (part_off / 0x200) as u32);
    put_u32(&mut b, 0x124, (align(ncch.len(), 0x200) / 0x200) as u32);
    b[part_off..part_off + ncch.len()].copy_from_slice(ncch);
    b
}
