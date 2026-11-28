# ADR-002: Upstream integration strategy

## Status
Superseded by ADR-013

## Context
See UPSTREAM_AUDIT.md. Pocket Native (MIT, Rust) contains runtime, GLES renderer, Android activity with dual-screen support, and a Rust recompiler emitting C. Forge is a reference with an ambiguous license and an unprovenanced binary. `nathsou/3dsrecomp` is EUPL-1.2. Azahar is GPL-3.0.

## Decision
1. Depend on `whovian64/pocket-native` at an exact pinned SHA (initially `a130b2acdf47665026d5f7c5ac2aa31100ce47fc`), as a git submodule under `third_party/pocket-native`, never tracking a branch.
2. Access it only through adapters in `native/runtime-adapter` and `native/recompiler-adapter`, so replacement is possible.
3. Do not vendor Forge, `nathsou/3dsrecomp`, or Azahar code. Study Forge and Bergamota, use Azahar as a black-box oracle.
4. Local patches live as a patch series in `third_party/patches/`, each with rationale.

## Alternatives
- Fork and diverge: higher maintenance, loses upstream fixes.
- Use `nathsou/3dsrecomp`: license and platform mismatch.
- Write our own runtime now: contradicts SDD §1.2 and the milestone gate.

## Consequences
- We inherit upstream's structure and its `RECOMP_ABI` (see ADR-003).
- ADR-012 changes: the upstream recompiler is already Rust, so "Rust recompiler migration" becomes "own the recompiler pipeline and test it", not "port from C++".
- Legal risk B2 (fearkov license) must be resolved first.

## Validation
Clean-checkout reproducible build at the pinned SHA; `cargo deny` clean; adapter-level tests; written confirmation of the upstream license chain.
