# ADR-014: OpenGL renderer in its own crate, where `unsafe` is allowed

## Status
Proposed (first version working on the development Mac; nothing run on Android or the Thor yet)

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
- Guest memory stays the source of truth. After a batch of draws the surfaces are read back at
  the console's resolution and written to memory, as the software path does. A surface larger
  than the console's keeps being used while a hash shows that memory still holds what was read
  back from it; a display transfer from such a surface takes its full-size image to the screen;
  a texture that is exactly such a surface is sampled from it directly.
- The dependency is `glow` (MIT OR Apache-2.0 OR Zlib): typed bindings for OpenGL, OpenGL ES and
  WebGL behind one trait, with no dependencies of its own on native targets. Writing the same
  function-pointer table by hand would be several hundred lines of `unsafe` declarations with
  no benefit. The context is ours: on macOS a windowless CGL context through a few hand-written
  foreign declarations (`kitsune-gl/src/cgl.rs`); `Renderer::new` takes any `glow::Context`, so
  Android can supply an EGL one.
- GLSL is written for the subset shared by OpenGL 4.1 core and OpenGL ES 3.0; the backend
  prepends the `#version` line.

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
- Each flush reads surfaces back from the graphics card. On the development Mac this costs
  less than the software rasteriser did; on a mobile GPU it may not, and presenting from memory
  images will have to become presenting straight from the surface.
- What OpenGL ES 3.0 lacks and the renderer uses today: `GL_DEPTH_CLAMP`, texture border
  colours, and `glReadPixels` of depth and stencil. Each needs an ES path before Android.
- Results differ from the software rasteriser at triangle edges (rasterisation rules) and in
  the last bit of depth; the software rasteriser stays the reference.

## Validation
- Tests in `kitsune-gl` (macOS): round trips of colour, depth and stencil at scales 1 to 4, a
  flat draw, depth test, scissor, stencil writes, sampling a colour surface and the depth
  surface as textures.
- Image comparison against the software rasteriser on saved game scenes (local, see
  `docs/STATUS.md`).
- Android / Thor Max: Pending.
