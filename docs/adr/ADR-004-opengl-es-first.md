# ADR-004: OpenGL ES as the initial graphics backend

## Status
Proposed

## Context
Pocket Native ships an OpenGL ES 3.1 renderer used on Android (Claimed tested on Thor). Vulkan exists in Bergamota/nathsou but is experimental or not Android-targeted.

## Decision
GLES via the upstream renderer for the MVP. A `Renderer` trait is introduced only when a second backend is actually started (K3DS-010), not before.

## Alternatives
Vulkan first: more work, no upstream Android-tested path in our MIT-safe set.

## Consequences
Driver-specific GLES quirks (Mali/Adreno) will surface during K3DS-007/008.

## Validation
Render a GPU test fixture on the Thor Max (Pending).
