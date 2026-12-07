//! Cheat codes: lists of pairs of words that write to the game's memory once a frame.
//!
//! The codes are those of the format the flash cards of the console made common and that
//! collections of cheats for it are written in (a first word whose top digit is the kind of
//! line, and a second word). The kinds are taken from the public descriptions of that format
//! and are **not checked against a console or a card**:
//!
//! | line                | what it does                                                        |
//! |---------------------|---------------------------------------------------------------------|
//! | `0XXXXXXX YYYYYYYY` | writes the word `Y` at `X + offset`                                 |
//! | `1XXXXXXX 0000YYYY` | writes the half word                                                |
//! | `2XXXXXXX 000000YY` | writes the byte                                                     |
//! | `3XXXXXXX YYYYYYYY` | goes on if `Y` is greater than the word at `X + offset`             |
//! | `4XXXXXXX YYYYYYYY` | … if it is less                                                     |
//! | `5XXXXXXX YYYYYYYY` | … if it is equal                                                    |
//! | `6XXXXXXX YYYYYYYY` | … if it is different                                                |
//! | `7XXXXXXX ZZZZYYYY` | as 3 with the half word there, the bits of `Z` left out             |
//! | `8`, `9`, `A`       | as 4, 5 and 6 with the half word                                    |
//! | `BXXXXXXX 00000000` | the offset becomes the word at `X + offset`                         |
//! | `C0000000 YYYYYYYY` | the lines up to `D1` or `D2` run `Y` times more                     |
//! | `D0000000 00000000` | ends the last condition                                             |
//! | `D1000000 00000000` | ends the repetition                                                 |
//! | `D2000000 00000000` | ends the repetition and every condition; offset and data become 0   |
//! | `D3000000 XXXXXXXX` | the offset becomes `X`                                              |
//! | `D4000000 XXXXXXXX` | adds `X` to the data                                                |
//! | `D5000000 XXXXXXXX` | the data becomes `X`                                                |
//! | `D6000000 XXXXXXXX` | writes the data as a word at `X + offset`; the offset grows by 4    |
//! | `D7`, `D8`          | the same with a half word (2) and a byte (1)                        |
//! | `D9000000 XXXXXXXX` | the data becomes the word at `X + offset`                           |
//! | `DA`, `DB`          | the same with a half word and a byte                                |
//! | `DC000000 XXXXXXXX` | adds `X` to the offset                                              |
//! | `DD000000 XXXXXXXX` | goes on if all the buttons of `X` are held                          |
//! | `EXXXXXXX YYYYYYYY` | writes at `X + offset` the `Y` bytes the following lines hold       |
//! | `FXXXXXXX YYYYYYYY` | copies `Y` bytes from the offset to `X`                             |
//!
//! A line that reads or writes memory the game does not have ends the cheat for that frame.

use kitsune_memory::Memory;

/// The most lines one cheat runs in a frame, repetitions counted: a code that would never end
/// is cut short.
const MOST_LINES: usize = 200_000;

/// A cheat: its name and its lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cheat {
    /// The name its list gives it.
    pub name: String,
    /// Its lines, each a pair of words.
    pub lines: Vec<(u32, u32)>,
}

/// Reads a list of cheats: a name between square brackets opens each one and the lines that
/// follow, two words of eight hexadecimal digits, are its code. Anything else is a note.
pub fn parse(text: &str) -> Vec<Cheat> {
    let mut cheats: Vec<Cheat> = Vec::new();
    for line in text.lines().map(str::trim) {
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            cheats.push(Cheat {
                name: name.trim().to_string(),
                lines: Vec::new(),
            });
            continue;
        }
        let mut words = line.split_whitespace();
        let (Some(a), Some(b), None) = (words.next(), words.next(), words.next()) else {
            continue;
        };
        if a.len() != 8 || b.len() != 8 {
            continue;
        }
        let (Ok(a), Ok(b)) = (u32::from_str_radix(a, 16), u32::from_str_radix(b, 16)) else {
            continue;
        };
        if let Some(cheat) = cheats.last_mut() {
            cheat.lines.push((a, b));
        }
    }
    cheats.retain(|c| !c.lines.is_empty());
    cheats
}

/// Runs a cheat once over the game's memory, with the buttons `held` (bits of
/// [`crate::hid::button`]).
pub fn apply(cheat: &Cheat, mem: &mut dyn Memory, held: u32) {
    // Memory the game does not have ends the cheat for this frame: nothing to report.
    let _ = run(&cheat.lines, mem, held);
}

fn run(lines: &[(u32, u32)], mem: &mut dyn Memory, held: u32) -> kitsune_errors::Result<()> {
    let (mut offset, mut data) = (0u32, 0u32);
    // Conditions open, and how many of them, counted from the outermost, hold.
    let (mut open, mut holding) = (0usize, 0usize);
    // Where the repetition starts and how many times more it runs.
    let mut repeat: Option<(usize, u32)> = None;
    let (mut at, mut done) = (0usize, 0usize);
    while let Some(&(a, b)) = lines.get(at) {
        at += 1;
        done += 1;
        if done > MOST_LINES {
            break;
        }
        let kind = a >> 28;
        let address = (a & 0x0FFF_FFFF).wrapping_add(offset);
        let on = open == holding;
        // The bytes of a patch are lines of their own: passed over even when it does not run.
        let patch_lines = if kind == 0xE {
            (b as usize).div_ceil(8)
        } else {
            0
        };
        let condition = |holds: bool, open: &mut usize, holding: &mut usize| {
            if *open == *holding && holds {
                *holding += 1;
            }
            *open += 1;
        };
        match kind {
            0x0 if on => mem.write_u32(address, b)?,
            0x1 if on => mem.write_u16(address, b as u16)?,
            0x2 if on => mem.write_u8(address, b as u8)?,
            0x3..=0x6 => {
                let holds = on && {
                    let there = mem.read_u32(address)?;
                    match kind {
                        0x3 => b > there,
                        0x4 => b < there,
                        0x5 => b == there,
                        _ => b != there,
                    }
                };
                condition(holds, &mut open, &mut holding);
            }
            0x7..=0xA => {
                let holds = on && {
                    let there = mem.read_u16(address)? & !((b >> 16) as u16);
                    let value = b as u16;
                    match kind {
                        0x7 => value > there,
                        0x8 => value < there,
                        0x9 => value == there,
                        _ => value != there,
                    }
                };
                condition(holds, &mut open, &mut holding);
            }
            0xB if on => offset = mem.read_u32(address)?,
            0xC if on => repeat = Some((at, b)),
            0xD => {
                let address = b.wrapping_add(offset);
                match (a >> 24) & 0xF {
                    0x0 => {
                        open = open.saturating_sub(1);
                        holding = holding.min(open);
                    }
                    which @ (0x1 | 0x2) => {
                        if let Some((start, left)) = repeat
                            && on
                            && left > 0
                        {
                            repeat = Some((start, left - 1));
                            at = start;
                        } else if which == 0x2 {
                            (open, holding, offset, data, repeat) = (0, 0, 0, 0, None);
                        } else if on {
                            repeat = None;
                        }
                    }
                    0x3 if on => offset = b,
                    0x4 if on => data = data.wrapping_add(b),
                    0x5 if on => data = b,
                    0x6 if on => {
                        mem.write_u32(address, data)?;
                        offset = offset.wrapping_add(4);
                    }
                    0x7 if on => {
                        mem.write_u16(address, data as u16)?;
                        offset = offset.wrapping_add(2);
                    }
                    0x8 if on => {
                        mem.write_u8(address, data as u8)?;
                        offset = offset.wrapping_add(1);
                    }
                    0x9 if on => data = mem.read_u32(address)?,
                    0xA if on => data = u32::from(mem.read_u16(address)?),
                    0xB if on => data = u32::from(mem.read_u8(address)?),
                    0xC if on => offset = offset.wrapping_add(b),
                    0xD => condition(on && held & b == b, &mut open, &mut holding),
                    _ => {}
                }
            }
            0xE => {
                if on {
                    let bytes = lines[at.min(lines.len())..]
                        .iter()
                        .take(patch_lines)
                        .flat_map(|&(x, y)| {
                            let mut eight = [0u8; 8];
                            eight[..4].copy_from_slice(&x.to_le_bytes());
                            eight[4..].copy_from_slice(&y.to_le_bytes());
                            eight
                        })
                        .take(b as usize);
                    for (i, byte) in bytes.enumerate() {
                        mem.write_u8(address.wrapping_add(i as u32), byte)?;
                    }
                }
                at += patch_lines;
            }
            0xF if on => {
                for i in 0..b.min(0x10_0000) {
                    let byte = mem.read_u8(offset.wrapping_add(i))?;
                    mem.write_u8((a & 0x0FFF_FFFF).wrapping_add(i), byte)?;
                }
            }
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use kitsune_memory::{AddressSpace, Perm};

    const BASE: u32 = 0x0800_0000;

    fn memory() -> AddressSpace {
        let mut mem = AddressSpace::new();
        mem.map_zeroed(BASE, 0x1000, Perm::RW).unwrap();
        mem
    }

    fn cheat(text: &str) -> Cheat {
        parse(&format!("[test]\n{text}")).remove(0)
    }

    #[test]
    fn a_list_is_read_by_names_and_notes_are_left_out() {
        let cheats = parse(
            "a note before any name\n[Max coins]\n08000010 0000270F\nby somebody\n\n[Empty]\n[ Lives ]\n28000020 00000063\n",
        );
        assert_eq!(cheats.len(), 2);
        assert_eq!(cheats[0].name, "Max coins");
        assert_eq!(cheats[0].lines, vec![(0x0800_0010, 0x270F)]);
        assert_eq!(cheats[1].name, "Lives");
    }

    #[test]
    fn writes_of_the_three_sizes_land_where_they_say() {
        let mut mem = memory();
        apply(
            &cheat("08000010 11223344\n18000020 0000ABCD\n28000030 000000EF"),
            &mut mem,
            0,
        );
        assert_eq!(mem.read_u32(BASE + 0x10).unwrap(), 0x1122_3344);
        assert_eq!(mem.read_u16(BASE + 0x20).unwrap(), 0xABCD);
        assert_eq!(mem.read_u8(BASE + 0x30).unwrap(), 0xEF);
    }

    #[test]
    fn a_condition_that_fails_skips_up_to_its_end_and_nested_ones_stay_paired() {
        let mut mem = memory();
        mem.write_u32(BASE, 5).unwrap();
        // 5 == 6 fails: the inner condition (which would hold) and its write are skipped, the
        // write after both ends runs.
        apply(
            &cheat(
                "58000000 00000006\n58000000 00000005\n08000010 00000001\nD0000000 00000000\n08000014 00000001\nD0000000 00000000\n08000018 00000001",
            ),
            &mut mem,
            0,
        );
        assert_eq!(mem.read_u32(BASE + 0x10).unwrap(), 0);
        assert_eq!(mem.read_u32(BASE + 0x14).unwrap(), 0);
        assert_eq!(mem.read_u32(BASE + 0x18).unwrap(), 1);
        // And when it holds, everything inside runs.
        apply(
            &cheat("38000000 00000006\n08000010 00000002\nD2000000 00000000"),
            &mut mem,
            0,
        );
        assert_eq!(mem.read_u32(BASE + 0x10).unwrap(), 2);
    }

    #[test]
    fn half_word_conditions_leave_the_masked_bits_out() {
        let mut mem = memory();
        mem.write_u16(BASE, 0xFF12).unwrap();
        apply(&cheat("98000000 FF000012\n08000010 00000001"), &mut mem, 0);
        assert_eq!(mem.read_u32(BASE + 0x10).unwrap(), 1);
        apply(&cheat("98000000 00000012\n08000014 00000001"), &mut mem, 0);
        assert_eq!(mem.read_u32(BASE + 0x14).unwrap(), 0);
    }

    #[test]
    fn a_pointer_is_followed_and_a_button_is_asked_for() {
        let mut mem = memory();
        mem.write_u32(BASE + 0x40, BASE + 0x100).unwrap();
        let code =
            cheat("DD000000 00000004\nB8000040 00000000\n00000008 000000AA\nD2000000 00000000");
        apply(&code, &mut mem, 0);
        assert_eq!(mem.read_u32(BASE + 0x108).unwrap(), 0);
        apply(&code, &mut mem, 0x4);
        assert_eq!(mem.read_u32(BASE + 0x108).unwrap(), 0xAA);
    }

    #[test]
    fn a_repetition_writes_the_data_along_the_offset() {
        let mut mem = memory();
        // Four words counting from 7, each one more than the last.
        apply(
            &cheat(
                "D5000000 00000007\nC0000000 00000003\nD6000000 08000100\nD4000000 00000001\nD1000000 00000000",
            ),
            &mut mem,
            0,
        );
        let words: Vec<u32> = (0..5)
            .map(|i| mem.read_u32(BASE + 0x100 + 4 * i).unwrap())
            .collect();
        assert_eq!(words, vec![7, 8, 9, 10, 0]);
    }

    #[test]
    fn a_patch_writes_its_bytes_and_a_copy_moves_them() {
        let mut mem = memory();
        apply(
            &cheat(
                "E8000200 0000000A\n04030201 08070605\n00000A09 00000000\nD3000000 08000200\nF8000300 0000000A",
            ),
            &mut mem,
            0,
        );
        let expected: Vec<u8> = (1..=10).collect();
        assert_eq!(mem.read_bytes(BASE + 0x200, 10).unwrap(), expected);
        assert_eq!(mem.read_u8(BASE + 0x20A).unwrap(), 0);
        assert_eq!(mem.read_bytes(BASE + 0x300, 10).unwrap(), expected);
    }

    #[test]
    fn memory_the_game_does_not_have_ends_the_cheat_and_endless_code_is_cut() {
        let mut mem = memory();
        apply(&cheat("00000010 00000001\n08000010 00000001"), &mut mem, 0);
        assert_eq!(mem.read_u32(BASE + 0x10).unwrap(), 0);
        apply(
            &cheat("C0000000 FFFFFFFF\n08000010 00000001\nD1000000 00000000"),
            &mut mem,
            0,
        );
        assert_eq!(mem.read_u32(BASE + 0x10).unwrap(), 1);
    }
}
