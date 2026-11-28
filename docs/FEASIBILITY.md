# Technical Feasibility (K3DS-000)

Status: **Conditional pass, not yet gated.** Source-level evidence supports the plan. Nothing has been executed on Android or on an AYN Thor Max. See §8 for what must happen before K3DS-001 starts.

Evidence base: [UPSTREAM_AUDIT.md](UPSTREAM_AUDIT.md). Items are marked Verified / Claimed / Pending in the same way.

## 1. Can a recompiled homebrew run in our own Android app?

Likely yes via Pocket Native, **Pending device validation.**
- Verified: Pocket Native has an Android NativeActivity (`android/`), loads recompiled `title.so` through `libloading`, and has an AAudio + GLES + `Presentation` second-screen path.
- Claimed: it runs on the AYN Thor, Retroid and Anbernic Android handhelds.
- Not demonstrated by us: build for `aarch64-linux-android`, install, launch, load an artifact.

## 2. Android native executable and library loading

Background (from general Android platform knowledge; **must be validated on device**, not asserted as fact for this project):
- Apps targeting API 29+ cannot `execve()` files from their writable home directory under SELinux policy.
- Shared libraries are the supported code-loading path: `System.loadLibrary`/`dlopen` from `nativeLibraryDir` (APK-installed) works. Loading a `.so` from private writable storage has historically worked via `dlopen` but is policy-sensitive, and Android 14+ adds read-only enforcement for dynamically loaded dex/jar and restrictions are tightening.
- Google Play has policies on downloading executable code.

Observed upstream approaches:

| Approach | Used by | Mechanism | Risk |
|---|---|---|---|
| A. `linker64 <exe>` from `filesDir` | Forge | `ProcessBuilder("/system/bin/linker64", exe, ...)` | Behavior depends on SELinux policy/ROM; works on Forge's tested device (Claimed) |
| B. Ship tools as `lib*.so` in `jniLibs`, `useLegacyPackaging=true` | Bergamota | Extracted to `nativeLibraryDir` and executed from there | Most conventional; toolchain size inflates the APK |
| C. `dlopen` generated `title.so` from private storage | Pocket Native + Forge output | `libloading::Library::new` | Same policy sensitivity as A for the generated artifact |

**Our plan (ADR-005, ADR-008):** prefer B for the compiler toolchain; for generated artifacts, load only from app-private storage after manifest + SHA-256 + ABI checks, and keep A/C behind a runtime capability probe with an explicit failure mode ("device blocks execution of generated code") instead of silent fallback. Whether C is acceptable on the Thor Max under its Android build is the **primary gating experiment**.

Exit-gate consequence: if C is blocked on the reference device and there is no allowed alternative, on-device recompilation cannot meet SDD FR-007/FR-008 and the strategy must change to remote compilation or pre-built per-game packaging.

## 3. On-device compiler toolchain

- Forge ships Clang/LLD 22 + sysroot (Claimed ARM64-Android build, tarball external). Bergamota ships Zig (Clang-based) as `libzig.so`.
- Redistribution: LLVM is Apache-2.0 with LLVM exceptions (redistributable). The Android sysroot's origin is not documented by Forge; if derived from the NDK, each component's license must be checked. **Unresolved** until we build our own toolchain recipe.
- Resource risk (SDD risk table): game C output is large; Forge reports "large games can take a while". No numbers measured. **Pending.**
- Zig is an alternative single-binary compiler; evaluate in K3DS-005, not now.

## 4. Isolated player process

Feasible in principle; benefit uncertain.
- Android supports `android:process` for a separate app process. The `isolatedProcess` flag gives a much tighter sandbox but removes access to most app resources; generated native code plus GLES/AAudio/`Presentation` needs windowing, input and storage access that an isolated service does not have by default.
- A separate non-isolated process gives crash containment and a clean lifetime for the display/GL context but **not** a security boundary (same UID).
- Recommendation: K3DS-002 uses a separate `:player` process for crash containment (cheap to add early); a stronger sandbox is a post-MVP investigation (ADR-008). Pending: confirm the second-display `Presentation` works from a non-main process.

## 5. Physical dual screen

- Verified design in Pocket Native (`SecondScreen.java`): first display with different id than the activity's, `Presentation` + `SurfaceView` -> `ANativeWindow` -> renderer.
- Pending: whether the AYN Thor Max exposes its bottom panel as a standard secondary `Display` (needs `adb shell dumpsys display` on the device), touch routing, behavior when the display disconnects, and whether `Presentation` shows when the app is in the background.

## 6. Redistributable homebrew fixture

Requirement: legally redistributable, small, deterministic, exercises CPU + memory + GPU + input + audio paths in stages.

Candidates (none confirmed, license of each must be read before use):
1. A purpose-built **synthetic ARM test binary** we author ourselves (no dependency, our license, tests CPU/memory only). Good for the PoC gate.
2. libctru/devkitPro example programs built with devkitARM (libctru is zlib-licensed, devkitPro examples are generally permissive). Needs a devkitARM toolchain on the build host; output is `.3dsx`. Recompiler support for `.3dsx` is Claimed by `nathsou/3dsrecomp` but **not verified** for Pocket Native's recompiler (its README/docs mention `.3ds`/CCI inputs; check `recompiler/src/image.rs`/`rom.rs`).

Selected for the PoC: option 1 first, option 2 after the loader path is proven. Not yet implemented.

First commercial target: **not selected**. The SDD says to decide after the audit. Data needed: Pocket Native's compatibility entries are community reports (Claimed). The best-evidenced candidates in the audit are Super Mario 3D Land (listed in both Pocket Native and `nathsou/3dsrecomp`, plus tested in Forge) and Pokémon Omega Ruby/Alpha Sapphire (Pocket Native "showcase", Bergamota target). Recommend deciding after we can test on the Thor Max. Pending user input.

## 7. Smallest functional proof of concept

Goal: a Kitsu3DS-owned Android APK that loads and runs one recompiled artifact on the Thor Max.

Steps, each with a pass/fail check:
1. Install `aarch64-linux-android` Rust target and pin NDK. *Check:* `cargo build --target aarch64-linux-android -p recomp-abi --features load` succeeds. (Pending.)
2. Build Pocket Native's `android` crate to `libpocketnative.so` with a minimal Gradle shell. *Check:* APK installs. (Pending.)
3. Host-side: use `recomp3ds` to recompile a synthetic fixture to C, compile with the NDK clang for aarch64, produce `title.so`. *Check:* artifact loads via `recomp_abi::Library::open` in a host-side test on Linux ARM64 or via instrumentation on device. (Pending.)
4. On device: `adb push` the artifact to app-private storage, load it, run until the guest exits, report structured result over JNI. *Check:* exit code and register state asserted. (Pending.)
5. Repeat step 4 with the Thor Max secondary display to prove surface routing. (Pending.)

On-device compilation (Forge-style) is deliberately a later experiment because step 4 already tests the loading restriction that gates it.

## 8. Critical blockers and open questions

| # | Item | Severity | Needs |
|---|---|---|---|
| B1 | Whether a generated `.so` can be loaded from app-private storage on the Thor Max Android build | Critical | Device test |
| B2 | `fearkov/3dsrecomp` has no license file; Pocket Native's MIT claim over it depends on fearkov's grant | Critical (legal) | Written confirmation from the author, or counsel |
| B3 | Toolchain redistribution (sysroot origin, Clang 22 build recipe) | High | Build our own recipe from NDK/LLVM sources and record licenses |
| B4 | Thor Max secondary display API shape | High | `dumpsys display` on the device |
| B5 | Google Play viability | Medium | Policy review. SDD already says do not assume Play |
| B6 | Pocket Native transitive dependency license review | Medium | `cargo deny`/metadata run |
| B7 | ABI divergence between SDD §18 and upstream `RECOMP_ABI 7` | Medium | ADR-003 |

## 9. Gate decision

- Licensing feasibility: **unresolved** (B2, B3).
- Native-execution feasibility: **unresolved** (B1), but the path is plausible and well-evidenced in source.
- The SDD says not to proceed to full implementation while these are unresolved. This document therefore recommends **not starting K3DS-001 implementation** until B1 and B2 have an answer, while permitting the zero-risk scaffolding in `K3DS-001-PLAN.md` that does not depend on them (workspace, CI, docs).

## 10. Update 2026-11-28
Owner decision (ADR-013): no upstream code. B2, B3, B6 are void. Open: B1, B4, B5, B7 (B7 now means defining our own ABI). The upstream findings remain useful only as background on what Android allows.
