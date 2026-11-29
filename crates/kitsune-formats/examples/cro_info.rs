//! Prints the header of a CRO/CRS inside a game's RomFS: `cro_info <dump.3ds> <romfs path>`.

use kitsune_formats::SeekSource;
use kitsune_formats::cro::{CroHeader, segments};
use kitsune_formats::ncch::Ncch;
use kitsune_formats::ncsd::Ncsd;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let (path, name) = (
        args.get(1).expect("usage: cro_info <dump> <path>"),
        args.get(2).expect("usage: cro_info <dump> <path>"),
    );
    let src = SeekSource::new(std::fs::File::open(path).expect("cannot open dump"))
        .expect("cannot measure dump");
    let ncsd = Ncsd::parse(&src).expect("not an NCSD image");
    let ncch = Ncch::parse(&src, ncsd.partition(0).expect("no partition 0").offset).expect("NCCH");
    let romfs = ncch.romfs(&src).expect("RomFS");
    let data = romfs.read_file(&src, name).expect("no such file");
    let h = CroHeader::parse(&data).expect("not a CRO");
    println!("{h:#x?}");
    for (i, s) in segments(&data, &h).iter().enumerate() {
        println!("segment {i}: {s:x?}");
    }
}
