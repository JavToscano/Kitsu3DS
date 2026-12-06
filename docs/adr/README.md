# Architecture Decision Records

| ADR | Title | Status |
|---|---|---|
| [001](ADR-001-rust-first.md) | Rust-first architecture | Proposed |
| [002](ADR-002-upstream-integration.md) | Upstream integration strategy | Superseded by 013 |
| [003](ADR-003-runtime-abi.md) | Versioned C ABI | Proposed |
| [004](ADR-004-opengl-es-first.md) | OpenGL ES as initial backend | Proposed |
| [005](ADR-005-android-compiler.md) | Android-native compiler strategy | Proposed |
| [006](ADR-006-dual-screen.md) | Physical dual-screen architecture | Proposed |
| [008](ADR-008-execution-isolation.md) | Native execution isolation | Proposed |
| [013](ADR-013-from-scratch.md) | Build everything from scratch, no upstream code | Proposed |
| [011](ADR-011-licensing.md) | Distribution and licensing strategy | Proposed |
| [014](ADR-014-opengl-renderer.md) | OpenGL renderer in its own crate, where `unsafe` is allowed | Proposed |
| [015](ADR-015-android-bridge.md) | The Android app and its bridge to the Rust core | Proposed |
| [016](ADR-016-native-code.md) | Translating the game's code to the host's, block by block | Proposed |
| [017](ADR-017-vector-shader.md) | The vertex shader on the processor's vector registers | Proposed |
| [018](ADR-018-native-shaders.md) | Translating vertex shaders to the host's code | Proposed |
| [019](ADR-019-vertex-shaders-on-the-graphics-card.md) | Vertex shaders of large draws on the graphics card | Proposed |

Not yet drafted (no evidence gathered in K3DS-000): ADR-007 artifact cache, ADR-009 SQLite, ADR-010 remote build protocol, ADR-012 Rust recompiler migration (obsolete: the recompiler is now written from the start, see ADR-013).

All ADRs are **Proposed** until the open validation items in each are done.
