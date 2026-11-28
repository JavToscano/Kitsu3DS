# ADR-006: Physical dual-screen architecture

## Status
Proposed

## Context
Pocket Native's `SecondScreen.java` uses `DisplayManager` to find a non-default display, shows a `Presentation` with a `SurfaceView`, hands the `Surface` to Rust (`ANativeWindow_fromSurface`) and forwards touch events. This matches SDD §22.3.

## Decision
Adopt the same architecture behind a `DisplayBackend` seam: Kotlin owns `Presentation`/`SurfaceView` lifecycle; Rust receives `ANativeWindow*` handles per `ScreenId` over JNI; layouts (SDD §22.2) are chosen in Rust. Add reconnect handling via `DisplayManager.DisplayListener`, which the upstream snippet we read does not show.

## Alternatives
`SurfaceControl`/`ASurfaceTransaction` or multi-activity: not evaluated yet.

## Consequences
Behavior is manufacturer-specific; hardware validation is mandatory before this is marked done.

## Validation
`adb shell dumpsys display` on the Thor Max; both panels render independently; bottom-screen touch mapping; unplug/replug behavior (all Pending).
