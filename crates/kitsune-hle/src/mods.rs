//! Files of the game replaced by the user's: a folder whose `romfs` holds files with the
//! paths of those of the game, each read in place of the game's.
//!
//! A title reads its RomFS as one image and finds the files in it itself, by the tables at
//! its start (3dbrew, "RomFS": each file's entry holds where its data is, counted from the
//! start of the file data, and how long it is). So the image the title is given is the
//! game's with two changes: the entries of the files replaced say that their data is past
//! the end of the image, with the new length, and what is read from there comes from the
//! user's files. Nothing of the game's file is changed on disk. Only files the game has are
//! replaced: one it does not have would need its tables built anew.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::{Arc, Mutex};

use kitsune_errors::{ErrorKind, KitsuneError, Result};
use kitsune_formats::ReadAt;
use kitsune_formats::romfs::RomFs;

/// Replacement data starts on a multiple of this, as the game's files do.
const ALIGN: u64 = 16;

/// The game's file with the user's files laid over its RomFS.
pub struct Layered {
    game: Arc<dyn ReadAt + Send + Sync>,
    /// Where what is past the game's image starts.
    end: u64,
    /// The entries changed: where, and the 16 bytes (offset and size) that go there. In order.
    entries: Vec<(u64, [u8; 16])>,
    /// The user's files: where each starts past the image, its length and the file. In order.
    files: Vec<(u64, u64, Mutex<File>)>,
    len: u64,
}

impl Layered {
    /// Lays the files under `folder/romfs` over the RomFS `romfs` of `game`. Returns the
    /// source to read the image from, the image's new size and how many files are replaced;
    /// `None` if there is none.
    pub fn over(
        game: Arc<dyn ReadAt + Send + Sync>,
        romfs: &RomFs,
        folder: &Path,
    ) -> Option<(Arc<Self>, u64, usize)> {
        let root = folder.join("romfs");
        if !root.is_dir() {
            return None;
        }
        let end = romfs.level3_offset + romfs.level3_size;
        let mut at = end.next_multiple_of(ALIGN);
        let (mut entries, mut files) = (Vec::new(), Vec::new());
        for file in &romfs.files {
            let Ok(mut theirs) = File::open(root.join(&file.path)) else {
                continue;
            };
            let Ok(size) = theirs.seek(SeekFrom::End(0)) else {
                continue;
            };
            let mut entry = [0u8; 16];
            entry[..8].copy_from_slice(&(at - romfs.data_offset).to_le_bytes());
            entry[8..].copy_from_slice(&size.to_le_bytes());
            entries.push((file.entry + 8, entry));
            files.push((at, size, Mutex::new(theirs)));
            at = (at + size).next_multiple_of(ALIGN);
        }
        if files.is_empty() {
            return None;
        }
        entries.sort_by_key(|e| e.0);
        let count = files.len();
        let layered = Self {
            game,
            end,
            entries,
            files,
            len: at,
        };
        Some((Arc::new(layered), at - romfs.level3_offset, count))
    }
}

impl ReadAt for Layered {
    fn len(&self) -> u64 {
        self.len
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<()> {
        let failed = |what: &str| KitsuneError::new(ErrorKind::InternalError, what.to_string());
        let stop = offset
            .checked_add(buf.len() as u64)
            .filter(|&stop| stop <= self.len)
            .ok_or_else(|| failed("read past the end of the game with its replaced files"))?;
        // The part inside the game's file, with the entries changed written over it.
        let inside = (self.end.min(stop).saturating_sub(offset)) as usize;
        if inside > 0 {
            self.game.read_at(offset, &mut buf[..inside])?;
            let from = self.entries.partition_point(|e| e.0 + 16 <= offset);
            for (at, bytes) in &self.entries[from..] {
                if *at >= offset + inside as u64 {
                    break;
                }
                // The part of the 16 bytes that falls in what was read.
                let first = offset.max(*at);
                let last = (offset + inside as u64).min(at + 16);
                buf[(first - offset) as usize..(last - offset) as usize]
                    .copy_from_slice(&bytes[(first - at) as usize..(last - at) as usize]);
            }
        }
        // The part past it: the user's files, and zeros between them.
        let (past, start) = (&mut buf[inside..], offset.max(self.end));
        past.fill(0);
        let from = self.files.partition_point(|f| f.0 + f.1 <= start);
        for (at, size, file) in &self.files[from..] {
            if *at >= stop {
                break;
            }
            let first = start.max(*at);
            let last = stop.min(at + size);
            if first >= last {
                continue;
            }
            let mut file = file
                .lock()
                .map_err(|_| failed("a replaced file's lock is poisoned"))?;
            file.seek(SeekFrom::Start(first - at))
                .and_then(|_| {
                    file.read_exact(&mut past[(first - start) as usize..(last - start) as usize])
                })
                .map_err(|e| failed(&format!("cannot read a replaced file: {e}")))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kitsune_formats::testutil::build_romfs;

    #[test]
    fn a_file_of_the_user_s_is_read_in_place_of_the_game_s_and_the_rest_stay() {
        let image = build_romfs(&[
            ("a.txt", b"first".to_vec()),
            ("dir/b.bin", vec![7; 40]),
            ("dir/c.bin", vec![9; 3]),
        ]);
        let game: Arc<dyn ReadAt + Send + Sync> = Arc::new(image.clone());
        let romfs = RomFs::parse(&*game, 0, image.len() as u64).unwrap();

        let folder = std::env::temp_dir().join(format!("kitsune-mods-{}", std::process::id()));
        std::fs::create_dir_all(folder.join("romfs/dir")).unwrap();
        // Longer than the game's, and one the game does not have, which is left out.
        let theirs: Vec<u8> = (0..100u8).collect();
        std::fs::write(folder.join("romfs/dir/b.bin"), &theirs).unwrap();
        std::fs::write(folder.join("romfs/new.bin"), b"nothing").unwrap();

        let (layered, size, count) = Layered::over(game.clone(), &romfs, &folder).unwrap();
        assert_eq!(count, 1);
        assert!(size > romfs.level3_size);

        // What the title does: it reads the image and finds the files by its tables. Here
        // the parser of game files stands for it, over the image with its header as it was.
        let mut whole = vec![0u8; layered.len() as usize];
        layered.read_at(0, &mut whole).unwrap();
        let level3 = (romfs.level3_offset as usize, size as usize);
        // The parser checks the image against the size its header gives: say the new one.
        whole[0x44..0x4C].copy_from_slice(&size.to_le_bytes());
        let again = RomFs::parse(&whole, 0, whole.len() as u64).unwrap();
        assert_eq!(again.level3_size as usize, level3.1);
        assert_eq!(again.read_file(&whole, "dir/b.bin").unwrap(), theirs);
        assert_eq!(again.read_file(&whole, "a.txt").unwrap(), b"first");
        assert_eq!(again.read_file(&whole, "dir/c.bin").unwrap(), vec![9; 3]);
        assert!(again.file("new.bin").is_none());

        // Read in pieces that cut through the changed entry and the file's edges, it is the
        // same.
        for step in [1usize, 3, 7, 13] {
            let mut pieces = vec![0u8; whole.len()];
            for (i, piece) in pieces.chunks_mut(step).enumerate() {
                layered.read_at((i * step) as u64, piece).unwrap();
            }
            pieces[0x44..0x4C].copy_from_slice(&size.to_le_bytes());
            assert_eq!(pieces, whole, "in pieces of {step}");
        }
        assert!(layered.read_at(layered.len() - 1, &mut [0; 2]).is_err());

        std::fs::remove_dir_all(&folder).unwrap();
        // And with no folder, or an empty one, there is nothing to lay over.
        assert!(Layered::over(game, &romfs, &folder).is_none());
    }
}
