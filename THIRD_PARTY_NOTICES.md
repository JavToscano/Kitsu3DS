# Third-Party Notices

No third-party 3DS emulator or recompiler code is included (see docs/adr/ADR-013-from-scratch.md).

General-purpose Rust crates resolved through `Cargo.lock`:

| Crate | Used by | Purpose | License |
|---|---|---|---|
| serde, serde_json | kitsune-types | serialization | MIT OR Apache-2.0 |
| sha2 | kitsune-formats | streaming SHA-256 of source files | MIT OR Apache-2.0 |
| minifb | kitsune-hle (dev, `play` example) | development-only window, keyboard and mouse for interactive debugging | MIT |
| cpal | kitsune-hle (dev, `play` example) | development-only sound output: each host's audio API (CoreAudio, WASAPI, ALSA) is a separate unsafe FFI surface, which the workspace forbids writing by hand | Apache-2.0 |

Licenses above are the crates' published declarations and should be re-verified with `cargo deny` once it is added to CI.
