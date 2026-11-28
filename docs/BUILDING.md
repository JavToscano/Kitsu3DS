# Building

Host requirements: rustup (toolchain auto-installs from `rust-toolchain.toml`).

```bash
cargo build --workspace
cargo test --workspace
```

Android (not yet scaffolded): NDK 27.2.12479018 is the candidate; versions are pinned after K3DS-001 validation.
