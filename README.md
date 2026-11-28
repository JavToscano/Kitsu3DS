# Kitsu3DS

Recompile. Transform. Play.

Native static recompilation and execution platform for Nintendo 3DS games on Android ARM64 (reference device: AYN Thor Max). Engine: Kitsune.

**Status: pre-alpha, K3DS-000 feasibility in progress.** Nothing here runs a game yet. No ROMs, firmware or keys are or will be included.

- Findings and blockers: [docs/FEASIBILITY.md](docs/FEASIBILITY.md), [docs/UPSTREAM_AUDIT.md](docs/UPSTREAM_AUDIT.md)
- Next steps: [docs/K3DS-001-PLAN.md](docs/K3DS-001-PLAN.md)
- Decisions: [docs/adr/](docs/adr/README.md)

## Build

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

Rust is pinned in `rust-toolchain.toml`. Android tooling is not set up yet.

## License

MIT (proposed, subject to the upstream licensing audit; see ADR-011).
