//! Reaching what is inside a game's own files: archives opened and compressed files
//! decompressed, as far down as they go.

use crate::garc::{Garc, is_garc};
use crate::lz11;

/// Deepest nesting followed.
const DEEPEST: usize = 4;

/// Calls `piece` with every piece of `data`: the files of a GARC archive, what an LZ11 stream
/// decompresses to, and so on inside those; whatever is neither is a piece as it is.
pub fn each_piece(data: &[u8], piece: &mut dyn FnMut(&[u8])) {
    look(data, 0, piece);
}

fn look(data: &[u8], depth: usize, piece: &mut dyn FnMut(&[u8])) {
    if depth < DEEPEST {
        if is_garc(data)
            && let Ok(garc) = Garc::parse(data)
        {
            for range in garc.files {
                look(&data[range], depth + 1, piece);
            }
            return;
        }
        // A file that merely starts with the stream's first byte announces a size that does
        // not fit what follows, or fails to decompress.
        if lz11::announced_size(data).is_some_and(|n| n >= data.len() / 2 && n / 64 <= data.len())
            && let Ok(plain) = lz11::decompress(data)
        {
            look(&plain, depth + 1, piece);
            return;
        }
    }
    piece(data);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_compressed_file_is_one_piece_decompressed_and_a_plain_one_is_itself() {
        let mut seen = Vec::new();
        let mut packed = vec![0x11, 9, 0, 0, 0];
        packed.extend_from_slice(b"abcdefgh");
        packed.extend_from_slice(&[0, b'i']);
        each_piece(&packed, &mut |p| seen.push(p.to_vec()));
        each_piece(b"plain", &mut |p| seen.push(p.to_vec()));
        // Starts like a stream but is not one.
        let not = [0x11, 9, 0, 0, 0x80, 0x20, 0x05];
        each_piece(&not, &mut |p| seen.push(p.to_vec()));
        assert_eq!(
            seen,
            [b"abcdefghi".to_vec(), b"plain".to_vec(), not.to_vec()]
        );
    }
}
