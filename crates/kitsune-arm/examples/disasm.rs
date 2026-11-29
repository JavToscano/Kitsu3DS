//! Prints decoded ARM words, including operands, for a range in a title's `.text` segment.
//! Usage: `disasm <dump.3ds> <start address> <byte length>`

use kitsune_arm::decode;
use kitsune_formats::SeekSource;
use kitsune_formats::ncch::Ncch;
use kitsune_formats::ncsd::Ncsd;

const TEXT_BASE: u32 = 0x0010_0000;

fn parse_hex(value: &str) -> u32 {
    u32::from_str_radix(value.trim_start_matches("0x"), 16).expect("hexadecimal value")
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let src = SeekSource::new(std::fs::File::open(&args[1]).unwrap()).unwrap();
    let ncsd = Ncsd::parse(&src).unwrap();
    let ncch = Ncch::parse(&src, ncsd.partition(0).unwrap().offset).unwrap();
    let text_len = ncch.exheader(&src).unwrap().text.size as usize;
    let code = ncch.code(&src).unwrap();
    let text = &code[..text_len];
    let start = parse_hex(&args[2]);
    let len = parse_hex(&args[3]);
    let offset = start.checked_sub(TEXT_BASE).expect("address below .text");
    let end = offset.checked_add(len).expect("range overflow");
    let bytes = text
        .get(offset as usize..end as usize)
        .expect("range outside .text");

    for (index, word) in bytes.as_chunks::<4>().0.iter().enumerate() {
        let address = start + index as u32 * 4;
        let word = u32::from_le_bytes(*word);
        match decode(word) {
            Ok(decoded) => println!("{address:08x}  {word:08x}  {decoded:?}"),
            Err(error) => println!("{address:08x}  {word:08x}  {error}"),
        }
    }
}
