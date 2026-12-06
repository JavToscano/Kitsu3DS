# ADR-013: Build everything from scratch, no upstream code

## Status
Proposed (decision made by the project owner on 2026-11-28)

## Context
SDD §1.2 recommended integrating audited upstreams. The owner decided against using other projects. K3DS-000 showed the upstream route carried unresolved legal blockers (fearkov license chain, toolchain provenance) and inherited design choices. The cost of the chosen route is a much larger engineering scope and a longer path to commercial-game compatibility.

## Decision
- Kitsu3DS does not vendor, link, submodule or port code from Pocket Native, Forge, 3dsrecomp (either), Bergamota, Azahar, Citra or any other 3DS emulator/recompiler.
- Third-party code is limited to general-purpose libraries (serde, tracing, a Vulkan/GL binding, a crypto hash) and the system toolchain (LLVM/Clang, Android NDK), each reviewed and recorded in `THIRD_PARTY_NOTICES.md`.
- Hardware behaviour is implemented from public documentation (ARM architecture reference, 3dbrew-style format and service documentation) and from our own test binaries, validated differentially against our own interpreter and, optionally, by black-box output comparison with a reference emulator run as an external program (never its source).
- The generated-code ABI is ours (ADR-003 is revised: SDD §18 `kitsune_game_*` API, not upstream's `RECOMP_ABI`).
- Contributors must not copy upstream code. Note: the K3DS-000 audit session read parts of Pocket Native, Forge, Bergamota and 3dsrecomp source; people wanting strict clean-room separation should not rely on that session's author for implementation of the same subsystems without review.

## Amendment 2026-12-06: reading upstream source for ideas
The owner allowed reading Pocket Native's source to learn how it handles graphics. What does
not change: nothing is copied, vendored or ported, and what Kitsu3DS does is written here from
the idea. Pocket Native is Rust too, so the risk of a copy is real; to keep the distance, its
source is read into descriptions of techniques in prose (no code, shaders or data layouts
carried over), and the implementation is written from those descriptions and from the public
hardware documentation. The clone is kept outside this repository. This covers Pocket Native
only; the other projects named above stay as they were.

The same day the owner asked for Azahar to be read as well, to look for further improvements.
The same rules hold, and more strictly: Azahar is under the GPL, so nothing of it may enter
this repository in any form; it is read into prose descriptions by a reader that reports no
code, and what Kitsu3DS does is checked against the public hardware documentation before it is
written. Citra and the rest stay as they were.

## Alternatives
Upstream integration (ADR-002): faster, rejected by the owner.

## Consequences
- Blockers B2, B3, B6 disappear. B1 (generated code loading on Android), B4 (Thor display) and B5 remain.
- Correctness risk moves to us: instruction semantics, timing, services and GPU all need our own tests.
- Sequence follows SDD milestone dependency order, but each stage is built and tested in isolation first (interpreter before recompiler).

## Validation
Dependency and license policy in CI; per-subsystem differential tests; review that no file derives from upstream code.
