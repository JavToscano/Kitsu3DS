# Agent instructions

Source of truth: the SDD (to be saved as docs/SDD.md), docs/FEASIBILITY.md, docs/UPSTREAM_AUDIT.md, docs/adr/.

Rules (from SDD §47.2, abridged):
- Rust for new core code; Kotlin + Compose for Android UI.
- Never commit ROMs, firmware, keys, or Nintendo assets.
- Never fabricate test, compatibility, or benchmark results; mark hardware tests Pending unless run on the device.
- Write everything from scratch (ADR-013): never copy, vendor or port code from other 3DS emulators/recompilers (Pocket Native, Forge, 3dsrecomp, Bergamota, Azahar, Citra, ...). Use public documentation and our own tests. General-purpose crates need justification and a notices entry.
- No panics across FFI. Document every `unsafe` block (`unsafe_code` is forbidden workspace-wide until an ADR relaxes it per crate).
- Only create crates when needed. Stay within the assigned milestone; respect the K3DS-000 gate in docs/FEASIBILITY.md §9.
- Before finishing: `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`.

## Task completion
- After every task, report the outcome and any remaining blocker or next step to the user.
- Update `docs/STATUS.md` after every task when findings, working behavior, known issues, or the next step changed.
- After the required checks pass, commit the task's changes and push the commit to the configured upstream branch. Never include ROMs, firmware, keys, Nintendo assets, or unrelated user changes.

## No AI attribution
- Never add AI attribution anywhere: no `Co-Authored-By` trailers naming an AI, no "Generated with ..." lines, no AI mentions in commit messages, PR descriptions, code comments, docs or release notes.
- Commits and PRs are authored solely by the human developer.
