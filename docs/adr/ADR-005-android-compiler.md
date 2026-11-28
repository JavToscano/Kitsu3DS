# ADR-005: Android-native compiler strategy

## Status
Proposed

## Context
Upstream shows two Android approaches: Forge copies Clang/LLD 22 from assets into `filesDir` and runs its engine via `/system/bin/linker64`; Bergamota ships Zig as `libzig.so` in `jniLibs` with `useLegacyPackaging=true`. Neither has verified provenance of the toolchain build in the repos we read. Android restricts `execve` from app data directories.

## Decision
Ship the toolchain executables as `lib*.so` in `jniLibs` (Bergamota's pattern), installed under `nativeLibraryDir`, with a manifest of SHA-256 hashes verified at install. Build the toolchain ourselves from a recorded recipe. Keep the Forge `linker64` method only as a probed fallback, off by default.

## Alternatives
- Forge's copy + `linker64`: ROM/policy dependent.
- Remote-only compilation: removes the offline requirement (SDD §8.4), so it remains an option only if B1 fails.

## Consequences
Larger APK; need a reproducible LLVM/NDK recipe and license inventory (blocker B3).

## Validation
Compile a trivial C file to an aarch64 `.so` on the Thor Max from inside the app; measure time and peak memory for the fixture (Pending).
