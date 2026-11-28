use crate::exefs::ExeFs;
use crate::ncch::Ncch;
use crate::ncsd::Ncsd;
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
