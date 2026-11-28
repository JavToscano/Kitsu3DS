# K3DS-001 Implementation Plan (Project Foundation)

Prerequisite gate: FEASIBILITY.md §9. Tasks marked **(gate-free)** do not depend on blockers B1/B2 and may start now. Tasks marked **(after gate)** wait.

## Increment 1 (gate-free): workspace and docs
1. `rust-toolchain.toml` pinned (candidate: the version used in the audit, 1.100.0; confirm against upstream's `rust-version = 1.95`).
2. Root `Cargo.toml` workspace with only two crates: `kitsune-errors` (structured `KitsuneError`, codes, recoverable flag) and `kitsune-types` (IDs, enums from SDD §9). No other crates until needed.
3. Structured logging via `tracing` in `kitsune-core`; unit tests for error codes and type serde round-trips.
4. Create `README.md`, `AGENTS.md`, `CLAUDE.md`, `docs/ARCHITECTURE.md`, `docs/ROADMAP.md`, `docs/BUILDING.md`, `THIRD_PARTY_NOTICES.md` (empty of third-party code at this point), `LICENSE` (MIT, pending B2 confirmation of licensing scope).
5. Save the SDD as `docs/SDD.md`.
6. CI (GitHub Actions): `cargo fmt --check`, `clippy -D warnings`, `cargo test --workspace`, `cargo deny`.
Acceptance: all four commands in SDD §39.2 pass locally and in CI.

## Increment 2 (gate-free): Android shell and JNI
7. `apps/android` Gradle project, package `dev.kitsu3ds.android`, minSdk 29, Compose, `arm64-v8a` only, NDK pinned (27.2.12479018 is installed locally).
8. `kitsune-jni` cdylib: one exported function returning a JSON/struct build-info (version, ABI), with `catch_unwind` at the boundary and a test proving a panic becomes an error.
9. Gradle task invoking `cargo build --target aarch64-linux-android` (via `cargo-ndk` or a direct linker config; decide with a small spike).
Acceptance: APK installs on the device, Kotlin shows Rust's response (needs the device; mark Pending until run).

## Increment 3 (replaces the upstream hookup, see ADR-013): first own subsystem
10. `kitsune-formats`: NCSD/NCCH/ExeFS/SMDH parsers from public format documentation, with synthetic fixtures we generate, bounds/overflow checks and a fuzz target. Pure Rust, no device needed.
11. Defer `kitsune-arm` (decoder + interpreter) to K3DS-002; the interpreter comes before the recompiler so it can serve as the differential oracle.

## Risks specific to K3DS-001
- NDK/AGP/Gradle version matrix: pin and document the exact combination that builds.
- `cargo`-in-Gradle integration friction; time-box the spike to one day.

## Decisions needed from the user
1. (B2 no longer applies, see ADR-013.)
2. Provide the AYN Thor Max for B1/B4 (one `adb` session) or confirm another reference device.
3. Confirm the first commercial target.
