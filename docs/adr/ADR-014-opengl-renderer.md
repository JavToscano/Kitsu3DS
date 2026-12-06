# ADR-014: OpenGL renderer in its own crate, where `unsafe` is allowed

## Status
Proposed (working on the development Mac and, as OpenGL ES 3.0, on the Android emulator of the
same Mac; first run on an AYN Thor, where it draws correctly but below full speed)

## Context
The software rasteriser in `kitsune-gpu` draws the game correctly but only at the console's
resolution (400x240 and 320x240), which looks coarse on a modern display, and it keeps several
host cores busy. ADR-004 already chose OpenGL ES as the first hardware backend; what it said
about taking an upstream renderer no longer applies (ADR-013: everything is written from scratch).

Two workspace rules get in the way of a hardware renderer:

- `unsafe_code` is forbidden workspace-wide. Every OpenGL call is a foreign function, and so is
  creating a context.
- Third-party crates need a justification and a notices entry.

## Decision
- A new crate, `kitsune-gl`, holds the OpenGL renderer. It is the only crate that overrides the
  workspace lint: `unsafe_code = "allow"`, with `unsafe_op_in_unsafe_fn` and Clippy's
  `undocumented_unsafe_blocks` denied, so every `unsafe` block must state why it is sound.
  Nothing else in the workspace changes: `kitsune-gpu` and the rest stay `forbid`.
- `kitsune-gpu` keeps everything that is about the console (registers, vertex and geometry
  shaders, clipping, culling, texture decoding, reading and writing render targets in guest
  memory) and gains a small safe interface, `kitsune_gpu::pica::hw`: a `Backend` trait and
  plain data describing one draw (triangles in target coordinates, a GLSL fragment program
  generated from the combiner stages, lighting, fog and alpha test, and the per-fragment tests
  in the console's encodings). The GLSL text is generated in `kitsune-gpu`, safely.
- Guest memory stays the source of truth for everything that goes through the GPU's commands.
  What was drawn stays on the card until something needs it in memory (a display transfer, a
  texture copy or DMA, a fill of part of the surface, a texture that overlaps it without being
  exactly it, a buffer of another shape at the same place, saving a state); then the surface is
  read back at the console's resolution and written to memory. A fill of the whole surface
  drops it unread. Code that read a render target with the CPU, around the GPU's commands,
  would see what memory held before the draws. A surface larger
  than the console's keeps being used while a hash shows that memory still holds what was read
  back from it; a display transfer from such a surface takes its full-size image to the screen;
  a texture that is exactly such a surface is sampled from it directly.
- The dependency is `glow` (MIT OR Apache-2.0 OR Zlib): typed bindings for OpenGL, OpenGL ES and
  WebGL behind one trait, with no dependencies of its own on native targets. Writing the same
  function-pointer table by hand would be several hundred lines of `unsafe` declarations with
  no benefit. The context is ours: on macOS a windowless CGL context through a few hand-written
  foreign declarations (`kitsune-gl/src/cgl.rs`), on Android a windowless EGL context for
  OpenGL ES 3.0 the same way (`kitsune-gl/src/egl.rs`); `Renderer::new` takes any
  `glow::Context`.
- GLSL is written for the subset shared by OpenGL 4.1 core and OpenGL ES 3.0; the backend
  prepends the `#version` line and, on ES, the default precisions.
- A draw's programs are linked one stage each and joined in a program pipeline where the
  context has them (OpenGL 4.1, OpenGL ES 3.1): the vertex stage (the fixed shader, or a
  vertex program of the game), the geometry stage that brings normal quaternions to one
  side (one program for all lit meshes) and the fragment stage. A game then needs as many
  linked programs as it has vertex programs plus fragment programs, not as many as the pairs
  it makes of them, which is what lets them be made before the game runs. `glow` has no
  pipeline functions; they are found by name (`kitsune-gl/src/pipeline.rs`). Without
  pipelines (OpenGL ES 3.0) a draw is one program of all its stages and the processor shades
  the vertices. Two things the driver of the AYN Thor (Adreno 740) asks for:
  - every pipeline has program objects of its own, copied from the linked ones through the
    bytes the driver gives back (`glGetProgramBinary`): with one program object in two
    pipelines it draws some triangles with stale or undefined values. Desktop OpenGL shares
    them;
  - the first draw with a pair waits until the threads that link in the background are idle:
    the driver does that draw's share of the linking one at a time with theirs.
  Fragment programs declare every input of the interface, read or not: linked apart, the
  stages fit by what they declare.
- Only calls that both OpenGL 4.1 core and OpenGL ES 3.0 have, with one exception. What ES
  lacks is replaced for every context, so there is one path to test:
  - Texture border colours: the generated fragment program replaces what it sampled outside
    0..1 on an axis clamped to the border with the border colour (a uniform); the sampler
    clamps to the edge. With linear filtering the border no longer blends into the last texel.
  - Reading depth and stencil back, and sampling stencil: the graphics card writes them into
    an RGBA8 texture. One pass samples the depth texture and writes its 24 bits as three
    bytes; eight passes, one per stencil bit, add that bit's weight where the stencil test
    finds it set. Which float a sampled depth is depends on how the card stores depth, so at
    start-up the renderer stores known values and picks the conversion that returns them
    (plain rounding for 24-bit integer depth; an exact search for cards that keep depth as a
    32-bit float, as Apple's do).
  - The exception, depth clamping: desktop contexts enable `GL_DEPTH_CLAMP`. Elsewhere a
    preprocessor symbol makes the shaders carry depth in a varying, set the position's `z` to
    zero and write `gl_FragDepth`, clamped. That costs the early depth test, which is why
    desktop keeps the pipeline's clamp. `KITSUNE_GL_PORTABLE` (or
    `Renderer::headless_with(scale, true)`) makes a desktop context use the shader path, to
    test it without a device.

- A texture unit that a draw without perspective shows texel for pixel, pixel centres on
  texel centres, is sampled without filtering when the surface is larger than the console's:
  the console's bilinear filter returns such texels unchanged, and on a larger surface it
  would smear each one over its neighbours (text one pixel thick turns grey). `kitsune-gpu`
  decides it from the draw's vertices; the backend only sees a sampler that does not filter.

- A screen a display transfer takes from a surface stays on the graphics card: a pass writes
  it upright into a texture of its own. Where the host gives the renderer a window per screen
  (Android: `kitsune_gl::Outputs`) the texture is copied to the window; elsewhere it is read
  back once, already upright.
- Such a transfer does not run in memory at once. The backend also keeps the source surface
  as it was, at the console's size; when something needs the transfer's output in memory, the
  software transfer runs on those pixels. Binding surfaces, keeping a screen and showing it
  are entries in the same queue as the draws, so the emulation thread does not wait for
  vertex shading at any of them.
- Windows belong to a thread of their own (`kitsune-gl/src/presenter.rs`), with a second EGL
  context in the renderer's share group. Handing a frame to a window can block (the AYN
  Thor's system sleeps in `queueBuffer` to pace applications), and that must not stop
  emulation. The renderer alternates between two textures per screen and passes a sync
  object with each, so the other thread copies a finished image.

## Alternatives
- Renderer inside `kitsune-gpu` behind a feature: would relax `unsafe_code` for the whole GPU
  crate, including the command interpreter that parses guest data.
- `wgpu` (Vulkan/Metal/GL behind one API): a much larger dependency tree, and the PICA pipeline
  (per-draw combiner programs, stencil, logic the fixed pipeline maps onto directly) gains
  nothing from it at this stage.
- Raw bindings generated at build time (`gl_generator`): a build-time code generator and still
  an untyped API.
- Upscaling the finished image only (done before, `play` smooths the window): cheap, but it
  cannot add detail.

## Consequences
- One crate needs review for memory safety; its surface is small (context creation, uploads
  and read-backs with length-checked slices).
- Each display transfer still reads its source surface back from the graphics card (two a
  frame in the test game), which waits for the GPU.
- On OpenGL ES every fragment writes its depth, so the card cannot reject hidden fragments
  before shading them. Whether that matters on a mobile GPU is not measured.
- Results differ from the software rasteriser at triangle edges (rasterisation rules) and in
  the last bit of depth; the software rasteriser stays the reference.

## Validation
- Tests in `kitsune-gl`: round trips of colour, depth and stencil at scales 1 to 4, a flat
  draw, depth test, scissor, depth outside the range, stencil writes, sampling a colour surface
  and the depth surface as textures. On macOS each runs with both desktop profiles; the same
  tests, cross-compiled, pass on the Android emulator (OpenGL ES 3.0 through EGL, which that
  emulator translates to the Mac's own OpenGL).
- The shaders generated for the game validate as GLSL ES 3.00 with `glslangValidator`.
- Programs linked by stage: `kitsune-gl` test (every pairing of two vertex and two fragment
  programs draws its own colour, and whole programs draw the same). The 54 local saved
  states give the same state after 60 frames as with whole programs, and five of them the
  same screens byte for byte after 300. On the AYN Thor four scenes looked at, cold and
  with kept programs, match the build before (see `docs/STATUS.md` for what went wrong
  first). The copies per pipeline only run on a driver that gives programs back, so not in
  the Mac's tests.
- Image comparison against the software rasteriser on saved game scenes, and between the Mac
  and the Android emulator (local, see `docs/STATUS.md`).
- AYN Thor (Adreno GPU, Qualcomm's driver): two game scenes draw correctly at 2x. Not at full
  speed (55-57 % in an overworld scene, 62 % at 1x): a profile of the emulation thread shows
  the read-backs, the wait for the GPU they cause and the rotation of the full-size image in
  the CPU, not the interpreter, taking most of the frame (see `docs/STATUS.md`). The
  `kitsune-gl` tests were not run on the device: Pending.
- Screens shown straight from the card on the Thor: same sequence 32/26/31 % before, 46/34/41 %
  after (one run each, see `docs/STATUS.md`); on the Mac three scenes at 2x are byte-identical
  to the read-back path.
- Read-backs only when memory is needed: on the Mac 14 scenes at 2x give the same machine
  state hash and images as reading back at every flush; on the Thor the same sequence went
  from 54/53/51 % to 81/83/78 % and 80/86/79 % (see `docs/STATUS.md`).
- Binding a surface queued behind the draws instead of waiting for them: same 14 scenes
  unchanged on the Mac; on the Thor the battle went from about 80 % to 91-96 %, at times
  full speed (see `docs/STATUS.md`).
- Display transfers left for later and windows on their own thread: same 14 scenes unchanged
  on the Mac; on the Thor full speed (1.00) in the overworld and battle scenes measured, and
  1.22-1.47 with fast forward asking for 2x (see `docs/STATUS.md`).
