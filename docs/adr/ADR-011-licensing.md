# ADR-011: Distribution and licensing strategy

## Status
Proposed

## Context
Original code is proposed MIT. Upstream license findings are in UPSTREAM_AUDIT.md §4.

## Decision
- Only MIT/Apache/BSD/zlib-style code is linked or vendored.
- `nathsou/3dsrecomp` (EUPL-1.2) and Azahar (GPL-3.0) are never copied or linked. Azahar is a behavioral oracle only: run the same input through both and compare outputs; do not port from its source.
- Forge's committed binary is never used.
- No release until the fearkov license chain (B2) and toolchain redistribution (B3) are resolved and recorded in `THIRD_PARTY_NOTICES.md`.
- Initial distribution is signed APKs on GitHub, no Play Store assumption.

## Alternatives
Make Kitsu3DS GPL/EUPL to allow reuse: rejected, conflicts with the proposed license and the SDD.

## Consequences
We may need to reimplement behavior seen in Azahar or nathsou from specifications, not from source.

## Validation
`cargo deny` licence policy in CI; manual license review recorded per dependency; legal review before public beta.
