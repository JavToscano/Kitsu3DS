//! The Mii resource archive (system title `0004009b00010202`): a stand-in made here.
//!
//! The console's archive holds Nintendo's shapes and textures of the parts of a Mii's face and
//! is never shipped with Kitsu3DS. Titles that draw Miis open it as they start and stop if it
//! is not there, so the service offers this one instead: a RomFS with the one file the
//! archive has, `CFL_Res.dat`.

/// Program id of the archive.
pub const PROGRAM: u64 = 0x0004_009B_0001_0202;
/// The file in it.
pub const FILE: &str = "CFL_Res.dat";

/// Length of a Mii's data as titles keep it.
pub const MII_LEN: usize = 0x5C;

/// The Mii a title is given when it asks the person to pick one: made here, since there is
/// no Mii Maker and no Mii of the person's. Laid out as 3dbrew's "Mii" page says (version 3,
/// an id, a name and an author in UTF-16, height and width in the middle of their range);
/// every choice for the face is the first one. **Not compared with what a console makes.**
pub fn stand_in_mii() -> [u8; MII_LEN] {
    let mut mii = [0u8; MII_LEN];
    mii[0] = 3;
    // The id: any that is not zero.
    mii[0x0C..0x10].copy_from_slice(&0x8000_0001u32.to_be_bytes());
    for (at, name) in [(0x1A, "Kitsu"), (0x48, "Kitsu3DS")] {
        for (i, unit) in name.encode_utf16().enumerate() {
            mii[at + 2 * i..at + 2 * i + 2].copy_from_slice(&unit.to_le_bytes());
        }
    }
    (mii[0x2E], mii[0x2F]) = (0x40, 0x40);
    mii
}

/// The checksum that goes with a Mii's data where titles keep both: CRC-16 with the
/// polynomial 0x1021, starting from zero, most significant bit first.
pub fn checksum(data: &[u8]) -> u16 {
    data.iter().fold(0u16, |mut crc, &byte| {
        crc ^= u16::from(byte) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 {
                (crc << 1) ^ 0x1021
            } else {
                crc << 1
            };
        }
        crc
    })
}

/// A level-3 RomFS image with one file, `name`, in its root, holding `data`. Each of the two
/// hash tables has one bucket, so whatever a name hashes to it is found.
pub fn level3(name: &str, data: &[u8]) -> Vec<u8> {
    const NONE: u32 = 0xFFFF_FFFF;
    let mut units: Vec<u8> = name.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let name_len = units.len() as u32;
    units.resize(units.len().next_multiple_of(4), 0);
    // The root: its parent is itself; no sibling, no directory in it, its first file at 0,
    // nothing after it in its bucket, no name.
    let mut dirs = Vec::new();
    for v in [0, NONE, NONE, 0, NONE, 0] {
        dirs.extend_from_slice(&u32::to_le_bytes(v));
    }
    // The file: in the root, no sibling, data at 0 of the data area.
    let mut files = Vec::new();
    files.extend_from_slice(&0u32.to_le_bytes());
    files.extend_from_slice(&NONE.to_le_bytes());
    files.extend_from_slice(&0u64.to_le_bytes());
    files.extend_from_slice(&(data.len() as u64).to_le_bytes());
    files.extend_from_slice(&NONE.to_le_bytes());
    files.extend_from_slice(&name_len.to_le_bytes());
    files.extend_from_slice(&units);

    const HEADER: u32 = 0x28;
    let dir_hash = HEADER;
    let dir_meta = dir_hash + 4;
    let file_hash = dir_meta + dirs.len() as u32;
    let file_meta = file_hash + 4;
    let data_at = (file_meta + files.len() as u32).next_multiple_of(0x10);
    let mut image = Vec::with_capacity(data_at as usize + data.len());
    for v in [
        HEADER,
        dir_hash,
        4,
        dir_meta,
        dirs.len() as u32,
        file_hash,
        4,
        file_meta,
        files.len() as u32,
        data_at,
    ] {
        image.extend_from_slice(&v.to_le_bytes());
    }
    // Each table's one bucket points at the entry at 0 of its metadata.
    image.extend_from_slice(&0u32.to_le_bytes());
    image.extend_from_slice(&dirs);
    image.extend_from_slice(&0u32.to_le_bytes());
    image.extend_from_slice(&files);
    image.resize(data_at as usize, 0);
    image.extend_from_slice(data);
    image
}

/// The contents of the stand-in `CFL_Res.dat`: nothing but zeros. Mario Kart 7 opens the
/// archive and finds the file as it starts but had read none of it by its first race; what a
/// title that goes on to draw a Mii makes of it is **not known**.
pub fn resource() -> Vec<u8> {
    vec![0; 0x100]
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_checksum_is_the_crc_16_of_the_xmodem_kind() {
        // The check value of that CRC for "123456789".
        assert_eq!(super::checksum(b"123456789"), 0x31C3);
        assert_eq!(super::stand_in_mii()[0], 3);
    }

    use super::*;

    #[test]
    fn the_image_is_a_romfs_with_the_one_file() {
        // Behind the header of a whole RomFS, the parser of game files reads it.
        let level3 = level3(FILE, &[7; 5]);
        let mut whole = vec![0u8; 0x1000];
        whole[..4].copy_from_slice(b"IVFC");
        whole[4..8].copy_from_slice(&0x1_0000u32.to_le_bytes());
        whole[8..12].copy_from_slice(&0x40u32.to_le_bytes());
        whole[0x3C..0x44].copy_from_slice(&0x2000u64.to_le_bytes());
        whole[0x44..0x4C].copy_from_slice(&(level3.len() as u64).to_le_bytes());
        whole[0x4C..0x50].copy_from_slice(&12u32.to_le_bytes());
        whole[0x54..0x58].copy_from_slice(&0x5Cu32.to_le_bytes());
        whole.extend_from_slice(&level3);
        whole.resize(whole.len().next_multiple_of(0x200), 0);
        let romfs = kitsune_formats::romfs::RomFs::parse(&whole, 0, whole.len() as u64).unwrap();
        assert_eq!(romfs.read_file(&whole, FILE).unwrap(), vec![7; 5]);
    }
}
