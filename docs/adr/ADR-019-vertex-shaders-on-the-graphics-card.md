# ADR-019: Vertex shaders of large draws on the graphics card

## Status
Proposed (working on the development Mac and on an AYN Thor: pictures equal but for a few
edge pixels, about 45 % fewer cycles in the whole app; see Validation)

## Context
With a renderer on the host's graphics hardware (ADR-014) the processor still did everything
before the triangles: it ran the game's vertex program for every vertex (as host code since
ADR-018), cut the triangles at the near and far planes, dropped those facing away and copied
22 floats per corner to the graphics card. On the AYN Thor that was more than half of what
the app spent in a battle scene (`docs/STATUS.md`), on six threads, while the graphics card
had next to nothing to do in its own vertex stage. The work left on the processor is what
heats the device.

ADR-018 had set this aside because the pictures would no longer be those of the software
path bit for bit. The user asked for it knowing that.

## Decision
- A module of `kitsune-gpu`, `pica::vertex_glsl`, turns a vertex program and the draw's
  output map into a GLSL vertex shader (`VertexProgram`). Calls and loops are followed
  when translating. A branch on a comparison or on a boolean constant becomes an `if`; a
  jump forwards on either becomes a flag, and what it jumps over runs only if the flag is
  not set. The boolean constants are a value of the shader (`bools`), not part of its text:
  the meshes that differ only in them share one program, which is what lets a port hold
  every vertex program of its game before it is played (2,437 texts became 107 for the test
  cartridge). A program that cannot be written so is written for the constants it has,
  following them when translating as ADR-018 does. Geometry shaders, `DST`, `DSTI`, `LIT`, a jump backwards
  or into the middle of a branch, and a constant moved by a loop counter that is not known
  are refused.
- The shader ends with what `push_triangle` does on the processor: the viewport and the
  depth range as sums of the position's components. The console keeps what lies between
  `z = -w` and `z = 0`: where the pipeline clamps depth, two clip distances cut the rest
  away; where the fragment program writes depth itself (OpenGL ES), the position's `z` is
  such that the pipeline's own clipping is the console's.
- Triangles facing away are dropped by the pipeline (`HostVertices::cull_clockwise`).
- With fragment lighting, the normal quaternions of a triangle must be on the same side
  before they are interpolated, which needs all three corners at once: a small geometry
  shader (`SAME_SIDE_SHADER`) does it. That needs OpenGL ES 3.2 (or OpenGL 4.1); on an
  older context the backend says it shades no vertices and nothing changes.
- A backend says whether it takes such draws (`Backend::shades_vertices`, default no).
  `kitsune-gl` does. What reaches it is each distinct vertex's input registers (only those
  the program reads) and the triangles as indices, instead of 22 floats per corner.
- The vertices reach it as the game stored them: the bytes of its vertex buffers from the
  draw's lowest vertex to its highest, and for each register the program reads where its
  numbers are and how they are stored (signed or unsigned bytes, 16-bit integers, floats;
  one to four of them). The graphics card turns them into floats and fills in the missing
  components (0, 0, 1), which is what the console does. A register fed by a fixed attribute
  gets one value for the whole draw. When a number does not start on a multiple of its own
  size (which a graphics card need not accept), or the draw's vertices do not come from
  buffers, the registers are filled here as floats, as before.
- Only draws of 192 vertices or more go this way (`KITSUNE_HOST_VERTICES` sets the number;
  0 turns it off). Smaller draws are text and symbols placed to the pixel, for which the
  processor's exact positions decide whether a texture is filtered, and cost little.
- Games draw a model in several passes that must land on the same depths, each with its own
  program. The graphics card's arithmetic gives the same depths from one program to another
  (every sum and product is marked `precise`, the position `invariant`), but not the same
  as the processor's. So a model must not be split between the two: when a draw's program
  is refused, the next 4096 draws that would have gone to the graphics card are shaded on
  the processor.
- The executor stays the definition of what a program does, and the path through the
  processor stays whole: it is what software rendering, small draws and refused programs
  use, and what the new path is compared against.

## What may differ
- The graphics card may fuse or round sums and products differently where `precise` is not
  honoured, does not turn negative zeros and subnormals into zero on every write, and
  decides which pixels a triangle's edge covers on its own grid (the processor snapped
  positions to sixteenths of a console pixel to decide facing). Seen: at most 30 of
  384 000 pixels per screen, on edges.
- A triangle that is degenerate only after that snapping was dropped before and is now
  left to the pipeline.
- `EX2` and `LG2` use the graphics card's functions, not the library routine of the
  executor.

## Alternatives
- Every draw on the graphics card: the pixel-exact test for small draws would have to be
  redone from the unshaded vertices; 12.8 % of a lower screen changed when tried.
- Fixing the quaternions without a geometry shader (drawing without indices and running
  the program again for each triangle's first corner): more to upload than before.
- Making the two paths agree bit for bit so that they can be mixed freely: not something a
  graphics driver promises.

## Consequences
- Up to three shaders per program where there was one, and one linked program per pair of
  vertex and fragment program (and with or without the geometry shader).
- The geometry threads are left with the small draws.
- State hashes taken with a hardware renderer are no longer those of before unless
  `KITSUNE_HOST_VERTICES=0` is set; with it they are (checked).

## Validation
- `kitsune-gpu` tests of `vertex_glsl`: a program becomes assignments between its
  registers, a loop is repeated with its counter known, a jump on a comparison guards what
  it jumps over, what is not translated is refused.
- `kitsune-gl` tests, on both desktop profiles (the pipeline's depth clamp, and only what
  OpenGL ES has): vertices shaded by the renderer land on the right pixels and depths, with
  and without the geometry shader; the half of a rectangle in front of `z = 0` is cut away;
  triangles are dropped by the way they go round.
- `kitsune-gl` test, both profiles: a rectangle from 16-bit integers and unsigned bytes with
  components left out, one from signed bytes with a fixed colour, and one from floats after
  them, each on its pixels in its colour. `kitsune-gpu` test: buffers are put together on
  multiples of four and refused when a number is not aligned.
- Vertex buffers as stored against registers as floats, development Mac, fourteen states
  after 600 frames: the 28 pictures identical; every draw the backend shaded took the
  buffers as stored (counted in four of the states).
- Development Mac, local game dump: screens after 400 frames from fourteen saved states,
  new path against the path through the processor: 15 of 28 pictures identical, the rest
  differ in 1 to 30 pixels of 384 000. With `KITSUNE_HOST_VERTICES=0` the state hashes
  after 600 frames from two states are those from before the change.
- A model drawn in two passes with different programs (the game's Poké Balls: a dark base,
  then the lit surface at equal depth) showed the base through the surface while the second
  program was refused; with both translated it is right on the Mac and on the Thor.
- AYN Thor (Android 13, Adreno 740, OpenGL ES 3.2), 5 s, `simpleperf stat`, one run each,
  before and after: battle scene, whole app 20.3 to 11.0 thousand million cycles (188 % to
  107 % of one core), geometry threads 11.1 to 3.9, emulation thread 8.0 to 6.4; overworld,
  161 % to 95 % of one core. Full speed in both. Three scenes looked at on the device and
  found right.
- Other games, other graphics drivers, temperature over long sessions: Pending.
