//! Enlarging a title's icon for the library.
//!
//! A title carries a 48x48 icon, which the library shows several times that size. Repeating
//! pixels shows the squares and plain smoothing blurs every outline, so the icon is enlarged
//! here, once, when the port is made: each pass doubles the image and fills every new pixel by
//! interpolating along the direction in which its neighbourhood changes least (directional
//! cubic convolution, Zhou, Shen and Dong, 2012), which keeps an outline an outline.

use kitsune_formats::smdh::IconImage;

/// Side of the enlarged icon is the title's times this.
pub const FACTOR: u32 = 8;

/// How much stronger one direction's change must be for the other to be followed alone.
const DOMINANT: f32 = 1.15;

/// Source pixels repeated around the image so that every tap of a pass lands on a pixel.
const MARGIN: usize = 3;

type Pixel = [f32; 3];

fn luma(p: Pixel) -> f32 {
    0.299 * p[0] + 0.587 * p[1] + 0.114 * p[2]
}

/// The value halfway between `b` and `c` on the cubic through four equally spaced samples.
fn cubic(a: Pixel, b: Pixel, c: Pixel, d: Pixel) -> Pixel {
    let mut out = [0.0; 3];
    for (k, value) in out.iter_mut().enumerate() {
        *value = ((9.0 * (b[k] + c[k]) - a[k] - d[k]) / 16.0).clamp(0.0, 255.0);
    }
    out
}

/// Picks between two interpolations by how much the image changes along each one's
/// direction: the calmer direction alone when it is clearly calmer, a blend weighted towards
/// it otherwise.
fn pick(change_a: f32, along_a: Pixel, change_b: f32, along_b: Pixel) -> Pixel {
    if 1.0 + change_a > DOMINANT * (1.0 + change_b) {
        return along_b;
    }
    if 1.0 + change_b > DOMINANT * (1.0 + change_a) {
        return along_a;
    }
    let (wa, wb) = (
        1.0 / (1.0 + change_a.powi(5)),
        1.0 / (1.0 + change_b.powi(5)),
    );
    let mut out = [0.0; 3];
    for (k, value) in out.iter_mut().enumerate() {
        *value = (wa * along_a[k] + wb * along_b[k]) / (wa + wb);
    }
    out
}

/// A grid of pixels with coordinates that may fall outside it (the nearest pixel answers).
struct Grid {
    width: usize,
    height: usize,
    pixels: Vec<Pixel>,
}

impl Grid {
    fn at(&self, x: isize, y: isize) -> Pixel {
        let x = x.clamp(0, self.width as isize - 1) as usize;
        let y = y.clamp(0, self.height as isize - 1) as usize;
        self.pixels[y * self.width + x]
    }

    fn luma(&self, x: isize, y: isize) -> f32 {
        luma(self.at(x, y))
    }

    /// The grid with its border pixels repeated `MARGIN` times on every side.
    fn padded(&self) -> Grid {
        let (width, height) = (self.width + 2 * MARGIN, self.height + 2 * MARGIN);
        let mut pixels = Vec::with_capacity(width * height);
        for y in 0..height {
            for x in 0..width {
                pixels.push(self.at(x as isize - MARGIN as isize, y as isize - MARGIN as isize));
            }
        }
        Grid {
            width,
            height,
            pixels,
        }
    }

    /// The grid at twice the size.
    fn doubled(&self) -> Grid {
        let source = self.padded();
        let (width, height) = (source.width * 2, source.height * 2);
        let mut out = Grid {
            width,
            height,
            pixels: vec![[0.0; 3]; width * height],
        };
        for y in 0..source.height {
            for x in 0..source.width {
                out.pixels[2 * y * width + 2 * x] = source.pixels[y * source.width + x];
            }
        }
        // New pixels at the centre of four source pixels: along one diagonal or the other.
        for y in 1..source.height as isize - 2 {
            for x in 1..source.width as isize - 2 {
                let (mut down, mut up) = (0.0, 0.0);
                for j in -1..2 {
                    for i in -1..2 {
                        down +=
                            (source.luma(x + i, y + j) - source.luma(x + i + 1, y + j + 1)).abs();
                        up += (source.luma(x + i, y + j + 1) - source.luma(x + i + 1, y + j)).abs();
                    }
                }
                let along_down = cubic(
                    source.at(x - 1, y - 1),
                    source.at(x, y),
                    source.at(x + 1, y + 1),
                    source.at(x + 2, y + 2),
                );
                let along_up = cubic(
                    source.at(x - 1, y + 2),
                    source.at(x, y + 1),
                    source.at(x + 1, y),
                    source.at(x + 2, y - 1),
                );
                out.pixels[(2 * y as usize + 1) * width + 2 * x as usize + 1] =
                    pick(down, along_down, up, along_up);
            }
        }
        // The rest sit between two known pixels of a row and two of a column: along the row
        // or along the column.
        let lo = 2 * MARGIN as isize;
        for y in lo..height as isize - lo {
            for x in lo..width as isize - lo {
                if (x + y) % 2 == 0 {
                    continue;
                }
                let across = (out.luma(x - 1, y) - out.luma(x + 1, y)).abs()
                    + (out.luma(x - 3, y) - out.luma(x - 1, y)).abs()
                    + (out.luma(x + 1, y) - out.luma(x + 3, y)).abs()
                    + (out.luma(x - 2, y - 1) - out.luma(x, y - 1)).abs()
                    + (out.luma(x, y - 1) - out.luma(x + 2, y - 1)).abs()
                    + (out.luma(x - 2, y + 1) - out.luma(x, y + 1)).abs()
                    + (out.luma(x, y + 1) - out.luma(x + 2, y + 1)).abs();
                let down = (out.luma(x, y - 1) - out.luma(x, y + 1)).abs()
                    + (out.luma(x, y - 3) - out.luma(x, y - 1)).abs()
                    + (out.luma(x, y + 1) - out.luma(x, y + 3)).abs()
                    + (out.luma(x - 1, y - 2) - out.luma(x - 1, y)).abs()
                    + (out.luma(x - 1, y) - out.luma(x - 1, y + 2)).abs()
                    + (out.luma(x + 1, y - 2) - out.luma(x + 1, y)).abs()
                    + (out.luma(x + 1, y) - out.luma(x + 1, y + 2)).abs();
                let along_row = cubic(
                    out.at(x - 3, y),
                    out.at(x - 1, y),
                    out.at(x + 1, y),
                    out.at(x + 3, y),
                );
                let along_column = cubic(
                    out.at(x, y - 3),
                    out.at(x, y - 1),
                    out.at(x, y + 1),
                    out.at(x, y + 3),
                );
                out.pixels[y as usize * width + x as usize] =
                    pick(across, along_row, down, along_column);
            }
        }
        // Without the margin.
        let (inner_width, inner_height) = (self.width * 2, self.height * 2);
        let mut pixels = Vec::with_capacity(inner_width * inner_height);
        for y in 0..inner_height {
            let row = (y + 2 * MARGIN) * width + 2 * MARGIN;
            pixels.extend_from_slice(&out.pixels[row..row + inner_width]);
        }
        Grid {
            width: inner_width,
            height: inner_height,
            pixels,
        }
    }
}

/// The icon at [`FACTOR`] times its size. Alpha is kept opaque: a title's icon has none.
pub fn enlarge(icon: &IconImage) -> IconImage {
    let mut grid = Grid {
        width: icon.width as usize,
        height: icon.height as usize,
        pixels: icon
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| [f32::from(p[0]), f32::from(p[1]), f32::from(p[2])])
            .collect(),
    };
    if grid.width == 0 || grid.height == 0 || grid.pixels.len() != grid.width * grid.height {
        return IconImage {
            width: icon.width,
            height: icon.height,
            rgba: icon.rgba.clone(),
        };
    }
    let mut factor = 1;
    while factor < FACTOR {
        grid = grid.doubled();
        factor *= 2;
    }
    let mut rgba = Vec::with_capacity(grid.pixels.len() * 4);
    for p in &grid.pixels {
        rgba.extend(p.iter().map(|c| c.round().clamp(0.0, 255.0) as u8));
        rgba.push(255);
    }
    IconImage {
        width: grid.width as u32,
        height: grid.height as u32,
        rgba,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(width: u32, height: u32, pixel: impl Fn(u32, u32) -> [u8; 3]) -> IconImage {
        let mut rgba = Vec::new();
        for y in 0..height {
            for x in 0..width {
                rgba.extend(pixel(x, y));
                rgba.push(255);
            }
        }
        IconImage {
            width,
            height,
            rgba,
        }
    }

    fn at(icon: &IconImage, x: u32, y: u32) -> [u8; 3] {
        let i = ((y * icon.width + x) * 4) as usize;
        [icon.rgba[i], icon.rgba[i + 1], icon.rgba[i + 2]]
    }

    #[test]
    fn a_flat_icon_stays_flat_and_grows() {
        let big = enlarge(&image(48, 48, |_, _| [200, 30, 40]));
        assert_eq!((big.width, big.height), (48 * FACTOR, 48 * FACTOR));
        assert!(
            big.rgba
                .as_chunks::<4>()
                .0
                .iter()
                .all(|p| *p == [200, 30, 40, 255])
        );
    }

    #[test]
    fn source_pixels_are_kept_where_they_were() {
        let small = image(12, 9, |x, y| {
            [(x * 20) as u8, (y * 25) as u8, ((x ^ y) * 9) as u8]
        });
        let big = enlarge(&small);
        assert_eq!((big.width, big.height), (12 * FACTOR, 9 * FACTOR));
        for y in 0..9 {
            for x in 0..12 {
                assert_eq!(
                    at(&big, x * FACTOR, y * FACTOR),
                    at(&small, x, y),
                    "{x},{y}"
                );
            }
        }
    }

    /// A diagonal edge must come out as a diagonal edge: from one row to the next the place
    /// where it crosses moves by a pixel or so, not by a source pixel's width every so many
    /// rows as repeating pixels would.
    #[test]
    fn a_diagonal_edge_stays_a_line() {
        let small = image(16, 16, |x, y| if x > y { [255; 3] } else { [0; 3] });
        let big = enlarge(&small);
        let crossing = |y: u32| (0..big.width).find(|&x| at(&big, x, y)[0] >= 128).unwrap();
        let rows: Vec<u32> = (5 * FACTOR..11 * FACTOR).collect();
        for pair in rows.windows(2) {
            let step = crossing(pair[1]) as i32 - crossing(pair[0]) as i32;
            assert!((0..=2).contains(&step), "row {} steps {step}", pair[0]);
        }
        let (first, last) = (rows[0], rows[rows.len() - 1]);
        assert!(crossing(last) - crossing(first) >= 5 * FACTOR);
    }

    #[test]
    fn an_icon_with_a_wrong_pixel_count_is_returned_as_it_is() {
        let broken = IconImage {
            width: 48,
            height: 48,
            rgba: vec![0; 16],
        };
        assert_eq!(enlarge(&broken).rgba.len(), 16);
    }
}
