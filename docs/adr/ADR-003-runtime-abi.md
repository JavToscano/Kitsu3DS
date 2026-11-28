# ADR-003: Versioned C ABI

## Status
Proposed

## Context
SDD §18 sketches `kitsune_game_init/run/shutdown`. Upstream `recompiler/abi/recomp.h` (`RECOMP_ABI 7`) instead exports data tables (`recomp_abi`, `recomp_entries`, `recomp_modules`, ...) and receives a `Host` callback table; the loader accepts a range `OLDEST_ABI..=ABI`.

## Decision
Keep upstream's table-based ABI for the artifact interface in the MVP and wrap it. Add a Kitsu3DS manifest (SDD §16) that records the upstream `RECOMP_ABI` value as `runtime_abi`. Our own C ABI (JNI bridge and any `kitsune_*` functions) is separate from, and not a replacement of, the generated-code ABI. The SDD §18 sketch is revised to describe the bridge-level API.

## Alternatives
Invent our own generated-code ABI: breaks compatibility with the upstream recompiler for no benefit now.

## Consequences
Upstream ABI bumps force artifact rebuilds. The cache key must include the ABI value (SDD §16.4).

## Validation
Loader rejects artifacts outside the accepted ABI range with a structured error; ABI mismatch test in K3DS-002.
