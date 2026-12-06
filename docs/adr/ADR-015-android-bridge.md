# ADR-015: The Android app and its bridge to the Rust core

## Status
Proposed (built and run on the Android emulator of the development Mac, as a phone and with a
simulated second display; first run on an AYN Thor, where it works but below full speed)

## Context
The core is Rust; the Android interface is Kotlin with Compose (AGENTS.md). The app has to do
on the device what the development tools do on the Mac: take the user's own game dump, prepare
it, keep a library of what was prepared, and run it, on phones and on consoles with two
screens (ADR-006).

Two workspace rules get in the way:

- `unsafe_code` is forbidden workspace-wide. A function the Java virtual machine calls is a
  foreign function with an exported name, which Rust 2024 only accepts as `unsafe`.
- Third-party crates need a justification and a notices entry.

"Port" also needs a definition. ADR-005 plans compiling the game's code ahead of time on the
device. That compiler does not exist; today the game's code runs in the interpreter.

## Decision
- A new crate, `kitsune-android`, is what the app calls. It is the second crate that overrides
  the workspace lint (after `kitsune-gl`, ADR-014): `unsafe_code = "allow"`, with
  `unsafe_op_in_unsafe_fn` and Clippy's `undocumented_unsafe_blocks` denied. The `unsafe` is
  confined to `src/jni.rs` (the exported functions, the direct byte buffers the app hands
  over for frames and sound, and asking for the window behind a surface); the rest of the crate is safe Rust and builds and is tested on
  the host.
- Every exported function runs inside `catch_unwind`: a panic becomes an error value (or a
  stopped session with a message), never an unwind into the virtual machine.
- A **port** is a folder in the app's private storage, made on the device from the user's dump:
  the dump checked (a decrypted cartridge image whose executable loads) and
  copied up to the end of its last partition, its icon (enlarged eight times for the
  library, `src/icon.rs`), and a manifest (`port.json`: format
  version, title, product code, SHA-256 of the source, `"execution": "interpreter"`). The
  manifest's `format` number lets a later version of the app ask for a port to be generated
  again; that is where compiled code will go when ADR-005 is implemented. The app says plainly
  that today a port runs in the interpreter.
- The port also keeps what running the game makes and is slow to make again: the programs
  linked on the graphics card (`programs/`, one file each as the driver gives it back,
  named by a sum of its source, the driver's name and version and this renderer's). The
  driver of the Thor takes about 90 ms to link one from source and a scene needs twenty; a
  kept one is taken back in under a millisecond. A file the driver refuses (another driver
  version) is deleted and made again. Translated game code is not kept: translating costs
  milliseconds per session (ADR-016).
- A program that is not in the port yet is linked on another thread (two of them, each with
  a context that shares the renderer's objects) and the draws that need it are left out
  until it is there. The alternative, linking where the draw is, stopped the game for one
  to two seconds whenever a scene brought its twenty programs. What is left out shows a
  moment late, once in the life of a port.
- A kept program is one stage of a draw (its vertex program, or its fragment program), not
  the pair: the renderer joins them when it draws (ADR-014), so what a game needs kept
  grows with its materials plus its meshes' shaders, not with their combinations.
- Next to each linked program the port keeps its source (`programs/src/`), which no driver
  change spoils. When a game is opened, the sources this driver has not linked (a new
  driver, a new version of the app) are all linked before the first frame, on the same two
  threads, and the app shows how many are done. Linked programs of another driver are
  deleted; a source not used for 90 days is too. Shipping programs with the app is not
  possible: their source is derived from the game, and a linked one belongs to one driver.
- Per game, the user chooses how the two screens are laid out. "Automático" (the default) is
  one screen on each display where there are two and stacked otherwise; any other choice is
  obeyed on a device with two displays too, with the whole game on one of them.
- A game runs in a **session**: one thread owns the kernel, the interpreter and the renderer
  (OpenGL ES through `kitsune-gl`, or the software rasteriser); the app sends input and
  commands (pause, speed, save and load state) and copies out finished frames and sound.
  With OpenGL ES each screen of the game is a `SurfaceView` whose surface the app hands to
  the session (`sessionSurface`); the renderer's presenting thread draws the finished
  screens on them. Frames go
  through memory (RGBA into a bitmap the app draws) only in software, and now and then for
  the pictures of saved states.
- The app (`android/`, package `org.kitsu3ds.app`) is one activity drawn with Compose
  (foundation only, no Material). On a device with a second display it opens a second window
  on it (`android.app.Presentation`) and splits itself: upper screen and lower, touch screen.
  A setting swaps which physical display is which, because nothing tells the app which of the
  two is above the other.
- The library shows a game's box art when it can: the app asks a public database of covers
  (GameTDB, `art.gametdb.com`) for the picture filed under the game's product code and keeps
  it in the port's folder (`cover.jpg`). Only the product code leaves the device; a setting
  turns this off, and without a cover the title's own icon is shown. This is the app's one
  use of the network (`android.permission.INTERNET`). No cover is part of the repository
  or of the app.
- The dependency is `jni` (MIT OR Apache-2.0), only for Android targets: typed wrappers for the
  virtual machine's function table (strings, byte arrays, direct buffers, exceptions). Writing
  that table by hand would be a few hundred lines of `unsafe` declarations with no benefit.
  The app's own dependencies are AndroidX and Compose (Apache-2.0), resolved by Gradle.

## Alternatives
- A native activity drawn entirely from Rust: no library, settings or file-picker interface
  without writing a user-interface toolkit.
- UniFFI or another binding generator: a build-time code generator and a larger dependency
  tree for eight functions.
- Rendering straight to an Android surface (EGL window surface per display): faster, but two
  displays means two surfaces shared with the emulation thread's context; left for when the
  cost of going through memory is measured on a device.
- Keeping only a reference to the user's file instead of copying it: the permission to read
  it can be revoked and the file can move; a port must keep working.

## Consequences
- A second crate needs review for memory safety; its unsafe surface is one file.
- A port takes as much storage as the dump's used part (about 1.8 GB for the test game).
- Frames were first read back from the graphics card and copied twice (core to app, app to
  screen); on the Thor that cost about a third of the speed, and it was replaced by drawing on
  the app's surfaces.
- The analog stick is sent as the directional pad: the HID service does not model the circle
  pad yet.

## Validation
- Tests in `kitsune-android` (host): a file that is not a game is refused and leaves nothing
  behind; an encrypted image is refused with its reason; and, when the local test dump is
  present, it becomes a port that starts and draws (skipped without the dump).
- On the Android emulator (arm64 image on the development Mac, local): port generated from the
  dump through the system file picker, shared font imported, the game started with OpenGL ES at
  2x, on-screen controls, save and load of a state, leaving and resuming, sideways layout,
  and two-display mode with a simulated second display.
- AYN Thor (Android 13, QCS8550), driven over `adb`: both physical screens used without
  changing settings, port generated through the file picker, font imported, game started, a
  state loaded and saved, touch on the lower screen. Speed in an overworld scene: 55-57 % with
  OpenGL ES at 2x, 62 % at 1x, 50 % in software; most of the time goes in reading frames back
  and copying them (see `docs/STATUS.md`), as Consequences expected.
- AYN Thor: the cover of the test game fetched and shown in the library. The database's
  terms of use could not be read from here (its site refuses automated requests): to be
  read before any release.
- AYN Thor, kept programs: resuming the same saved state twice, the first frame took
  1981 ms the first time (1925 of them linking 21 programs) and 76 ms the second (11 ms for
  the 21 programs taken from the port, 356 KB of files). `kitsune-gl` test: programs are
  kept, taken back with the same pixels, and a spoiled file is made again.
- AYN Thor, linking on other threads: the same state resumed with nothing kept, first frame
  61 ms and full speed from the first two seconds; the picture looked at afterwards is right
  and the 21 programs are in the port. `kitsune-gl` test: draws are left out until their
  programs arrive, then drawn, and the programs are kept. Play through new scenes: Pending.
- AYN Thor, layout: with "Apiladas", 1x and touch controls "Siempre" both screens and the
  controls are on one display at the console's resolution (looked at); before, a device with
  two displays ignored the layout and the touch controls.
- Kept sources: `kitsune-gl` test (linked programs removed, sources left, all linked again
  before anything is drawn). On the AYN Thor, a state resumed with its 21 sources kept and
  no linked program: 2059 and 2211 ms for the 21 right after installing the app, the
  progress seen on screen, then a first frame of 65-69 ms; 34 ms when the driver's own
  cache still had them. After a real system update, and with a long game's programs: Pending.
- AYN Thor, programs kept by stage: a scene with nothing kept shows whole after 2.3 s (26
  programs) with no frame over 55 ms; with them kept, no frame over 55 ms either and the
  picture is the one of the build before in four scenes. Speed 1.0; one point more of GPU
  load and one or two of CPU than with pairs (`docs/STATUS.md`).
- Sound heard, sound latency, physical buttons pressed: Pending.
