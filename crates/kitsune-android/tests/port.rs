//! Generating ports: from a synthetic image (always), and generating and running one from a
//! real dump kept privately in `tests/local/` (git-ignored). The real-dump test is skipped, with
//! a message, when there is no dump; a pass without the dump proves nothing about games.

use std::path::PathBuf;

use kitsune_android::port::{Stage, generate};
use kitsune_android::session::{Config, Screen, Session};
use kitsune_formats::testutil::{NcchSpec, build_ncch, build_ncsd};

/// A new, empty directory for one test.
fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("kitsune-android-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn a_file_that_is_not_a_game_is_refused_and_leaves_nothing_behind() {
    let dir = scratch("refused");
    let file = dir.join("not-a-game.bin");
    std::fs::write(&file, vec![0x55u8; 4096]).unwrap();
    let library = dir.join("ports");
    std::fs::create_dir_all(&library).unwrap();
    let result = generate(
        std::fs::File::open(&file).unwrap(),
        &library,
        &mut |_, _| {},
    );
    assert!(result.is_err());
    assert_eq!(std::fs::read_dir(&library).unwrap().count(), 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_encrypted_image_is_refused_with_its_reason() {
    let dir = scratch("encrypted");
    let image = build_ncsd(&build_ncch(&NcchSpec {
        encrypted: true,
        ..NcchSpec::default()
    }));
    let file = dir.join("game.3ds");
    std::fs::write(&file, image).unwrap();
    let error = generate(std::fs::File::open(&file).unwrap(), &dir, &mut |_, _| {}).unwrap_err();
    assert!(error.to_lowercase().contains("encrypt"), "{error}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The first `.3ds` in `tests/local/`, with the shared font next to it if there is one.
fn local_dump() -> Option<(PathBuf, Option<PathBuf>)> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/local");
    let rom = std::fs::read_dir(&dir)
        .ok()?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .find(|p| p.extension().is_some_and(|e| e == "3ds"))?;
    let font = Some(dir.join("shared_font.bin")).filter(|f| f.exists());
    Some((rom, font))
}

#[test]
fn a_real_dump_becomes_a_port_that_runs() {
    let Some((rom, font)) = local_dump() else {
        eprintln!("SKIPPED: no .3ds in tests/local/");
        return;
    };
    let library = scratch("real");
    let mut stages = Vec::new();
    let (dir, manifest) = generate(
        std::fs::File::open(&rom).unwrap(),
        &library,
        &mut |stage, _| {
            if stages.last() != Some(&stage) {
                stages.push(stage);
            }
        },
    )
    .expect("the dump becomes a port");
    assert_eq!(
        stages,
        [
            Stage::Inspect,
            Stage::Executable,
            Stage::Copy,
            Stage::Shaders,
            Stage::Finish
        ]
    );
    // The port holds the graphics programs the game's files foretell, and they are read
    // from there without going through the game data again.
    let foretold = kitsune_android::port::foretold(&dir, &mut |_, _| panic!("read again"))
        .expect("programs foretold");
    assert!(!foretold.vertex.is_empty() && !foretold.fragment.is_empty());
    // A port made before ports had them gets them when they are first asked for.
    let file = dir.join(kitsune_android::port::FORETOLD);
    let made = std::fs::read(&file).unwrap();
    std::fs::remove_file(&file).unwrap();
    assert!(kitsune_android::port::foretold(&dir, &mut |_, _| false).is_none());
    assert!(!file.exists());
    assert_eq!(
        kitsune_android::port::foretold(&dir, &mut |_, _| true),
        Some(foretold)
    );
    assert_eq!(std::fs::read(&file).unwrap(), made);
    // They are linked for this machine's graphics driver once, where it gives linked
    // programs back.
    let mut steps = 0;
    let linked = kitsune_android::port::compile(&dir, &mut |_, _| {
        steps += 1;
        true
    });
    assert_eq!(steps, if linked > 0 { linked + 1 } else { 0 });
    assert_eq!(
        kitsune_android::port::compile(&dir, &mut |_, _| panic!("linked again")),
        0
    );
    assert!(!manifest.title.is_empty());
    assert!(manifest.rom_size <= std::fs::metadata(&rom).unwrap().len());
    assert_eq!(
        std::fs::metadata(dir.join("rom.3ds")).unwrap().len(),
        std::fs::metadata(&rom).unwrap().len()
    );
    assert!(dir.join("port.json").exists());
    assert_eq!(dir.join("icon.png").exists(), manifest.has_icon);
    if manifest.has_icon {
        // The icon is kept enlarged: a PNG states its size right after its first chunk's name.
        let side = |png: &[u8]| {
            (
                u32::from_be_bytes(png[16..20].try_into().unwrap()),
                u32::from_be_bytes(png[20..24].try_into().unwrap()),
            )
        };
        let made = std::fs::read(dir.join("icon.png")).unwrap();
        let large = 48 * kitsune_android::icon::FACTOR;
        assert_eq!(side(&made), (large, large));
        // And a port can have it written again from its own game data.
        std::fs::write(dir.join("icon.png"), b"old").unwrap();
        assert_eq!(kitsune_android::port::refresh_icon(&dir), Ok(true));
        assert_eq!(std::fs::read(dir.join("icon.png")).unwrap(), made);
        if let Ok(out) = std::env::var("KITSUNE_ICON_OUT") {
            std::fs::write(out, &made).unwrap();
        }
    }

    // The port runs: a few seconds in, both screens have an image and sound can be pulled.
    let mut session = Session::start(
        Config {
            rom: dir.join("rom.3ds"),
            shared_font: font,
            save_file: Some(dir.join("save.bin")),
            state: None,
            mods: None,
            scale: 0,
        },
        48_000,
    )
    .expect("the port starts");
    session.set_speed(4);
    let mut pixels = vec![0u8; 400 * 240 * 4];
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    let mut size = None;
    while size.is_none() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(100));
        size = session.copy_frame(Screen::Top, &mut pixels);
        assert_eq!(session.status().stopped, None);
    }
    assert_eq!(size, Some((400, 240)));
    let mut sound = vec![0i16; 960];
    session.render_audio(&mut sound);

    // A state saved while running can be loaded again.
    let state = dir.join("states/slot1.state");
    session.save_state(&state);
    let saved = (0..100).any(|_| {
        std::thread::sleep(std::time::Duration::from_millis(50));
        session.status().notice.as_deref() == Some("saved")
    });
    assert!(saved && state.exists());
    session.load_state(&state);
    let loaded = (0..100).any(|_| {
        std::thread::sleep(std::time::Duration::from_millis(50));
        session.status().notice.as_deref() == Some("loaded")
    });
    assert!(loaded);
    assert_eq!(session.status().stopped, None);
    session.stop();
    let _ = std::fs::remove_dir_all(&library);
}
