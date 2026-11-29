//! Writes one RomFS file to disk: `romfs_cat <dump.3ds> <romfs path> <out file>`.

use kitsune_formats::SeekSource;
use kitsune_formats::ncch::Ncch;
use kitsune_formats::ncsd::Ncsd;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let [_, dump, path, out] = &args[..] else {
        panic!("usage: romfs_cat <dump> <path> <out>");
    };
    let src = SeekSource::new(std::fs::File::open(dump).expect("cannot open dump"))
        .expect("cannot measure dump");
    let ncsd = Ncsd::parse(&src).expect("not an NCSD image");
    let ncch = Ncch::parse(&src, ncsd.partition(0).expect("no partition 0").offset).expect("NCCH");
    let romfs = ncch.romfs(&src).expect("RomFS");
    std::fs::write(out, romfs.read_file(&src, path).expect("no such file")).expect("write");
}
