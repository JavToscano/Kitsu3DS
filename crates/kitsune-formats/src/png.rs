//! A minimal PNG encoder (8-bit RGBA, stored/uncompressed deflate), enough to inspect images.

const SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for &x in data {
        a = (a + u32::from(x)) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let mut body = kind.to_vec();
    body.extend_from_slice(data);
    out.extend_from_slice(&body);
    out.extend_from_slice(&crc32(&body).to_be_bytes());
}

/// Encodes `rgba` (`width * height * 4` bytes, row-major, top row first) as a PNG file.
///
/// Panics if `rgba` does not have the expected length.
pub fn encode_rgba(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    assert_eq!(
        rgba.len(),
        width as usize * height as usize * 4,
        "pixel buffer size mismatch"
    );
    // Each scanline is prefixed with filter type 0 (none).
    let mut raw = Vec::with_capacity(rgba.len() + height as usize);
    for row in rgba.chunks(width as usize * 4) {
        raw.push(0);
        raw.extend_from_slice(row);
    }
    // zlib stream made of stored deflate blocks.
    let mut z = vec![0x78, 0x01];
    let mut blocks = raw.chunks(65_535).peekable();
    if blocks.peek().is_none() {
        z.extend_from_slice(&[1, 0, 0, 0xFF, 0xFF]);
    }
    while let Some(block) = blocks.next() {
        z.push(u8::from(blocks.peek().is_none()));
        z.extend_from_slice(&(block.len() as u16).to_le_bytes());
        z.extend_from_slice(&(!(block.len() as u16)).to_le_bytes());
        z.extend_from_slice(block);
    }
    z.extend_from_slice(&adler32(&raw).to_be_bytes());

    let mut out = SIGNATURE.to_vec();
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]); // 8 bits, RGBA, deflate, adaptive filter, no interlace
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &z);
    chunk(&mut out, b"IEND", &[]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reads the PNG back: validates the signature and every CRC, and inflates the stored blocks.
    fn decode(png: &[u8]) -> (u32, u32, Vec<u8>) {
        assert_eq!(&png[..8], &SIGNATURE);
        let (mut pos, mut size, mut idat) = (8, (0, 0), Vec::new());
        loop {
            let len = u32::from_be_bytes(png[pos..pos + 4].try_into().unwrap()) as usize;
            let body = &png[pos + 4..pos + 8 + len];
            let crc = u32::from_be_bytes(png[pos + 8 + len..pos + 12 + len].try_into().unwrap());
            assert_eq!(crc32(body), crc, "chunk CRC");
            match &body[..4] {
                b"IHDR" => {
                    size = (
                        u32::from_be_bytes(body[4..8].try_into().unwrap()),
                        u32::from_be_bytes(body[8..12].try_into().unwrap()),
                    )
                }
                b"IDAT" => idat.extend_from_slice(&body[4..]),
                b"IEND" => break,
                _ => {}
            }
            pos += 12 + len;
        }
        assert_eq!(&idat[..2], &[0x78, 0x01]);
        let (mut p, mut raw) = (2, Vec::new());
        loop {
            let last = idat[p] & 1 == 1;
            let n = u16::from_le_bytes([idat[p + 1], idat[p + 2]]) as usize;
            assert_eq!(u16::from_le_bytes([idat[p + 3], idat[p + 4]]), !(n as u16));
            raw.extend_from_slice(&idat[p + 5..p + 5 + n]);
            p += 5 + n;
            if last {
                break;
            }
        }
        assert_eq!(
            u32::from_be_bytes(idat[p..p + 4].try_into().unwrap()),
            adler32(&raw),
            "Adler-32"
        );
        (size.0, size.1, raw)
    }

    #[test]
    fn known_checksums() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(adler32(b"Wikipedia"), 0x11E6_0398);
    }

    #[test]
    fn round_trips_pixels() {
        let rgba: Vec<u8> = (0..4 * 3 * 4).map(|i| i as u8).collect();
        let (w, h, raw) = decode(&encode_rgba(4, 3, &rgba));
        assert_eq!((w, h), (4, 3));
        let pixels: Vec<u8> = raw
            .chunks(4 * 4 + 1)
            .flat_map(|row| {
                assert_eq!(row[0], 0, "filter type none");
                row[1..].to_vec()
            })
            .collect();
        assert_eq!(pixels, rgba);
    }

    #[test]
    fn large_images_use_several_deflate_blocks() {
        let rgba = vec![200u8; 200 * 200 * 4];
        let (_, _, raw) = decode(&encode_rgba(200, 200, &rgba));
        assert_eq!(raw.len(), 200 * (200 * 4 + 1));
    }
}
