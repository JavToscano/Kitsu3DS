# Security (initial, K3DS-000)

Status: draft threat model. No security review has been performed on any code yet.

## Principles
- Game files and generated native code are untrusted. Generated `.so` files run with the app's UID and permissions.
- Hash checks prove integrity, not safety.
- Nothing leaves the device unless the user acts (no telemetry, no automatic uploads).

## Threats and initial mitigations

| Threat | Mitigation (planned) | Status |
|---|---|---|
| Malformed `.3ds`/NCCH/ExeFS/RomFS | Bounds-checked parsers, fuzzing, structured errors | Not started |
| Path traversal in extraction | Canonicalize + prefix check before every write | Not started |
| Tampered artifact | Manifest schema + SHA-256 of library + source hash + ABI check before load | Not started |
| Arbitrary user-supplied `.so` | Load only from the app-owned artifact directory, only artifacts our Forge produced | Not started |
| Compiler/toolchain supply chain | Pin toolchain by hash, build recipe recorded, no prebuilt blobs of unknown origin (cf. Forge's committed ELF) | Not started |
| Upstream dependency compromise | Pin SHAs, lockfiles, `cargo deny`/audit in CI | Not started |
| Remote build abuse (post-MVP) | Pairing, tokens, TLS, quotas, no shell execution | Not started |
| Resource exhaustion during build | Worker/memory/disk limits, cancellation | Not started |
| Save corruption | Atomic writes, backups | Not started |

## Native execution isolation
A separate `:player` process gives crash containment, not a security boundary. See FEASIBILITY.md §4 and ADR-008.

## Distribution and legal constraints
- No ROMs, firmware, keys, or Nintendo artwork or logos in this repository or releases.
- Encrypted containers need the user's own keys; we never ship keys.
- Third-party notices must be maintained (`THIRD_PARTY_NOTICES.md`, not yet created).
- GPL/EUPL code is not copied into an MIT distribution (see ADR-011).

## Reporting
No public channel yet. To be defined before any public release.
