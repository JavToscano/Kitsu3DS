//! Looks through a game's files for graphics command lists that set up materials, and says
//! what it found: `material_scan <dump.3ds>`. A development aid.

use kitsune_formats::garc::{Garc, is_garc};
use kitsune_formats::ncch::Ncch;
use kitsune_formats::ncsd::Ncsd;
use kitsune_formats::{ReadAt, SeekSource, lz11};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
struct Found {
    blobs: usize,
    packed: usize,
    bytes: usize,
    lists: usize,
    /// Distinct values of the combiner registers of a list (0xC0..=0xFD) with 0x104.
    combiners: BTreeSet<Vec<u32>>,
    first: BTreeMap<u32, usize>,
    regs: BTreeMap<u32, usize>,
    shaders: BTreeSet<Vec<u8>>,
    /// For the registers named on the command line, how often each value is written.
    values: BTreeMap<u32, BTreeMap<u32, usize>>,
}

fn word(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

/// The size of the command at `at` and the register it starts at, if it looks like one.
fn command(b: &[u8], at: usize) -> Option<(usize, u32, usize)> {
    if at + 8 > b.len() {
        return None;
    }
    let h = word(b, at + 4);
    let (reg, mask, extra) = (h & 0xFFFF, h >> 16 & 0xF, (h >> 20 & 0xFF) as usize);
    if reg >= 0x300 || h >> 28 & 7 != 0 || mask == 0 || (reg == 0 && extra == 0) {
        return None;
    }
    let size = (8 + 4 * extra + 7) & !7;
    (at + size <= b.len()).then_some((size, reg, extra))
}

fn scan(b: &[u8], found: &mut Found) {
    found.blobs += 1;
    found.bytes += b.len();
    let mut at = 0;
    while let Some(i) = b[at..].windows(4).position(|w| w == b"DVLB") {
        let end = (at + i + 0x4000).min(b.len());
        found.shaders.insert(b[at + i..end].to_vec());
        at += i + 4;
    }
    let mut at = 0;
    while at + 8 <= b.len() {
        let mut end = at;
        let mut regs: BTreeMap<u32, u32> = BTreeMap::new();
        let mut n = 0;
        while let Some((size, reg, extra)) = command(b, end) {
            let h = word(b, end + 4);
            let consecutive = h >> 31 != 0;
            regs.entry(reg).or_insert(word(b, end));
            for k in 0..extra {
                let r = if consecutive { reg + 1 + k as u32 } else { reg };
                regs.entry(r).or_insert(word(b, end + 8 + 4 * k));
            }
            end += size;
            n += 1;
        }
        if n >= 3 {
            for (r, v) in &regs {
                if let Some(values) = found.values.get_mut(r) {
                    *values.entry(*v).or_default() += 1;
                }
            }
        }
        if n >= 6 && regs.contains_key(&0xC0) && regs.contains_key(&0xC8) {
            found.lists += 1;
            let key: Vec<u32> = (0xC0..=0xFD)
                .chain([0x104])
                .map(|r| regs.get(&r).copied().unwrap_or(0))
                .collect();
            *found.first.entry(regs[&0xC0]).or_default() += 1;
            for r in regs.keys() {
                *found.regs.entry(*r).or_default() += 1;
            }
            found.combiners.insert(key);
            at = end;
        } else {
            at += 4;
        }
    }
}

fn look(b: &[u8], depth: usize, found: &mut Found) {
    if is_garc(b)
        && let Ok(garc) = Garc::parse(b)
    {
        for r in garc.files {
            look(&b[r], depth + 1, found);
        }
        return;
    }
    if depth < 4
        && lz11::announced_size(b).is_some_and(|n| n >= b.len() / 2 && n <= b.len() * 64)
        && let Ok(plain) = lz11::decompress(b)
    {
        found.packed += 1;
        look(&plain, depth + 1, found);
        return;
    }
    scan(b, found);
}

fn main() {
    let path = std::env::args()
        .nth(1)
        .expect("usage: material_scan <dump>");
    let src = SeekSource::new(std::fs::File::open(path).expect("cannot open dump"))
        .expect("cannot measure dump");
    let ncsd = Ncsd::parse(&src).expect("not an NCSD image");
    let ncch =
        Ncch::parse(&src, ncsd.partition(0).expect("no partition 0").offset).expect("bad NCCH");
    let romfs = ncch.romfs(&src).expect("no readable RomFS");
    let mut found = Found::default();
    for r in std::env::args().skip(2) {
        let r = u32::from_str_radix(&r, 16).expect("a register in hexadecimal");
        found.values.insert(r, BTreeMap::new());
    }
    for f in &romfs.files {
        let mut data = vec![0u8; f.size as usize];
        src.read_at(f.offset, &mut data)
            .expect("cannot read a file");
        look(&data, 0, &mut found);
    }
    println!(
        "{} files, {} pieces ({} unpacked), {} MB looked through",
        romfs.files.len(),
        found.blobs,
        found.packed,
        found.bytes >> 20
    );
    println!(
        "{} material lists, {} distinct combiner set-ups, {} distinct vertex shader binaries",
        found.lists,
        found.combiners.len(),
        found.shaders.len()
    );
    for (r, values) in &found.values {
        let mut values: Vec<(&u32, &usize)> = values.iter().collect();
        values.sort_by_key(|(_, n)| std::cmp::Reverse(**n));
        let values: Vec<String> = values
            .iter()
            .take(40)
            .map(|(v, n)| format!("{v:#x}:{n}"))
            .collect();
        println!(
            "{r:#x} ({} values): {}",
            found.values[r].len(),
            values.join(" ")
        );
    }
    let first: Vec<String> = found
        .first
        .iter()
        .map(|(v, n)| format!("{v:#010x}:{n}"))
        .collect();
    println!("first stage: {}", first.join(" "));
    let regs: Vec<String> = found
        .regs
        .iter()
        .map(|(v, n)| format!("{v:#x}:{n}"))
        .collect();
    println!("registers: {}", regs.join(" "));
}
