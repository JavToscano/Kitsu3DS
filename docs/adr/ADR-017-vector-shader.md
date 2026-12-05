# ADR-017: The vertex shader on the processor's vector registers

## Status
Proposed (working on the development Mac and on an AYN Thor: same pictures as before, less
work in the geometry threads; see Validation)

## Context
On the AYN Thor the threads that run the game's vertex shaders do several times the work of
the thread that runs the game itself, and are the main source of heat (`docs/STATUS.md`). The
test game runs about 1.6 million shader instructions per frame, and the executor in
`kitsune-gpu` took each one apart every time it ran and worked on its four numbers one by one.

A shader register holds four floats and most instructions do the same thing to each: what the
vector registers of an ARM64 processor are for. Rust reaches those instructions through
`core::arch`, whose functions safe code may only call from a function that declares the
processor feature; from anywhere else the call is `unsafe`, even when the whole build has the
feature. `unsafe_code` is forbidden workspace-wide (AGENTS.md).

## Decision
- The executor decodes an instruction the first time it is reached in a draw
  (`shader::Runner`) and works on four floats at a time through `kitsune-gpu/src/lanes.rs`.
- `lanes.rs` has the same functions twice: in plain Rust (`plain`), and on the vector
  registers (`vector`), compiled only when the build has them (`target_arch = "aarch64"`,
  `target_feature = "neon"`: every ARM64 target of the project). Other hosts use `plain`.
- `kitsune-gpu` stops inheriting the workspace lints and denies `unsafe_code` itself; the
  `vector` module alone allows it. Every block there is a call to vector instructions that
  the build is known to have; the few that read or write memory do so within an array of
  exactly the size they take. `undocumented_unsafe_blocks` is denied.
- The two versions must give the same numbers, bit for bit, apart from which NaN a NaN is
  (the host's business, and nothing reads it): a test holds one against the other on
  200 000 random operands that include zeros of both signs, infinities, NaNs, subnormals and
  the limits. The executor as it was is kept in the tests (`shader::reference`), and random
  programs must leave the same registers in both.

## Alternatives
- Plain Rust and trusting the compiler to use the vector registers: it did not for the
  component selection and the masked writes, and the measured gain of decoding ahead alone
  was 12 % of the geometry threads' instructions.
- Declaring the feature on every function from the executor's loop down: the `unsafe` moves
  to the calls into the loop, and the attribute has to be on a dozen functions that have
  nothing to do with vectors.
- `std::simd`: not stable.
- Translating shaders to host code (as `kitsune-jit` does for the game's code): done after
  this, see ADR-018; this executor stays for what is not translated. Running them on the
  graphics card: a larger piece of work, not ruled out. The executor still pays
  for finding out what each instruction is every time it runs one (see Consequences).

## Consequences
- A fourth place with `unsafe`, confined to one module of some two hundred lines with no
  pointers of its own making.
- Measured on the Thor, the geometry threads run 30 % fewer instructions but only 10 % fewer
  cycles: what is left is mostly the cost of one hard-to-predict jump per shader
  instruction, which only translating the shaders removes.

## Validation
- `kitsune-gpu` tests: `vector` against `plain`; `Runner` against the executor it replaces
  on random programs.
- Development Mac, local game dump: screens and state hashes after 600 frames from two saved
  states and after 400 from twelve more are those from before the change.
- AYN Thor (battle scene, 5 s, `simpleperf stat`, one run each): geometry threads from 65.7
  to 46.2 thousand million instructions and from 24.6 to 22.1 thousand million cycles.
- Temperature over long sessions: Pending.
