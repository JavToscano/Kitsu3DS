# ADR-008: Native execution isolation

## Status
Proposed

## Context
Generated `.so` files run with the app's permissions. A separate process offers crash containment, not a security boundary. `isolatedProcess` offers a stronger sandbox but cannot access the resources a game player needs by default.

## Decision
Run the player in a separate non-isolated `:player` process from K3DS-002 for crash containment and lifecycle isolation. Document that it is not a sandbox. Investigate stricter isolation after the MVP.

## Alternatives
Same-process execution (simplest, a game crash kills the UI); `isolatedProcess` (blocked by resource needs, to be re-evaluated).

## Consequences
Adds IPC between UI and player; display `Presentation` must work from the player process (Pending).

## Validation
Kill the player process, UI survives; Presentation shows from `:player` on the Thor Max.
