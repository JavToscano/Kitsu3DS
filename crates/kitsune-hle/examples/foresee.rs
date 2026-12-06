//! Says which graphics programs a game's files foretell, and how many of those a run of the
//! game really asked for are among them: `foresee <dump.3ds> [folder of sources]`, the
//! folder holding one file per program as `kitsune-gl` keeps them. A development aid.

use kitsune_formats::SeekSource;
use kitsune_formats::ncch::Ncch;
use kitsune_formats::ncsd::Ncsd;
use kitsune_formats::{ReadAt, unpack};
use kitsune_gpu::pica::foresee::Foreseer;
use std::collections::BTreeSet;

/// The fragment shader of a kept source file, from its first uniform on (what comes before
/// is the renderer's).
fn fragment_of(bytes: &[u8]) -> Option<String> {
    stage_of(bytes, 0x8B30, "uniform vec4 u[")
}

/// The shader of kind `wanted` in a kept source file, from the first `start` on.
fn stage_of(bytes: &[u8], wanted: u32, start: &str) -> Option<String> {
    let mut rest = bytes.strip_prefix(b"KITSUSH1").unwrap_or(bytes);
    while rest.len() >= 8 {
        let kind = u32::from_le_bytes(rest[..4].try_into().ok()?);
        let len = u32::from_le_bytes(rest[4..8].try_into().ok()?) as usize;
        let text = std::str::from_utf8(rest.get(8..8 + len)?).ok()?;
        if kind == wanted {
            return text.find(start).map(|at| text[at..].to_string());
        }
        rest = &rest[8 + len..];
    }
    None
}

fn main() {
    let mut args = std::env::args().skip(1);
    let path = args
        .next()
        .expect("usage: foresee <dump> [folder of sources]");
    let src = SeekSource::new(std::fs::File::open(path).expect("cannot open dump"))
        .expect("cannot measure dump");
    let ncsd = Ncsd::parse(&src).expect("not an NCSD image");
    let ncch =
        Ncch::parse(&src, ncsd.partition(0).expect("no partition 0").offset).expect("bad NCCH");
    let romfs = ncch.romfs(&src).expect("no readable RomFS");
    let started = std::time::Instant::now();
    let mut foreseer = Foreseer::default();
    let mut programs = BTreeSet::new();
    let mut materials = 0;
    let (mut vertex, mut shader_files) = (BTreeSet::new(), 0);
    // The game's own code holds lists too: what it draws without a model.
    if let Ok(code) = ncch.code(&src) {
        let before = programs.len();
        materials += foreseer.fragment_programs(&code, &mut programs);
        println!("code: {} programs", programs.len() - before);
    }
    for f in &romfs.files {
        let mut data = vec![0u8; f.size as usize];
        src.read_at(f.offset, &mut data)
            .expect("cannot read a file");
        unpack::each_piece(&data, &mut |piece| {
            materials += foreseer.fragment_programs(piece, &mut programs);
            shader_files += foreseer.vertex_programs(piece, &mut vertex);
            foreseer.note(piece);
        });
    }
    println!(
        "{materials} materials, {} distinct fragment programs, {:.1} s",
        programs.len(),
        started.elapsed().as_secs_f64()
    );
    println!(
        "{shader_files} shader files, {} distinct vertex programs",
        vertex.len()
    );
    let near = vertex.len();
    let started = std::time::Instant::now();
    foreseer.every_vertex_program(&mut vertex);
    println!(
        "with every mesh's constants: {} distinct vertex programs ({near} from a shader's own file), {:.1} s",
        vertex.len(),
        started.elapsed().as_secs_f64()
    );
    let Some(folder) = args.next() else { return };
    let asked_vertex: BTreeSet<String> = std::fs::read_dir(&folder)
        .expect("cannot list the folder")
        .flatten()
        .filter_map(|e| stage_of(&std::fs::read(e.path()).ok()?, 0x8B31, "layout(location"))
        .filter(|s| s.contains("uniform vec4 c[96]"))
        .collect();
    println!(
        "asked for: {} vertex programs, {} foretold",
        asked_vertex.len(),
        asked_vertex.iter().filter(|s| vertex.contains(*s)).count()
    );
    let asked: BTreeSet<String> = std::fs::read_dir(folder)
        .expect("cannot list the folder")
        .flatten()
        .filter_map(|e| fragment_of(&std::fs::read(e.path()).ok()?))
        .collect();
    let lit = |s: &&String| !s.contains("vec4 s8 = vec4(0.0);");
    let hit = asked.iter().filter(|s| programs.contains(*s)).count();
    let unlit: Vec<&String> = asked.iter().filter(|s| !lit(s)).collect();
    let unlit_hit = unlit.iter().filter(|s| programs.contains(**s)).count();
    println!(
        "asked for: {} fragment programs, {hit} foretold; without lighting {}, {unlit_hit} foretold",
        asked.len(),
        unlit.len()
    );
    if let Some(dir) = args.next() {
        for (i, s) in asked_vertex
            .iter()
            .filter(|s| !vertex.contains(*s))
            .enumerate()
        {
            let _ = std::fs::write(format!("{dir}/vmissed-{i}.vert"), s);
        }
        for (i, s) in vertex.iter().enumerate() {
            let _ = std::fs::write(format!("{dir}/vforetold-{i}.vert"), s);
        }
        for (i, s) in unlit.iter().filter(|s| !programs.contains(**s)).enumerate() {
            let _ = std::fs::write(format!("{dir}/missed-{i}.frag"), s);
        }
        for (i, s) in programs.iter().enumerate() {
            let _ = std::fs::write(format!("{dir}/foretold-{i}.frag"), s);
        }
    }
}
