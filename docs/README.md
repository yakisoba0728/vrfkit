# vrfkit documentation index

Every document under `docs/`, in two groups: **active docs**, which describe the
current tree, and the **historical archive** in [`docs/archive/`](archive/),
which records resolved, point-in-time work. The [project README](../README.md)
is the front page; [`CONTRIBUTING.md`](../CONTRIBUTING.md) covers building,
testing and opening a PR, and [`CLAUDE.md`](../CLAUDE.md) orients an AI agent
working in the repository. Per-release notes are in [`CHANGELOG.md`](../CHANGELOG.md).

Most claims here are measurements of a reverse-engineered format that changes
every game build, so each one is dated or tied to a revision. Where two
documents disagree, the one nearest the code (its doc comment, then `USAGE.md`
and `DATA.md`) is newer than the README's summary.

## Active Docs

### Start here

| I want to... | Read |
|---|---|
| Build vrfkit from source, pin a revision, run a first Rust or Python recipe | [`ADOPTION.md`](ADOPTION.md) |
| Run the CLI, read a table schema, or find the right `tools/` script | [`USAGE.md`](USAGE.md) |
| Know what a replay can yield and whether each value is typed | [`DATA.md`](DATA.md) |

### User and API reference

| Document | What it covers |
|---|---|
| [`RUST_API.md`](RUST_API.md) | `ReplayReader`: callbacks, ownership, errors, buffering, checkpoints, quality counters, and the 0.8.2 -> 0.9.0 migration |
| [`GAMEPLAY_API.md`](GAMEPLAY_API.md) | Optional `vrfkit::gameplay` projections: round starts, deaths, spike events, identity timeline |
| [`JSONL.md`](JSONL.md) | `tools/export_jsonl.py`: schema header, exact integer tokens, binary and null encodings |
| [`CLI_INPUT_STREAMING.md`](CLI_INPUT_STREAMING.md) | How `inspect`, `validate`, `export` and `diag` read a replay file |
| [`SCHEMA_LIMITS.md`](SCHEMA_LIMITS.md) | Group and field-slot budgets that reject excess schema declarations |
| [`MOVEMENT_PROVENANCE.md`](MOVEMENT_PROVENANCE.md) | Per-sample wire and transport context returned with decoded movement |
| [`MOVEMENT_INPUTS.md`](MOVEMENT_INPUTS.md) | Wire movement controls, mode and posture evidence per sample |
| [`KILL_OBSERVATIONS.md`](KILL_OBSERVATIONS.md) | `KillData` array rows and the kill ledger |
| [`SECTION_OBSERVATIONS.md`](SECTION_OBSERVATIONS.md) | Section, healing and timeline views of the `DamageableComponent` routes |
| [`BLINDS.md`](BLINDS.md) | Active blind lifetimes, recipients, hit cues and comparisons with movement and cast statistics |
| [`LIVES.md`](LIVES.md) | Body-specific life numbers, reset poses, revivals and temporary-death episodes |
| [`CONNECTIONS.md`](CONNECTIONS.md) | Reconstruct connection changes and check owner views, conflicting observations, AFK evidence and the first side switch |
| [`REPLAY_EVIDENCE.md`](REPLAY_EVIDENCE.md) | How to compare damage, firing rays, ability costs, healing, target IDs and effect lifetimes |

A runnable Python read of an export is in
[`examples/summarize_fields.py`](examples/summarize_fields.py).

### Format and wire-layout investigations

| Document | What it covers |
|---|---|
| [`NATIVE_MOVEMENT_COMPONENTS.md`](NATIVE_MOVEMENT_COMPONENTS.md) | Native movement component envelopes and the counter and source API migration |
| [`CHECKPOINT_PATH_RESOLUTION.md`](CHECKPOINT_PATH_RESOLUTION.md) | How checkpoint GUID entries encode and resolve paths |
| [`CHECKSUM_TYPES.md`](CHECKSUM_TYPES.md) | The replay's `compatible_checksum` as independent type evidence |
| [`OVERLAY_RESOLUTION.md`](OVERLAY_RESOLUTION.md) | Why the overlay resolution code is shaped the way it is |
| [`GAS_AND_PATCHVOLUME_INVESTIGATION.md`](GAS_AND_PATCHVOLUME_INVESTIGATION.md) | `AbilitiesAndBuffs` FastArray windows and what remains unverified |
| [`INPUT_EVENTS.md`](INPUT_EVENTS.md) | Controller button edges, selections, item references, modifiers and hold interactions |
| [`RECOVERED_RPCS.md`](RECOVERED_RPCS.md) | Accounting for preserved ClassNetCache payloads and recovering single RPCs |
| [`LEVITATION.md`](LEVITATION.md) | Paprika lift zones, affected characters and returned pickups |
| [`GROUND_VOLUMES.md`](GROUND_VOLUMES.md) | `GroundVolumeComponent` cells and the tool that decodes them |
| [`PATCH_GEOMETRY.md`](PATCH_GEOMETRY.md) | Component prefixes, fragment replacement, travel, direct causers and movement controls |
| [`CELLULAR_PATCHES.md`](CELLULAR_PATCHES.md) | Thorne and early Pandemic grids, slow-field pulses, footstep recipients and movement evidence |
| [`LEGACY_BUILD_SUPPORT.md`](LEGACY_BUILD_SUPPORT.md) | Builds 11.06 through 13.00: transforms, vectors and measured array routes (incl. the 0.9.0 property-array routes) |

### Verification, benchmarks and open work

| Document | What it covers |
|---|---|
| [`BUILD_VERIFICATION.md`](BUILD_VERIFICATION.md) | The common per-build audit, its acceptance rule, arithmetic evidence and limits |
| [`PERFORMANCE_NOTES.md`](PERFORMANCE_NOTES.md) | Optimizations kept and rejected, with the measurements behind each; the 0.9.0 peak-RSS pass |
| [`RESOURCE_BENCHMARKS.md`](RESOURCE_BENCHMARKS.md) | Paired CPU, memory and exact-output comparisons of two executables |
| [`REFERENCE_COMPARISON.md`](REFERENCE_COMPARISON.md) | What a comparison with the pinned C# reference parser does and does not show |
| [`MOVEMENT_COMPARISON.md`](MOVEMENT_COMPARISON.md) | Complete latest-move comparison of two compatible exports |
| [`FOLLOWUP.md`](FOLLOWUP.md) | Open work and the decisions deliberately not taken |

## Historical Archive (`docs/archive/`)

Resolved, point-in-time records. Each is a snapshot at the revision it names;
none is a claim that the current tree still matches it. Their facts that still
matter live in the active docs above (for example, the `FocusProjectiles` route
is summarized in [`DATA.md`](DATA.md#focusprojectiles-route-in-brief)).

| Document | What it covers |
|---|---|
| [`PHASE_C_MIGRATION.md`](archive/PHASE_C_MIGRATION.md) | 0.6.0 migration: output counters and the Reader API |
| [`FINAL_CONSOLIDATION_MIGRATION.md`](archive/FINAL_CONSOLIDATION_MIGRATION.md) | 0.6.0 migration: errors, network callers and publication |
| [`READER_INPUT_STREAMING.md`](archive/READER_INPUT_STREAMING.md) | How `read_path` reads container chunks from a file, with the design and measurements |
| [`PHASE_C_FOCUS_PROJECTILES.md`](archive/PHASE_C_FOCUS_PROJECTILES.md) | The `FocusProjectiles` array route: what it accepts, emits and counts |
| [`UPSTREAM_AUDIT_2026_10.md`](archive/UPSTREAM_AUDIT_2026_10.md) | ValorantReplayParser delta audit, 2026-10-30 |
| [`UPSTREAM_AUDIT_2026_11.md`](archive/UPSTREAM_AUDIT_2026_11.md) | Continuation of the October audit, 2026-11-09 |
| [`UPSTREAM_AUDIT_2026_11_16.md`](archive/UPSTREAM_AUDIT_2026_11_16.md) | Audit through upstream `fbf24b6`, 2026-11-16 |
| [`UPSTREAM_AUDIT_2026_12.md`](archive/UPSTREAM_AUDIT_2026_12.md) | Upstream changes through 2026-12-13 and their vrfkit coverage |
| [`CODE_REVIEW.md`](archive/CODE_REVIEW.md) | The 2026-10-16 pre-fix review (F01--F14) and its resolution ledger |
