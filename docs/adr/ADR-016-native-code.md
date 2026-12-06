# ADR-016: Translating the game's code to the host's, block by block

## Status
Proposed (first version working on the development Mac and on an AYN Thor: same results as
the interpreter, modest gain; see Validation)

## Context
The game's ARM code runs in an interpreter (`kitsune-arm`). On the AYN Thor that thread is the
one that decides the speed: it spends about a hundred host instructions on each of the game's.
ADR-005 planned to get native code by shipping a C toolchain inside the app and compiling
generated source on the device. That needs a reproducible build of LLVM for Android, tens of
megabytes in the package and a license inventory, and nothing of it exists.

The host processors we care about (Android devices, the development Mac) are ARM64, and the
game's code is 32-bit ARM: most instructions have a direct counterpart.

Two workspace rules get in the way:

- `unsafe_code` is forbidden workspace-wide. Making memory executable and jumping into it
  cannot be done in safe Rust.
- Everything is written from scratch (ADR-013): no translator from another emulator.

## Decision
- A new crate, `kitsune-jit`, translates the game's ARM code to ARM64 machine code while the
  game runs: the first time execution reaches an address, the run of instructions that starts
  there (a block, up to a branch) is translated into an executable buffer, and from then on
  the processor runs the translation. No toolchain is shipped. The assembler, the translator
  and the buffer are ours, written from Arm's architecture manuals.
- The interpreter stays the definition of what an instruction does. A block does the same
  things in the same order on the same `Cpu` structure (now `repr(C)`, so that its fields
  have known offsets), runs a whole number of instructions and reports how many. The
  scheduler gives a thread the same instructions per slice either way, so a saved state does
  not depend on which of the two ran it, and the reference hashes of the interpreter remain
  the test of the translator.
- An instruction the translator does not know is run by the interpreter from inside the
  block (a call to `Cpu::execute_decoded`). The translator can therefore start small and
  grow one kind of instruction at a time, each step checked against the interpreter.
- Thumb code, the debugging aids (tracing, coverage, watched addresses) and the tail of a
  time slice shorter than the next block go to the interpreter.
- Code that changes: the memory's code epoch changes on any write to an executable page and
  on any mapping change. When it does, every translation is discarded and what still runs is
  translated again as it is reached (measured: no change at all in 600 frames of play, many
  while the game loads). A block leaves as soon as a write of its own changes the epoch.
- Blocks are linked: a way out of a block that always continues at the same address is made
  to jump straight to the block that starts there the first time it is taken. A count of the
  instructions left in the time slice travels in a host register; a block takes its length
  off on the way in and does not start if that is more than what is left, so a slice still
  ends exactly where the interpreter would end it.
- `kitsune-jit` is the third crate that overrides the workspace lint (after `kitsune-gl`,
  ADR-014, and `kitsune-android`, ADR-015): `unsafe_code = "allow"`, with
  `unsafe_op_in_unsafe_fn` and Clippy's `undocumented_unsafe_blocks` denied. The `unsafe` is:
  mapping and unmapping the executable buffer (`mmap`, declared by hand; no new dependency),
  writing code into it and telling the processor's instruction cache, calling into it, and
  the functions translated code calls back (which turn the pointers they are given back into
  references). Those functions catch panics: none crosses translated code.
- Only ARM64 hosts with `mmap` get a translator; elsewhere `Jit::new` returns nothing and the
  interpreter runs alone. It is on by default in the Android app (`KITSUNE_INTERPRET` in the
  environment turns it off, to compare) and behind `--jit` in the development tool.
- This replaces ADR-005's toolchain as the way to native code. Keeping translated code in the
  port, so that it is not translated again on every start, is left for when translation time
  is shown to matter. Measured since (see Validation): it does not, so nothing is kept.

## Alternatives
- ADR-005 (ship a compiler, translate to C ahead of time): better code in theory, at the cost
  of the toolchain, and code reached through computed jumps still needs something at run time.
- A portable intermediate representation with several back ends: more work before the first
  result, for hosts we do not have.
- Only making the interpreter faster: done as far as its design allows (see `docs/STATUS.md`);
  what is left is the cost of dispatching each instruction.

## Consequences
- A third crate needs review for memory safety, and this one generates code: a mistake in the
  translator is a wrong result or a crash, not a compile error. The defence is that every
  result can be compared with the interpreter's.
- Android must allow an application to map memory that is writable and executable. The Thor
  (Android 13) does. A system that refuses leaves the interpreter.
- Translated code is specific to the host: nothing of it is saved in states or ports.

## Validation
- `kitsune-jit` tests: the assembler's words against the reference encodings; random programs
  (data processing, loads and stores, branches, conditions, instructions left to the
  interpreter, faulting accesses, slices of every length) leave the same registers, flags,
  memory and counts as the interpreter.
- Translation time, development Mac, local game dump (`Stats::translating`, printed by the
  development tool with `--state-hash`): 14 ms for the 22 590 blocks of a cold start up to
  the title (all blocks discarded 10 times as code is loaded), and 5 to 8 ms for the 6 400
  to 9 300 blocks of a minute of play from each of four saved states (never discarded).
  Not measured on a device.
- Development Mac, local game dump: the state hashes and screens after 600 frames from two
  saved states, and after 400 frames from twelve more, are the interpreter's.
- First version (data processing with immediate and plainly shifted operands, word, byte and
  halfword transfers at a constant offset, branches; everything else through the interpreter;
  each block entered from Rust): see `docs/STATUS.md` for the measurements.
- Later steps (blocks linked to each other, memory reached without a call, transfers of
  several registers, branches to a register, loads at a register offset, signed and literal
  loads): same checks, same results as the interpreter; about 2.3 to 2.5 times the
  interpreter's speed on the development Mac for the game's code alone.
- Single-precision floating point: the host's operation stands only when no operand is a
  denormal and the result is a zero or a normal number; everything else goes to the
  interpreter before anything changed. Random programs heavy in floating point, with NaNs,
  infinities and denormals in the registers, agree with the interpreter; about 4 times the
  interpreter's speed on the development Mac for the game's code alone.
- Sound, long play sessions, other devices: Pending.
