//! Writes a game's icons as PNG files: `icon <dump.3ds> <out-prefix> [scale]` creates
//! `<out-prefix>-large.png` (48x48) and `<out-prefix>-small.png` (24x24), enlarged with
//! nearest-neighbour by `scale` (default 1). Keep outputs from commercial games out of git.

use kitsune_formats::SeekSource;
use kitsune_formats::inspect;
use kitsune_formats::png::encode_rgba;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let (path, prefix) = (
        args.get(1).expect("usage: icon <dump> <out-prefix>"),
        args.get(2).expect("usage: icon <dump> <out-prefix>"),
    );
    let src = SeekSource::new(std::fs::File::open(path).expect("cannot open dump"))
        .expect("cannot measure dump");
    let scale: usize = args.get(3).and_then(|v| v.parse().ok()).unwrap_or(1).max(1);
    let info = inspect(&src).expect("not a readable game file");
    let smdh = info.smdh.expect("the game has no SMDH icon");
    println!("{} ({})", info.metadata.title, info.product_code);
    for (name, img) in [
        ("large", smdh.large_icon_image()),
        ("small", smdh.small_icon_image()),
    ] {
        let (w, h) = (img.width as usize * scale, img.height as usize * scale);
        let mut big = Vec::with_capacity(w * h * 4);
        for y in 0..h {
            for x in 0..w {
                let o = ((y / scale) * img.width as usize + x / scale) * 4;
                big.extend_from_slice(&img.rgba[o..o + 4]);
            }
        }
        let file = format!("{prefix}-{name}.png");
        std::fs::write(&file, encode_rgba(w as u32, h as u32, &big)).expect("cannot write PNG");
        println!("wrote {file} ({w}x{h})");
    }
}
