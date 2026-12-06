# ADR-018: Translating vertex shaders to the host's code

## Status
Proposed (working on the development Mac and on an AYN Thor: same pictures as before, a
third fewer cycles in the geometry threads; see Validation)

## Context
After ADR-017 the executor of vertex shaders works on four numbers at a time, but still finds
out what each instruction is every time it runs one: one jump the processor cannot predict
per instruction, which on the AYN Thor is most of what the geometry threads do
(`docs/STATUS.md`). The test game runs about 1.6 million shader instructions per frame.

`kitsune-jit` (ADR-016) already holds what making host code needs: an assembler, memory that
can be executed, and the permission to use `unsafe` for it.

## Decision
- A module of `kitsune-jit`, `shader`, turns a vertex program into one ARM64 function that
  takes the addresses of the constants, of a vertex's inputs and of where its outputs go
  (registers of four floats each) and does what the executor of `kitsune-gpu` does. The
  executor stays the definition of what a program does.
- The program's temporaries live in the host's vector registers, one each, given out as the
  program first uses them: an operand that is a temporary as it stands costs no instruction,
  and nothing goes through memory between one instruction and the next. Only around a call
  to a function are they put in memory.
- Everything a program decides from its boolean and integer constants is decided when it is
  translated: a call becomes the called code in place, a branch on a boolean constant one of
  its two sides, a loop its body once per turn. Only branches on comparisons of numbers stay
  as jumps. The code is therefore for one program with one set of those constants; float
  constants are read from the register file when the code runs.
- What is not translated is refused whole, and the executor runs that program: geometry
  shaders (`EMIT`, `SETEMIT`), three operations the test game does not use (`DST`, `DSTI`,
  `LIT`), a jump backwards, a constant moved by the loop counter when the counter is not known
  at that point, and programs that come to more than 6000 instructions once calls and loops
  are spread out.
- Two operations, `EX2` and `LG2`, call a function of this crate that calls the same library
  routine the executor uses, so the numbers are the same.
- The console's rules for numbers are kept as the executor has them: infinity times zero is
  zero (checked out of line, only when a product has a NaN in it), and nothing written is a
  negative zero or a subnormal (not checked again where the number written cannot be one:
  a product, a comparison's zero or one, a temporary copied as it is).
- `kitsune-gpu` depends on `kitsune-jit` and keeps the code of the programs it has seen (at
  most 256, found again by comparing the whole program), so a program is translated once.
  A draw carries its program's code to the geometry threads. The variable
  `KITSUNE_SHADER_INTERPRET` turns translation off.
- Only ARM64 hosts with `mmap` translate; elsewhere every program is refused.

## Alternatives
- Running vertex shaders on the graphics card: the console's rules for numbers and the
  geometry after the shader (clipping, the order of triangles) would have to be reproduced
  there, and the pictures would no longer be those of the software path bit for bit.
  (Done later for large draws, in addition to this: ADR-019.)
- Keeping jumps and calls as they are in the program (one host jump per guest jump): less
  code for programs that loop, but the loop counter and the call depth become things to
  track at run time; the test game's programs come to a few hundred instructions spread out.
- A separate crate: `kitsune-jit` already is the place where host code is made.

## Consequences
- No new place with `unsafe`: one more function in `kitsune-jit` that jumps into made code,
  with its reasons stated.
- One mapping of executable memory per program and set of constants (sixteen were seen in a
  battle of the test game).
- `kitsune-gpu` now depends on `kitsune-jit`, and through it on `kitsune-arm`.

## Validation
- `kitsune-gpu` test `host_code_changes_no_result`: 3000 random programs, six vertices each;
  those the translator takes (some 2200) must leave the outputs the executor leaves, bit
  for bit (a NaN is a NaN). Breaking one comparison in the translator on purpose makes it
  fail.
- Development Mac, local game dump: screens and state hashes after 600 frames from two saved
  states and after 400 from twelve more (24 pictures) are those from before the change.
  Processor time of the whole emulator for 600 frames, one run each, translation off and on:
  3.97 s and 2.95 s in the overworld, 7.28 s and 4.73 s in a battle.
- AYN Thor (battle scene, 5 s, `simpleperf stat`, one run each): geometry threads from 46.2
  to 14.3 thousand million instructions and from 22.1 to 14.0 thousand million cycles; the
  whole app from 31.5 to 23.8 thousand million cycles, at full speed. The picture on the
  device looked at once and found right.
- With the temporaries in registers (the first version kept every register in memory): the
  same test, hashes and pictures; on the Mac the vertex shader stage of the battle goes from
  1776 ms to about 900 ms per 600 frames. On the Thor, measured together with the other
  changes of that day (`docs/STATUS.md`): geometry threads at 10.8 thousand million cycles.
- Temperature over long sessions, other devices: Pending.
