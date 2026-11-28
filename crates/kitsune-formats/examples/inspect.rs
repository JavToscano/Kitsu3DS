//! Prints what kitsune-formats can read from a game file: `cargo run -p kitsune-formats --example inspect -- <file>`

use kitsune_formats::ncch::Ncch;
use kitsune_formats::ncsd::Ncsd;
use kitsune_formats::{ReadAt, SeekSource, detect_format, inspect};

fn main() {
    let path = std::env::args().nth(1).expect("usage: inspect <file>");
    let file = std::fs::File::open(&path).expect("cannot open file");
    let src = SeekSource::new(file).expect("cannot measure file");
    println!("size: {:#x} bytes", src.len());
    match detect_format(&src) {
        Ok(f) => println!("format: {f:?}"),
        Err(e) => return println!("detect failed: {e}"),
    }
    if let Ok(n) = Ncsd::parse(&src) {
        println!(
            "ncsd: media_unit={:#x} image_size={:#x}",
            n.media_unit_size, n.image_size
        );
        for p in &n.partitions {
            println!(
                "  partition {}: offset={:#x} size={:#x}",
                p.index, p.offset, p.size
            );
        }
        if let Some(p0) = n.partition(0)
            && let Ok(c) = Ncch::parse(&src, p0.offset)
        {
            println!(
                "ncch0: product={} program_id={:016x} flags={:02x?} encrypted={}",
                c.product_code,
                c.program_id,
                c.flags,
                c.is_encrypted()
            );
            println!("  exefs={:x?} romfs={:x?}", c.exefs, c.romfs);
            match c.exheader(&src) {
                Ok(x) => println!("  exheader: {x:x?}"),
                Err(e) => println!("  exheader failed: {e}"),
            }
            match c.code(&src) {
                Ok(code) => println!(
                    "  .code decompressed: {:#x} bytes, first words {:02x?}",
                    code.len(),
                    &code[..16.min(code.len())]
                ),
                Err(e) => println!("  .code failed: {e}"),
            }
            match c.romfs(&src) {
                Ok(r) => {
                    println!(
                        "  romfs: {} files, {} dirs",
                        r.files.len(),
                        r.directory_count
                    );
                    for f in r.files.iter().take(8) {
                        println!("    {} ({:#x} bytes)", f.path, f.size);
                    }
                }
                Err(e) => println!("  romfs failed: {e}"),
            }
        }
    }
    match inspect(&src) {
        Ok(i) => println!("inspect OK: {:#?}", i.metadata),
        Err(e) => println!("inspect failed: {e}"),
    }
}
