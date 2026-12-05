#!/bin/sh
# Builds the Rust core for Android (arm64) and copies it where the app's build picks it up.
# Needs: `rustup target add aarch64-linux-android` and the Android NDK (ANDROID_NDK_HOME, or the
# newest one under the Android SDK).
set -eu
cd "$(dirname "$0")/.."
sdk="${ANDROID_HOME:-${ANDROID_SDK_ROOT:-$HOME/Library/Android/sdk}}"
ndk="${ANDROID_NDK_HOME:-$(ls -d "$sdk"/ndk/* 2>/dev/null | sort | tail -1)}"
[ -d "$ndk" ] || { echo "Android NDK not found (set ANDROID_NDK_HOME)" >&2; exit 1; }
host="$(ls "$ndk/toolchains/llvm/prebuilt" | head -1)"
export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$ndk/toolchains/llvm/prebuilt/$host/bin/aarch64-linux-android29-clang"
PATH="$HOME/.cargo/bin:$PATH" cargo build --release -p kitsune-android --target aarch64-linux-android
out=android/app/src/main/jniLibs/arm64-v8a
mkdir -p "$out"
cp target/aarch64-linux-android/release/libkitsune_android.so "$out/"
echo "core: $out/libkitsune_android.so"
