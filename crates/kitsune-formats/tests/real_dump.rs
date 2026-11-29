//! Checks against a real, decrypted dump kept privately in `tests/local/` (git-ignored).
//! The test is skipped (and says so) when no dump is present, so a pass without the dump proves
//! nothing about real files.

use kitsune_formats::ncch::Ncch;
use kitsune_formats::ncsd::Ncsd;
use kitsune_formats::{ReadAt, SeekSource, inspect};
use std::path::PathBuf;

fn local_dump() -> Option<PathBuf> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/local");
    std::fs::read_dir(dir)
        .ok()?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|e| e == "3ds"))
}

#[test]
fn real_decrypted_cci() {
    let Some(path) = local_dump() else {
        eprintln!("SKIPPED: no .3ds in tests/local/");
        return;
    };
    let src = SeekSource::new(std::fs::File::open(path).unwrap()).unwrap();

    let info = inspect(&src).unwrap();
    assert_eq!(info.metadata.source_hash.len(), 64);
    assert!(!info.metadata.title.is_empty());

    let ncsd = Ncsd::parse(&src).unwrap();
    let ncch = Ncch::parse(&src, ncsd.partition(0).unwrap().offset).unwrap();
    assert!(!ncch.is_encrypted());

    // `.code` must decompress to exactly the page-reserved size the extended header declares.
    let ex = ncch.exheader(&src).unwrap();
    let code = ncch.code(&src).unwrap();
    let reserved = u64::from(ex.text.pages + ex.rodata.pages + ex.data.pages) * 0x1000;
    assert!(ex.code_compressed);
    assert_eq!(code.len() as u64, reserved);
    // The first instruction of a 3DS program is an ARM branch (condition AL, opcode 0b101).
    assert_eq!(code[3], 0xEB);

    let romfs = ncch.romfs(&src).unwrap();
    assert!(!romfs.files.is_empty());
    let total: u64 = romfs.files.iter().map(|f| f.size).sum();
    assert!(total < src.len());
    let first = &romfs.files[0];
    assert_eq!(
        romfs.read_file(&src, &first.path).unwrap().len() as u64,
        first.size
    );
}

#[test]
fn every_cro_in_the_real_romfs_parses() {
    use kitsune_formats::cro::{CroHeader, segment_type, segments};
    let Some(path) = local_dump() else {
        eprintln!("SKIPPED: no .3ds in tests/local/");
        return;
    };
    let src = SeekSource::new(std::fs::File::open(path).unwrap()).unwrap();
    let ncsd = Ncsd::parse(&src).unwrap();
    let ncch = Ncch::parse(&src, ncsd.partition(0).unwrap().offset).unwrap();
    let romfs = ncch.romfs(&src).unwrap();
    let mut count = 0;
    for f in romfs
        .files
        .iter()
        .filter(|f| f.path.ends_with(".cro") || f.path.ends_with(".crs"))
    {
        let data = romfs.read_file(&src, &f.path).unwrap();
        let h = CroHeader::parse(&data).unwrap_or_else(|e| panic!("{}: {e}", f.path));
        assert!(!h.fixed, "{} is a file, so it is not fixed up", f.path);
        let segs = segments(&data, &h);
        // 3dbrew: at most one code, one data and one bss segment (empty padding entries exist).
        for kind in [segment_type::CODE, segment_type::DATA, segment_type::BSS] {
            assert!(
                segs.iter()
                    .filter(|s| s.kind == kind && s.size != 0)
                    .count()
                    <= 1,
                "{}: more than one segment of type {kind}",
                f.path
            );
        }
        count += 1;
    }
    assert!(count > 0, "the dump has CRO modules");
}
