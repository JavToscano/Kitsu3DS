#!/usr/bin/env bash
# Cross-checks the ARM decoder against llvm-objdump over a decrypted dump's .text segment.
# Usage: scripts/arm_crosscheck.sh <path-to-decrypted.3ds>
# Needs: clang with the ARM target and llvm-objdump (Xcode's toolchain works). Work files go to a
# temporary directory; nothing derived from the dump is written inside the repository.
set -euo pipefail
dump="${1:?usage: arm_crosscheck.sh <dump.3ds>}"
root="$(cd "$(dirname "$0")/.." && pwd)"
objdump="${LLVM_OBJDUMP:-$(command -v llvm-objdump || echo /Applications/Xcode.app/Contents/Developer/Toolchains/XcodeDefault.xctoolchain/usr/bin/llvm-objdump)}"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
cargo run -q --release --manifest-path "$root/Cargo.toml" -p kitsune-arm --example mnemonics -- \
  "$dump" "$work/mine.txt" "$work/text.bin"
printf '.arm\n.text\n.incbin "text.bin"\n' > "$work/big.s"
(cd "$work" && clang -c -target armv6k-none-eabi big.s -o big.o \
  && "$objdump" -d --triple=armv6k big.o > big.dis)
(cd "$work" && python3 "$root/scripts/arm_crosscheck.py")
