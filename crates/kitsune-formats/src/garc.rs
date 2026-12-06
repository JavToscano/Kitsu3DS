//! GARC archives: numbered files, each in one or more variants, as some games pack theirs.
//!
//! Layout: a header (`CRAG`, its own size, byte order, version, section count, where the
//! data starts, the file's size), then `OTAF` (for each file, the offset of its entry in the
//! next section), `BTAF` (for each file a word of bits and, per set bit, the start, end and
//! length of that variant in the data) and `BMIF` (the data).

use crate::{invalid, le_u16, le_u32};
use kitsune_errors::Result;

/// Where the files of an archive are inside it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Garc {
    /// The byte range of each variant of each file, in the archive's order.
    pub files: Vec<std::ops::Range<usize>>,
}

/// Whether `data` starts like a GARC archive.
pub fn is_garc(data: &[u8]) -> bool {
    data.len() >= 0x1C && &data[..4] == b"CRAG"
}

impl Garc {
    /// Reads the tables of the archive `data`.
    pub fn parse(data: &[u8]) -> Result<Self> {
        if !is_garc(data) {
            return Err(invalid("not a GARC archive"));
        }
        let header = le_u32(data, 4) as usize;
        let base = le_u32(data, 0x10) as usize;
        let section = |at: usize, magic: &[u8; 4]| -> Result<usize> {
            let head = data
                .get(
                    at..at
                        .checked_add(12)
                        .ok_or_else(|| invalid("GARC offset overflows"))?,
                )
                .filter(|h| &h[..4] == magic)
                .ok_or_else(|| invalid("GARC section missing"))?;
            Ok(le_u32(head, 4) as usize)
        };
        let fato_size = section(header, b"OTAF")?;
        let count = usize::from(le_u16(data, header + 8));
        let fatb = header
            .checked_add(fato_size)
            .ok_or_else(|| invalid("GARC offset overflows"))?;
        section(fatb, b"BTAF")?;
        let entries = fatb + 12;
        let mut files = Vec::new();
        for i in 0..count {
            let at = header + 12 + 4 * i;
            let offset = data
                .get(at..at + 4)
                .map(|b| le_u32(b, 0) as usize)
                .ok_or_else(|| invalid("GARC offset table cut short"))?;
            let mut at = entries
                .checked_add(offset)
                .ok_or_else(|| invalid("GARC offset overflows"))?;
            let word = |at: usize| -> Result<usize> {
                data.get(at..at.wrapping_add(4))
                    .map(|b| le_u32(b, 0) as usize)
                    .ok_or_else(|| invalid("GARC entry cut short"))
            };
            let bits = word(at)?;
            at += 4;
            for _ in 0..bits.count_ones() {
                let (start, length) = (word(at)?, word(at + 8)?);
                at += 12;
                let start = base
                    .checked_add(start)
                    .ok_or_else(|| invalid("GARC offset overflows"))?;
                let end = start
                    .checked_add(length)
                    .filter(|&e| e <= data.len())
                    .ok_or_else(|| invalid("GARC file outside the archive"))?;
                files.push(start..end);
            }
        }
        Ok(Self { files })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn archive() -> Vec<u8> {
        let mut a = Vec::new();
        a.extend_from_slice(b"CRAG");
        for w in [0x1Cu32, 0x0400_FEFF, 4, 0, 0, 0] {
            a.extend_from_slice(&w.to_le_bytes());
        }
        a.extend_from_slice(b"OTAF");
        a.extend_from_slice(&20u32.to_le_bytes());
        a.extend_from_slice(&[2, 0, 0xFF, 0xFF]);
        for w in [0u32, 16] {
            a.extend_from_slice(&w.to_le_bytes());
        }
        a.extend_from_slice(b"BTAF");
        for w in [44u32, 2, 1, 0, 3, 3, 1, 4, 6, 2] {
            a.extend_from_slice(&w.to_le_bytes());
        }
        a.extend_from_slice(b"BMIF");
        for w in [12u32, 6] {
            a.extend_from_slice(&w.to_le_bytes());
        }
        let base = a.len() as u32;
        a[0x10..0x14].copy_from_slice(&base.to_le_bytes());
        a.extend_from_slice(b"abc\0de");
        a
    }

    #[test]
    fn lists_the_files() {
        let a = archive();
        let garc = Garc::parse(&a).unwrap();
        let files: Vec<&[u8]> = garc.files.iter().map(|r| &a[r.clone()]).collect();
        assert_eq!(files, [&b"abc"[..], b"de"]);
    }

    #[test]
    fn refuses_a_file_outside_the_archive() {
        let mut a = archive();
        a.truncate(a.len() - 1);
        assert!(Garc::parse(&a).is_err());
        assert!(Garc::parse(b"CRAGxxxx").is_err());
    }
}
