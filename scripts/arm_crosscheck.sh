#!/usr/bin/env bash
# Cross-checks the ARM decoder against llvm-objdump over a decrypted dump's .text segment.
# Usage: scripts/arm_crosscheck.sh <path-to-decrypted.3ds> [thumb]
# With "thumb" every halfword of the segment is decoded as a Thumb instruction (including bytes that
# are really ARM code or data), which exercises the Thumb decoder on arbitrary input.
# Needs: clang with the ARM target and llvm-objdump (Xcode's toolchain works). Work files go to a
# temporary directory; nothing derived from the dump is written inside the repository.
set -euo pipefail
dump="${1:?usage: arm_crosscheck.sh <dump.3ds> [thumb]}"
mode="${2:-arm}"
root="$(cd "$(dirname "$0")/.." && pwd)"
objdump="${LLVM_OBJDUMP:-$(command -v llvm-objdump || echo /Applications/Xcode.app/Contents/Developer/Toolchains/XcodeDefault.xctoolchain/usr/bin/llvm-objdump)}"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
if [ "$mode" = thumb ]; then
  example=thumb_mnemonics; triple=thumbv6k; directive=.thumb; stride=2
else
  example=mnemonics; triple=armv6k; directive=.arm; stride=4
fi
cargo run -q --release --manifest-path "$root/Cargo.toml" -p kitsune-arm --example "$example" -- \
  "$dump" "$work/mine.txt" "$work/text.bin"
printf '%s\n.text\n.incbin "text.bin"\n' "$directive" > "$work/big.s"
(cd "$work" && clang -c -target armv6k-none-eabi big.s -o big.o \
  && "$objdump" -d --triple="$triple" big.o > big.dis)
(cd "$work" && STRIDE="$stride" python3 "$root/scripts/arm_crosscheck.py")
