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
        }
    }
}

/// Builds a synthetic NCCH.
pub fn build_ncch(spec: &NcchSpec) -> Vec<u8> {
    let exefs = build_exefs(&spec.files);
    let exefs_off = 0x600usize;
    let total = exefs_off + exefs.len();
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
    b[exefs_off..].copy_from_slice(&exefs);
    b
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
