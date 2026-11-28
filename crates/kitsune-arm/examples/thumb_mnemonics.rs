//! Writes one line per halfword of a dump's `.text` segment, decoded as Thumb: this decoder's
//! mnemonic or `ERR`. Usage: `thumb_mnemonics <dump.3ds> <out.txt> <words.bin>`.

use kitsune_arm::decode_thumb;
use kitsune_formats::SeekSource;
use kitsune_formats::ncch::Ncch;
use kitsune_formats::ncsd::Ncsd;
use std::io::Write;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let src = SeekSource::new(std::fs::File::open(&args[1]).unwrap()).unwrap();
    let ncsd = Ncsd::parse(&src).unwrap();
    let ncch = Ncch::parse(&src, ncsd.partition(0).unwrap().offset).unwrap();
    let text_len = ncch.exheader(&src).unwrap().text.size as usize;
    let code = ncch.code(&src).unwrap();
    let text = &code[..text_len & !1];
    std::fs::write(&args[3], text).unwrap();
    let halves: Vec<u16> = text
        .as_chunks::<2>()
        .0
        .iter()
        .map(|b| u16::from_le_bytes(*b))
        .collect();
    let mut out = std::io::BufWriter::new(std::fs::File::create(&args[2]).unwrap());
    for (i, &hw) in halves.iter().enumerate() {
        match decode_thumb(hw, halves.get(i + 1).copied()) {
            Ok((d, _)) => writeln!(out, "{}", d.inst.mnemonic()).unwrap(),
            Err(_) => writeln!(out, "ERR").unwrap(),
        }
    }
}
