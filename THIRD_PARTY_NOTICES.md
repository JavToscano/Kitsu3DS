# Third-Party Notices

No third-party 3DS emulator or recompiler code is included (see docs/adr/ADR-013-from-scratch.md).

General-purpose Rust crates resolved through `Cargo.lock`:

| Crate | Used by | Purpose | License |
|---|---|---|---|
| serde, serde_json | kitsune-types | serialization | MIT OR Apache-2.0 |
| sha2 | kitsune-formats | streaming SHA-256 of source files | MIT OR Apache-2.0 |
| minifb | kitsune-hle (dev, `play` example) | development-only window, keyboard and mouse for interactive debugging | MIT |
| cpal | kitsune-hle (dev, `play` example) | development-only sound output: each host's audio API (CoreAudio, WASAPI, ALSA) is a separate unsafe FFI surface, which the workspace forbids writing by hand | Apache-2.0 |
| glow | kitsune-gl | typed bindings for OpenGL / OpenGL ES function calls (no dependencies of its own on native targets); the renderer and the context creation are ours (docs/adr/ADR-014-opengl-renderer.md) | MIT OR Apache-2.0 OR Zlib |
| jni | kitsune-android (Android targets only) | typed wrappers for the Java virtual machine's function table, for the functions the Android app calls; writing that table by hand would be several hundred lines of unsafe declarations (docs/adr/ADR-015-android-bridge.md) | MIT OR Apache-2.0 |

Android app (`android/`), resolved by Gradle, not part of the Rust workspace:

| Library | Purpose | License |
|---|---|---|
| AndroidX Core KTX, Activity Compose | activity, file picker, window insets | Apache-2.0 |
| Jetpack Compose (ui, foundation; no Material) | the app's interface | Apache-2.0 |
| Kotlin standard library | language runtime | Apache-2.0 |
| Android Gradle Plugin, Kotlin Gradle and Compose compiler plugins, Gradle wrapper | build only | Apache-2.0 |

The app's icons and background drawings are drawn in code from our own paths. The design's
font (Nunito, SIL Open Font License) is not bundled: the system sans-serif stands in.

Licenses above are the crates' published declarations and should be re-verified with `cargo deny` once it is added to CI.
