# Upstream Audit (K3DS-000)

- Audit date: 2026-11-28
- Method: GitHub API metadata, shallow clones of the default branch, source reading, and one host-side test run. **No code from these projects was copied into this repository.**
- Legend: **Verified** = observed first-hand in source/metadata this session. **Claimed** = stated by upstream docs, not reproduced by us. **Pending** = needs a device or further work.

## 1. Summary table

| Project | Exists | Default branch | Pinned SHA (HEAD at audit) | License (observed) | Language | Role for Kitsu3DS |
|---|---|---|---|---|---|---|
| [whovian64/pocket-native](https://github.com/whovian64/pocket-native) | Yes | `master` | `a130b2acdf47665026d5f7c5ac2aa31100ce47fc` | MIT (fearkov, whovian) | Rust | **Primary integration candidate** (runtime + recompiler + Android activity) |
| [hawktocomet/pocket-native-forge](https://github.com/hawktocomet/pocket-native-forge) | Yes | `main` | `f83f76cbd0b18f7e5f6a5b68c7e4f0eaf5ca4215` | `LICENSE` file reads MIT, GitHub reports `NOASSERTION` | Java/Rust | Reference for on-device build. **Do not vendor** (see §3) |
| [nathsou/3dsrecomp](https://github.com/nathsou/3dsrecomp) | Yes | `main` | `1649de2175fb5a83994917f8a9d78e44d27edbd9` | **EUPL-1.2** | C++ | Reference only. Copyleft, host targets are macOS/Linux/iOS, not Android |
| [ShiromiyaG/Bergamota](https://github.com/ShiromiyaG/Bergamota) | Yes | `master` | `21007338e0655b675ab116273e602ff7d37e28e6` | MIT (+ bundled MIT notices for fearkov's `3dsrecomp` and `zakuro`) | C++ | Reference for Android packaging and Vulkan. Experimental |
| [azahar-emu/azahar](https://github.com/azahar-emu/azahar) | Yes | `master` | `c5177f309d4f4efac669623dddeb08e2e5262da1` | **GPL-3.0** | C++ | Behavioral reference only. Never copy code |

Not in the SDD but found to be the real origin of the code: [fearkov/zakuro](https://github.com/fearkov/zakuro) (MIT, `14e5786904727f8438600741e6b74b65be5e9f42`) and [fearkov/3dsrecomp](https://github.com/fearkov/3dsrecomp) (`d143f2c51834bd89f32c0ac79465f1855d7d6f8e`, **no LICENSE file in the repo; GitHub reports no license**). `WINDROID-EMU/3dsrecomp`, named in Pocket Native's CREDITS as an intermediate fork, returns 404 (removed or renamed).

## 2. Findings that contradict or refine the SDD

1. **Two unrelated "3dsrecomp" projects exist.** The SDD points at `nathsou/3dsrecomp` (C++, EUPL-1.2). Pocket Native, Forge and Bergamota descend from `fearkov`'s Rust recompiler instead. They do not share a license. Integrating the wrong one changes our distribution obligations.
2. **Pocket Native is not only for Linux handhelds.** Its GitHub description says "R36S and other Linux handhelds", but the README and source include an Android port (`android/`, `scripts/android/`) that the README says was tested on "the AYN Thor" (Claimed; Pending on our hardware).
3. **The Rust-first goal is already largely met upstream.** Pocket Native's workspace is ~67.7k lines of Rust: ARM11 CPU/interpreter (`engine/cpu`), kernel and HLE services (`engine/core`), PICA200 + OpenGL ES (`engine/gpu`), and the recompiler (`recompiler/`, crate `recomp3ds`) which emits C. SDD §13 assumed an upstream C/C++ recompiler to be replaced "progressively in Rust"; here the upstream recompiler is Rust already. K3DS-012 should be re-scoped (see ADR-002 and ADR-012 notes).
4. **Pocket Native has no HLE service coverage gap list we can trust.** Services present in `engine/core/src/services/`: `apt, boss, cam, cecd, cfg, dsp (+aac, mixer, voices), err, frd, fs, gsp, hid, ir, ir_rst, keyboard, ldr_ro, mii_selector, nfc` and others. This is the file listing, not a verified coverage statement.
5. **Forge ships a prebuilt ARM64 executable inside the git repository** (`android/app/src/main/assets/bin/pocket-recompiler-device`, 1.1 MB ELF aarch64, not stripped) and a toolchain tarball outside git. The binary has no recorded provenance in the repo. We cannot use it without rebuilding from audited source.
6. **Forge's `vendor/pocket-native` submodule points at `hawktocomet/pocket-native`**, a different repository from `whovian64/pocket-native`. Its pinned commit was not fetched in this audit.

## 3. Per-project detail

### 3.1 Pocket Native (whovian64) — Verified unless noted
- **Workspace** (`Cargo.toml`): `engine/{common,fs,cpu,gpu,core}`, `recompiler`, `recompiler/abi`, `frontend`, `android`, `kit`. Edition 2021, `rust-version = 1.95`, MIT, `panic = "unwind"` in release.
- **Artifact format and loading.** The recompiler emits C compiled into a shared library (`title.so`). The host loads it with `libloading::Library::new(path)` in `recompiler/abi/src/lib.rs:185`, then resolves `recomp_abi`, `recomp_entries`, `recomp_entry_count`, `recomp_modules`, `recomp_module_count`, optional `recomp_fastmem`. The ABI is a C header, `recompiler/abi/recomp.h`, `RECOMP_ABI 7`; the loader accepts `OLDEST_ABI..=ABI`. The ABI is a **per-block code table + host callback table** (`Host` with read/write/interpret/lookup/svc), not the SDD's illustrative `kitsune_game_init/run/shutdown` API (SDD §18.2). Reconciling the two is an ADR-003 decision.
- **Fallback interpreter.** `Host::interpret` runs one instruction left to the interpreter; `EXIT_*` codes return control. This matches SDD §13.6.
- **Android activity.** `android/src/lib.rs` (519 lines): `android-activity` NativeActivity + `jni 0.21`, builds `libpocketnative.so`. Java glue in `scripts/android/java/io/github/pocketnative/{Game,Launcher,SecondScreen}.java`.
- **Dual screen.** `SecondScreen.java` enumerates `DisplayManager.getDisplays()`, picks the first display whose id differs from the activity's, shows an `android.app.Presentation` containing a `SurfaceView`, passes the `Surface` to Rust via JNI (`surfaceReady`), which calls `ANativeWindow_fromSurface` and `zakuro_gpu::set_second_window`. Touches on the second display are forwarded via `touched(pressed,x,y,w,h)`. This is exactly the architecture SDD §22.3 proposes. **Pending:** behavior on the AYN Thor Max; `FLAG_NOT_FOCUSABLE` plus an immersive flags choice is a plausible source of input quirks.
- **Audio.** AAudio on Android (CREDITS), ALSA on Linux (`frontend/src/sound.rs`).
- **Graphics.** OpenGL ES 3.1 only (Claimed to be tuned for Mali with no Vulkan). Matches ADR-004 (GLES first).
- **Unsafe surface.** 258 `unsafe` occurrences across the workspace (grep count, not a quality review).
- **Host tests.** `cargo test -p recomp-abi -p zakuro-cpu` on macOS ARM64 with Rust 1.100.0 passed (22 tests in the CPU crate; the ABI crate has none). This does **not** validate Android.
- **Compatibility.** `docs/compatibility.md` is community-reported (many entries "Reported: RG DS (Android)"). It is Claimed data; we do not republish it as ours.
- **Distribution.** README states no game data or precompiled shaders are included. The `kit/` builds games on a PC; the Android app plays them.
- **Credits chain** (CREDITS.md): fearkov (Zakuro + 3dsrecomp, MIT) -> genrogamer (`WINDROID-EMU/3dsrecomp`, now 404) -> whovian64. Contributors include the Android port author (`gopnikcosmoslav2077`). Contributor licensing for each PR is not individually verified.

### 3.2 Pocket Native Forge — Verified unless noted
- Android app (Java, `targetSdk 35`, `minSdk 29`, Gradle/AGP per README) plus a tiny Rust `native/src/lib.rs` (33 lines) and `tools/{recompile,generate_test,device_engine}.rs`.
- **On-device compile flow** (`MainActivity.java`): copies the toolchain from APK assets to `getFilesDir()/toolchain`, calls `File.setExecutable`, copies the ROM into app storage, then launches the recompile+compile engine as
  `/system/bin/linker64 <filesDir>/bin/pocket-recompiler-device <rom> <work> <toolchain>`
  i.e. it runs an ELF out of app-private storage by handing it to the dynamic linker. Progress is polled from a log file. Output is `title.so` plus `game.3ds`, exported as a ZIP.
- **Toolchain.** README: Android ARM64 Clang/LLD 22 plus sysroot, shipped as a release asset (`pn-forge-android-arm64-toolchain.tar.gz`, SHA-256 `0f174813…89ae5`, Claimed, not downloaded in this audit). Provenance, build recipe and the sysroot's origin are not documented in the repo.
- **Limits.** No cancellation, no queue, no cache, no integrity check of artifacts, no resource limits; tested only on a Retroid Pocket Duo Lite (Claimed).
- **License ambiguity.** `LICENSE` says MIT, "Pocket-Native Forge contributors" with no named holder, and GitHub reports `NOASSERTION`. Bundled Clang/LLVM is Apache-2.0 with LLVM exceptions; the sysroot's licenses are unrecorded.
- **Conclusion.** Useful as a *proof that the approach has run on at least one device*, and as a design reference. Not suitable for vendoring.

### 3.3 nathsou/3dsrecomp — Verified
- C++ static recompiler + runtime (`runtime/`, `third_party/{vma,xxhash}`), EUPL-1.2, targets macOS/Linux/iOS with Metal/Vulkan. Lists 17 titles (README, Claimed), including all SDD §34.3 commercial candidates except the Pokémon titles.
- EUPL-1.2 is a copyleft licence; combining it into a Kitsu3DS distribution would impose EUPL obligations on the combined work (compatibility list in the EUPL appendix is narrow). No Android target. **Decision: reference only.**
- It also provides a tool to import "open-source replacements" for system archives (Mii data, shared font) from an Azahar checkout. Azahar is GPL-3.0; the extracted data's licensing needs its own review before we ship anything similar.

### 3.4 Bergamota — Verified unless noted
- C++ "lean 3DS system" (kernel, services, sound, Vulkan renderer) + recompiler + Android launcher. MIT, bundles `LICENSE-3dsrecomp` and `LICENSE-zakuro` (both MIT, fearkov).
- **Android packaging detail that matters for us:** `android/app/build.gradle` sets `jniLibs { useLegacyPackaging = true }` with the comment that `libzig.so` and `lib3dsrecomp.so` "are programs run from there (the one place Android lets an app run them)". So its toolchain is shipped as `lib*.so` files in `jniLibs`, extracted to `nativeLibraryDir` — a different approach from Forge's copy-to-filesDir + `linker64`.
- Compiler on Android is **Zig** (bundled as `libzig.so`) rather than Clang. README (Claimed): one phone tested (Mali-G52); 16-20 fps in 3D scenes vs 30 target; Ultra Sun builds on the phone.
- Experimental, 0 stars, created 2026-11. Treat as design inspiration.

### 3.5 Azahar — Verified (metadata only)
- GPL-3.0, active (pushed 2026-11-27), 8.8k stars. Use as a behavioral oracle for CPU/service/PICA semantics via black-box comparison. Do not read-and-port code into Kitsu3DS. Cleanroom discipline is described in ADR-011.

## 4. Redistribution matrix

| Item | Redistributable in an MIT Kitsu3DS APK? | Notes |
|---|---|---|
| Pocket Native code (MIT) | Yes, with notices | Contributors' sign-off unverified; keep CREDITS and LICENSE |
| fearkov/zakuro (MIT) | Yes | Has LICENSE |
| fearkov/3dsrecomp | **Unresolved** | No license file in repo. Pocket Native's `recompiler/Cargo.toml` declares MIT and credits fearkov. Obtain explicit written confirmation or rely only on the MIT-declared copy and record the risk |
| Forge Java app | Unclear | Ambiguous copyright holder |
| Forge prebuilt engine binary | **No** | No provenance |
| Forge toolchain tarball | **Unresolved** | LLVM (Apache-2.0 + LLVM exception) fine; sysroot origin and Android NDK component licenses not recorded; Clang 22 build recipe absent |
| nathsou/3dsrecomp | **No** (copyleft) | EUPL-1.2 |
| Azahar code | **No** | GPL-3.0; also unsuitable for the system-archive replacements without review |
| Zig (Bergamota's compiler) | Probably yes (MIT) | Not audited here |

## 5. Transitive dependencies — Pending

Not yet done: `cargo metadata`/`cargo deny` over Pocket Native's lockfile, license review of `android-activity`, `jni`, `libloading`, `memmap2`, `rayon`, and any C components. Required before any vendoring decision (K3DS-001 task).

## 6. Reproducibility and Android build — status

| Check | Result |
|---|---|
| Host build + tests of `recomp-abi`, `zakuro-cpu` (macOS ARM64, rustc 1.100.0) | **Passed**, 22 tests, ~6 s |
| Full workspace build | Not run |
| `aarch64-linux-android` cross build | **Pending**: Rust target not installed locally (only `aarch64-apple-darwin`). NDK 27.1/27.2 are present under `~/Library/Android/sdk/ndk` |
| Pocket Native APK build | **Pending** |
| Run on any Android device | **Pending**: `adb devices` lists no devices |

## 7. Recommended integration strategy (feeds ADR-002)

Depend on Pocket Native at a pinned SHA via a git submodule or vendored subtree under `third_party/`, wrapped by adapters in `native/runtime-adapter` and `native/recompiler-adapter`. Treat Forge and Bergamota as references. Treat Azahar as an oracle. Do not use `nathsou/3dsrecomp`.
