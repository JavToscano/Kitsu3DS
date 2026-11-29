//! Lists the files of a game's RomFS: `romfs_list <dump.3ds> [substring]`.

use kitsune_formats::SeekSource;
use kitsune_formats::ncch::Ncch;
use kitsune_formats::ncsd::Ncsd;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let path = args.get(1).expect("usage: romfs_list <dump> [substring]");
    let filter = args.get(2).map(String::as_str).unwrap_or("");
    let src = SeekSource::new(std::fs::File::open(path).expect("cannot open dump"))
        .expect("cannot measure dump");
    let ncsd = Ncsd::parse(&src).expect("not an NCSD image");
    let ncch =
        Ncch::parse(&src, ncsd.partition(0).expect("no partition 0").offset).expect("bad NCCH");
    let romfs = ncch.romfs(&src).expect("no readable RomFS");
    for f in romfs.files.iter().filter(|f| f.path.contains(filter)) {
        println!(
            "{:#010x} {:#010x} {}",
            f.size,
            f.offset.wrapping_sub(romfs.level3_offset),
            f.path
        );
    }
}
