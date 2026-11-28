# ADR-001: Rust-first architecture

## Status
Proposed

## Context
SDD prefers Rust for new core code and forbids rewriting working components only for language uniformity. The audit found the primary upstream (Pocket Native) is already a Rust workspace with a Rust recompiler, so Rust-first and reuse do not conflict.

## Decision
New core crates are Rust. Kotlin/Compose for UI. C is allowed where the generated-artifact ABI requires it. Unsafe code is minimized and every block carries a `// SAFETY:` comment. Panics must not cross FFI (`catch_unwind` at every `extern "C"`/JNI entry).

## Alternatives
C++ core (Bergamota, nathsou): rejected for memory-safety and licensing reasons.

## Consequences
Upstream Pocket Native sets `panic = "unwind"`, which is required for `catch_unwind` to work. Our profile must keep unwind in the player.

## Validation
CI: clippy `-D warnings`, a lint/grep gate for undocumented `unsafe`, FFI panic test.
