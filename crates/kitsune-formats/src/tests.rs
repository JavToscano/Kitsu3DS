use crate::exefs::ExeFs;
use crate::ncch::Ncch;
use crate::ncsd::Ncsd;
use crate::romfs::RomFs;
use crate::smdh::Smdh;
use crate::testutil::*;
use crate::{ErrorKind, ReadAt, SeekSource, detect_format, inspect};
use kitsune_types::GameFormat;

fn cci() -> Vec<u8> {
    build_ncsd(&build_ncch(&NcchSpec::default()))
}

#[test]
fn inspects_synthetic_cci() {
    let data = cci();
    let r = inspect(&data).unwrap();
    assert_eq!(r.metadata.format, GameFormat::Cci);
    assert_eq!(r.metadata.title, "Test Game");
    assert_eq!(r.metadata.publisher.as_deref(), Some("Kitsu3DS"));
    assert_eq!(r.metadata.title_id, Some(0x0004_0000_0012_3400));
    assert_eq!(r.metadata.region.as_deref(), Some("Region free"));
    assert_eq!(r.product_code, "CTR-P-TEST");
    assert_eq!(r.metadata.source_hash.len(), 64);
    assert!(r.metadata.game_id.0.starts_with("0004000000123400-"));
}

#[test]
fn inspects_synthetic_cxi_and_reads_files() {
    let data = build_ncch(&NcchSpec::default());
    assert_eq!(detect_format(&data).unwrap(), GameFormat::Cxi);
    let ncch = Ncch::parse(&data, 0).unwrap();
    let fs = ncch.exefs(&data).unwrap();
    assert_eq!(fs.read_file(&data, ".code").unwrap(), vec![0xAB; 0x300]);
    let ex = ncch.exheader(&data).unwrap();
    assert_eq!(ex.text.address, 0x0010_0000);
    assert_eq!(ex.stack_size, 0x4000);
    assert_eq!(ex.save_data_size, 0x8_0000);
    assert!(!ex.code_compressed);
    let smdh = Smdh::parse(&fs.read_file(&data, "icon").unwrap()).unwrap();
    assert_eq!(smdh.small_icon.len(), 0x480);
    assert_eq!(smdh.large_icon.len(), 0x1200);
}

#[test]
fn hash_is_stable_and_content_dependent() {
    let a = cci();
    let mut b = cci();
    let last = b.len() - 1;
    b[last] ^= 1;
    assert_eq!(
        inspect(&a).unwrap().metadata.source_hash,
        inspect(&a).unwrap().metadata.source_hash
    );
    assert_ne!(
        inspect(&a).unwrap().metadata.source_hash,
        inspect(&b).unwrap().metadata.source_hash
    );
}

#[test]
fn encrypted_content_is_reported_explicitly() {
    let data = build_ncch(&NcchSpec {
        encrypted: true,
        ..NcchSpec::default()
    });
    assert_eq!(
        inspect(&data).unwrap_err().kind(),
        ErrorKind::UnsupportedEncryption
    );
}

#[test]
fn unsupported_and_unknown_formats() {
    assert_eq!(
        inspect(&b"3DSXxxxxxxxx".to_vec()).unwrap_err().kind(),
        ErrorKind::UnsupportedFormat
    );
    assert_eq!(
        inspect(&vec![0u8; 0x400]).unwrap_err().kind(),
        ErrorKind::UnsupportedFormat
    );
    assert_eq!(
        inspect(&vec![1u8; 2]).unwrap_err().kind(),
        ErrorKind::InvalidContainer
    );
}

#[test]
fn rejects_bad_ncsd_fields() {
    let mut bad = cci();
    bad[0x104..0x108].copy_from_slice(&u32::MAX.to_le_bytes()); // image size beyond file
    assert_eq!(
        Ncsd::parse(&bad).unwrap_err().kind(),
        ErrorKind::InvalidContainer
    );

    let mut huge_unit = cci();
    huge_unit[0x188 + 6] = 200;
    assert_eq!(
        Ncsd::parse(&huge_unit).unwrap_err().kind(),
        ErrorKind::InvalidContainer
    );

    let mut overflow = cci();
    overflow[0x120..0x124].copy_from_slice(&u32::MAX.to_le_bytes());
    overflow[0x124..0x128].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(Ncsd::parse(&overflow).is_err());

    let mut overlap = cci();
    overlap[0x128..0x12C].copy_from_slice(&0x21u32.to_le_bytes()); // partition 1 inside partition 0
    overlap[0x12C..0x130].copy_from_slice(&1u32.to_le_bytes());
    assert_eq!(
        Ncsd::parse(&overlap).unwrap_err().kind(),
        ErrorKind::InvalidContainer
    );

    let mut empty = cci();
    empty[0x124..0x128].copy_from_slice(&0u32.to_le_bytes());
    assert!(Ncsd::parse(&empty).is_err());
}

#[test]
fn rejects_bad_ncch_and_exefs() {
    let good = build_ncch(&NcchSpec::default());

    let mut size = good.clone();
    size[0x104..0x108].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(Ncch::parse(&size, 0).is_err());

    let mut exefs_out = good.clone();
    exefs_out[0x1A4..0x1A8].copy_from_slice(&0x1000_0000u32.to_le_bytes());
    assert!(Ncch::parse(&exefs_out, 0).is_err());

    let mut misaligned = good.clone();
    misaligned[0x600 + 8..0x600 + 12].copy_from_slice(&1u32.to_le_bytes());
    let ncch = Ncch::parse(&misaligned, 0).unwrap();
    assert!(ncch.exefs(&misaligned).is_err());

    let mut oob = good.clone();
    oob[0x600 + 12..0x600 + 16].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(Ncch::parse(&oob, 0).unwrap().exefs(&oob).is_err());

    let dup = build_exefs(&[("a", vec![1]), ("a", vec![2])]);
    assert!(ExeFs::parse(&dup, 0, dup.len() as u64).is_err());

    let mut overlapping = build_exefs(&[("a", vec![1; 0x400]), ("b", vec![2; 0x10])]);
    overlapping[16 + 8..16 + 12].copy_from_slice(&0x200u32.to_le_bytes());
    assert!(ExeFs::parse(&overlapping, 0, overlapping.len() as u64).is_err());

    let mut nonascii = build_exefs(&[("a", vec![1])]);
    nonascii[0] = 0x01;
    assert!(ExeFs::parse(&nonascii, 0, nonascii.len() as u64).is_err());
}

#[test]
fn smdh_validation_and_regions() {
    assert!(Smdh::parse(&[0u8; 10]).is_err());
    let mut bad_magic = build_smdh("t", "l", "p", 1);
    bad_magic[0] = b'X';
    assert!(Smdh::parse(&bad_magic).is_err());
    assert_eq!(
        Smdh::parse(&build_smdh("t", "l", "p", 0x2))
            .unwrap()
            .region_name()
            .as_deref(),
        Some("USA")
    );
    assert_eq!(
        Smdh::parse(&build_smdh("t", "l", "p", 0x5))
            .unwrap()
            .region_name()
            .as_deref(),
        Some("JPN/EUR")
    );
    assert_eq!(
        Smdh::parse(&build_smdh("t", "l", "p", 0))
            .unwrap()
            .region_name(),
        None
    );
}

#[test]
fn works_through_a_seekable_reader() {
    let data = cci();
    let src = SeekSource::new(std::io::Cursor::new(data.clone())).unwrap();
    assert_eq!(ReadAt::len(&src), data.len() as u64);
    assert_eq!(inspect(&src).unwrap(), inspect(&data).unwrap());
    assert!(src.read_at(data.len() as u64 - 1, &mut [0u8; 2]).is_err());
}

#[test]
fn reads_never_go_out_of_bounds() {
    let data = vec![0u8; 16];
    assert!(data.read_at(u64::MAX, &mut [0u8; 4]).is_err());
    assert!(data.read_at(15, &mut [0u8; 2]).is_err());
    assert!(data.read_at(12, &mut [0u8; 4]).is_ok());
}

/// Deterministic mutation and truncation sweep: parsers must return, never panic or hang.
#[test]
fn mutated_and_truncated_inputs_never_panic() {
    let base = cci();
    let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut next = || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    for _ in 0..4000 {
        let mut d = base.clone();
        for _ in 0..(1 + next() % 6) {
            let i = (next() % d.len() as u64) as usize;
            // Bias towards the header and ExeFS table where the interesting fields are.
            let i = if next() % 2 == 0 { i % 0x4200 } else { i };
            d[i] = next() as u8;
        }
        let _ = inspect(&d);
    }
    for len in (0..base.len()).step_by(37) {
        let _ = inspect(&base[..len].to_vec());
    }
}

#[test]
fn blz_round_trips_with_and_without_prefix() {
    let plain: Vec<u8> = (0..6000u32)
        .map(|i| ((i / 7) % 13) as u8 ^ (i % 3 == 0) as u8)
        .collect();
    for prefix in [0usize, 16, 1000] {
        let packed = compress_blz(&plain, prefix);
        assert!(
            packed.len() < plain.len(),
            "test data should actually compress"
        );
        assert_eq!(
            crate::blz::decompress(&packed).unwrap(),
            plain,
            "prefix {prefix}"
        );
    }
    // growth == 0 means "not compressed".
    let mut raw = vec![7u8; 32];
    raw[28..].copy_from_slice(&0u32.to_le_bytes());
    assert_eq!(crate::blz::decompress(&raw).unwrap(), raw);
}

#[test]
fn blz_rejects_hostile_streams() {
    assert!(crate::blz::decompress(&[1, 2, 3]).is_err());
    let mut huge = vec![0u8; 16];
    huge[8..12].copy_from_slice(&(8u32 << 24 | 16).to_le_bytes());
    huge[12..16].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(crate::blz::decompress(&huge).is_err());
    let mut bad_footer = vec![0u8; 16];
    bad_footer[8..12].copy_from_slice(&(2u32 << 24 | 99).to_le_bytes());
    bad_footer[12..16].copy_from_slice(&5u32.to_le_bytes());
    assert!(crate::blz::decompress(&bad_footer).is_err());
    let mut x: u64 = 12345;
    for _ in 0..3000 {
        let mut d = compress_blz(&vec![1u8; 500], 4);
        for _ in 0..3 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            let i = (x % d.len() as u64) as usize;
            d[i] = (x >> 8) as u8;
        }
        let _ = crate::blz::decompress(&d);
    }
}

fn sample_romfs() -> Vec<(&'static str, Vec<u8>)> {
    vec![
        ("a.txt", b"hello".to_vec()),
        ("data/b.bin", vec![9u8; 100]),
        ("data/sub/c.bin", vec![1, 2, 3]),
        ("z.txt", Vec::new()),
    ]
}

#[test]
fn romfs_lists_reads_and_extracts() {
    let data = build_ncch(&NcchSpec {
        romfs: sample_romfs(),
        ..NcchSpec::default()
    });
    let ncch = Ncch::parse(&data, 0).unwrap();
    let fs = ncch.romfs(&data).unwrap();
    let mut paths: Vec<&str> = fs.files.iter().map(|f| f.path.as_str()).collect();
    paths.sort_unstable();
    assert_eq!(paths, ["a.txt", "data/b.bin", "data/sub/c.bin", "z.txt"]);
    assert_eq!(fs.directory_count, 3);
    assert_eq!(fs.read_file(&data, "a.txt").unwrap(), b"hello");
    assert_eq!(fs.read_file(&data, "data/sub/c.bin").unwrap(), [1, 2, 3]);
    assert!(fs.read_file(&data, "missing").is_err());

    let dir = std::env::temp_dir().join(format!("kitsune-romfs-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    fs.extract_all(&data, &dir).unwrap();
    assert_eq!(
        std::fs::read(dir.join("data/b.bin")).unwrap(),
        vec![9u8; 100]
    );
    assert_eq!(std::fs::read(dir.join("z.txt")).unwrap(), Vec::<u8>::new());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn ncch_without_romfs_reports_it() {
    let data = build_ncch(&NcchSpec::default());
    assert!(Ncch::parse(&data, 0).unwrap().romfs(&data).is_err());
}

#[test]
fn romfs_rejects_hostile_tables() {
    let good = build_romfs(&sample_romfs());
    let l3 = 0x1000;
    assert!(RomFs::parse(&good, 0, good.len() as u64).is_ok());

    // Directory tree loop: root's first child is the root itself.
    let mut looped = good.clone();
    let dir_meta =
        l3 + u32::from_le_bytes(looped[l3 + 0x0C..l3 + 0x10].try_into().unwrap()) as usize;
    looped[dir_meta + 8..dir_meta + 12].copy_from_slice(&0u32.to_le_bytes());
    assert!(RomFs::parse(&looped, 0, looped.len() as u64).is_err());

    // A file named "..".
    let mut dotdot = good.clone();
    let file_meta =
        l3 + u32::from_le_bytes(dotdot[l3 + 0x1C..l3 + 0x20].try_into().unwrap()) as usize;
    dotdot[file_meta + 0x1C..file_meta + 0x20].copy_from_slice(&4u32.to_le_bytes());
    dotdot[file_meta + 0x20..file_meta + 0x24].copy_from_slice(&[b'.', 0, b'.', 0]);
    assert!(RomFs::parse(&dotdot, 0, dotdot.len() as u64).is_err());

    // File data beyond level 3.
    let mut far = good.clone();
    far[file_meta + 16..file_meta + 24].copy_from_slice(&u64::MAX.to_le_bytes());
    assert!(RomFs::parse(&far, 0, far.len() as u64).is_err());

    // Bad IVFC magic and a level 3 that does not fit.
    let mut magic = good.clone();
    magic[0] = 0;
    assert!(RomFs::parse(&magic, 0, magic.len() as u64).is_err());
    let mut big = good.clone();
    big[0x44..0x4C].copy_from_slice(&u64::MAX.to_le_bytes());
    assert!(RomFs::parse(&big, 0, big.len() as u64).is_err());
}

#[test]
fn romfs_mutations_never_panic() {
    let base = build_romfs(&sample_romfs());
    let mut x: u64 = 0xDEAD_BEEF_CAFE_F00D;
    for _ in 0..4000 {
        let mut d = base.clone();
        for _ in 0..4 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            let i = if x.is_multiple_of(2) {
                (x >> 8) as usize % 0x1200
            } else {
                (x >> 8) as usize % d.len()
            };
            d[i] = (x >> 20) as u8;
        }
        if let Ok(fs) = RomFs::parse(&d, 0, d.len() as u64) {
            for f in &fs.files {
                let _ = fs.read_file(&d, &f.path);
            }
        }
    }
}

#[test]
fn icons_decode_from_morton_tiles_to_rgba() {
    // Build a 48x48 image where pixel (x, y) has a unique colour, tile and Morton-encode it the
    // way the hardware format does, and check the decoder restores every pixel.
    let colour = |x: usize, y: usize| -> u16 {
        let r = (x % 32) as u16;
        let g = ((y * 5 + x) % 64) as u16;
        let b = ((x * 3 + y * 7) % 32) as u16;
        (r << 11) | (g << 5) | b
    };
    let mut tiled = vec![0u8; 48 * 48 * 2];
    for y in 0..48usize {
        for x in 0..48usize {
            let (tile, (tx, ty)) = ((y / 8) * 6 + x / 8, (x % 8, y % 8));
            let morton = (0..3).fold(0usize, |m, bit| {
                m | ((tx >> bit & 1) << (2 * bit)) | ((ty >> bit & 1) << (2 * bit + 1))
            });
            let at = (tile * 64 + morton) * 2;
            tiled[at..at + 2].copy_from_slice(&colour(x, y).to_le_bytes());
        }
    }
    let mut smdh = build_smdh("t", "l", "p", 1);
    smdh[0x24C0..0x24C0 + tiled.len()].copy_from_slice(&tiled);
    let img = Smdh::parse(&smdh).unwrap().large_icon_image();
    assert_eq!((img.width, img.height), (48, 48));
    for y in 0..48usize {
        for x in 0..48usize {
            let c = colour(x, y);
            let (r, g, b) = (
                u32::from(c >> 11),
                u32::from((c >> 5) & 0x3F),
                u32::from(c & 0x1F),
            );
            let o = (y * 48 + x) * 4;
            assert_eq!(
                &img.rgba[o..o + 4],
                &[
                    ((r << 3) | (r >> 2)) as u8,
                    ((g << 2) | (g >> 4)) as u8,
                    ((b << 3) | (b >> 2)) as u8,
                    255
                ],
                "pixel ({x},{y})"
            );
        }
    }
    let small = Smdh::parse(&smdh).unwrap().small_icon_image();
    assert_eq!(
        (small.width, small.height, small.rgba.len()),
        (24, 24, 24 * 24 * 4)
    );
}
