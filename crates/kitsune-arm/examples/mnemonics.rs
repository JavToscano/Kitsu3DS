//! Writes one line per word of a dump's `.text` segment: this decoder's mnemonic or `ERR`.
//! Usage: `mnemonics <dump.3ds> <out.txt> <words.bin>` (the raw text words go to `words.bin`
//! so an external disassembler can be run over the same bytes; keep both outside the repo).

use kitsune_arm::decode;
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
    let text = &code[..text_len & !3];
    std::fs::write(&args[3], text).unwrap();
    let mut out = std::io::BufWriter::new(std::fs::File::create(&args[2]).unwrap());
    for w in text.as_chunks::<4>().0 {
        let word = u32::from_le_bytes([w[0], w[1], w[2], w[3]]);
        match decode(word) {
            Ok(d) => writeln!(out, "{}", d.inst.mnemonic()).unwrap(),
            Err(_) => writeln!(out, "ERR").unwrap(),
        }
    }
}
