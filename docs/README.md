# vrfkit documentation index

For the current checkout, start with the [project overview](../README.md).
The [changelog](../CHANGELOG.md) distinguishes the tagged CLI from newer
source features and records [older migrations](../CHANGELOG.md#060).
Measurements refer to the builds, inputs and revisions named beside them.
[Contributing](../CONTRIBUTING.md) covers local checks, CI and releases.
[Repository guidance](../CLAUDE.md) summarizes the review conventions.

## Start here

| I want to... | Read |
|---|---|
| Build vrfkit from source, pin a revision, run a first Rust or Python recipe | [`ADOPTION.md`](ADOPTION.md) |
| Run the CLI, read a table schema, or find the right `tools/` script | [`USAGE.md`](USAGE.md) |
| Know what a replay can yield and whether each value is typed | [`DATA.md`](DATA.md) |

- [Convert a recording into a redacted viewer bundle](ADOPTION.md#open-a-replay-in-vrfview)
- [Migrate a Rust application from v0.9.0](RUST_API.md#additions-after-090)
- [Read a match in Rust or from the CLI](GAMEPLAY_API.md#read-a-match)
- [Produce a tactical report from Parquet](USAGE.md#tactical-engagements-and-match-reports)
- [Read one checkpoint](RUST_API.md#direct-checkpoint-reads)
- [Check an export before using it](USAGE.md#quality----the-completeness-accounting)

## User and API reference

| Document | What it covers |
|---|---|
| [`RUST_API.md`](RUST_API.md) | Borrowed callbacks, limits, wire routes, movement, indexed checkpoints and source migrations |
| [`GAMEPLAY_API.md`](GAMEPLAY_API.md) | Native match summary and gameplay histories for teams, rounds, spike, deaths, rewards, inputs, connections, abilities, health and targets |
| [`JSONL.md`](JSONL.md) | `tools/export_jsonl.py`: schema header, exact integer tokens, binary and null encodings |
| [`CLI_INPUT_STREAMING.md`](CLI_INPUT_STREAMING.md) | How `inspect`, `validate`, `gameplay`, `vrfview`, `export` and `diag` read a replay file |
| [`SCHEMA_LIMITS.md`](SCHEMA_LIMITS.md) | Group, field, GUID, string and lookup budgets |
| [`MOVEMENT_PROVENANCE.md`](MOVEMENT_PROVENANCE.md) | Per-sample wire and transport context returned with decoded movement |
| [`MOVEMENT_INPUTS.md`](MOVEMENT_INPUTS.md) | Wire movement controls, mode and posture evidence per sample |
| [`KILL_OBSERVATIONS.md`](KILL_OBSERVATIONS.md) | `KillData` array rows and the kill ledger |
| [`SECTION_OBSERVATIONS.md`](SECTION_OBSERVATIONS.md) | Section, healing and timeline views of the `DamageableComponent` routes |
| [`BLINDS.md`](BLINDS.md) | Active blind lifetimes, recipients, hit cues and comparisons with movement and cast statistics |
| [`LIVES.md`](LIVES.md) | Body-specific life numbers, reset poses, revivals and temporary-death episodes |
| [`CONNECTIONS.md`](CONNECTIONS.md) | Reconstruct connection changes and check owner views, conflicting observations, AFK evidence and the first side switch |
| [`REPLAY_EVIDENCE.md`](REPLAY_EVIDENCE.md) | How to compare damage, firing rays, ability costs, healing, target IDs and effect lifetimes |
| [`REVIEW_V1_CONTRACT.md`](REVIEW_V1_CONTRACT.md) | Reconciled review v1 16-family schema, caps, custody links, leakage gate and allowlisted gameplay text |
| [`MODE_INTAKE.md`](MODE_INTAKE.md) | Mode intake verification checklist and holdout gates for Bomb, Swiftplay and candidate future rulesets |

A runnable Python read of an export is in
[`examples/summarize_fields.py`](examples/summarize_fields.py).

## Format and wire-layout investigations

| Document | What it covers |
|---|---|
| [`NATIVE_MOVEMENT_COMPONENTS.md`](NATIVE_MOVEMENT_COMPONENTS.md) | Native movement component envelopes and the counter and source API migration |
| [`CHECKPOINT_PATH_RESOLUTION.md`](CHECKPOINT_PATH_RESOLUTION.md) | How checkpoint GUID entries encode and resolve paths |
| [`CHECKSUM_TYPES.md`](CHECKSUM_TYPES.md) | The replay's `compatible_checksum` as independent type evidence |
| [`OVERLAY_RESOLUTION.md`](OVERLAY_RESOLUTION.md) | Why the overlay resolution code is shaped the way it is |
| [`GAS_AND_PATCHVOLUME_INVESTIGATION.md`](GAS_AND_PATCHVOLUME_INVESTIGATION.md) | Gameplay-effect windows, replication histories and cast links |
| [`INPUT_EVENTS.md`](INPUT_EVENTS.md) | Controller button edges, selections, item references, modifiers and hold interactions |
| [`RECOVERED_RPCS.md`](RECOVERED_RPCS.md) | Accounting for preserved ClassNetCache payloads and recovering single RPCs |
| [`LEVITATION.md`](LEVITATION.md) | Paprika lift zones, affected characters and returned pickups |
| [`GROUND_VOLUMES.md`](GROUND_VOLUMES.md) | `GroundVolumeComponent` cells and the tool that decodes them |
| [`PATCH_GEOMETRY.md`](PATCH_GEOMETRY.md) | Component prefixes, fragment replacement, travel, direct causers and movement controls |
| [`CELLULAR_PATCHES.md`](CELLULAR_PATCHES.md) | Thorne and early Pandemic grids, slow-field pulses, footstep recipients and movement evidence |
| [`LEGACY_BUILD_SUPPORT.md`](LEGACY_BUILD_SUPPORT.md) | Build admission, layout changes and [projectile array evidence](LEGACY_BUILD_SUPPORT.md#focusprojectiles-evidence) |

## Verification, benchmarks and open work

| Document | What it covers |
|---|---|
| [`BUILD_VERIFICATION.md`](BUILD_VERIFICATION.md) | The per-build audit, [51 public inputs](BUILD_VERIFICATION.md#public-recheck), acceptance criteria and arithmetic evidence |
| [`PERFORMANCE_NOTES.md`](PERFORMANCE_NOTES.md) | Measurements behind optimizations, rejected experiments and [Reader input modes](PERFORMANCE_NOTES.md#reader-file-input) |
| [`RESOURCE_BENCHMARKS.md`](RESOURCE_BENCHMARKS.md) | Paired CPU, memory and exact-output comparisons of two executables |
| [`REFERENCE_COMPARISON.md`](REFERENCE_COMPARISON.md) | Comparison scope, movement joins and [upstream revisions](REFERENCE_COMPARISON.md#upstream-revisions) |
| [`MOVEMENT_COMPARISON.md`](MOVEMENT_COMPARISON.md) | Complete latest-move comparison of two compatible exports |
| [`FOLLOWUP.md`](FOLLOWUP.md) | Open questions, evidence limits and the expected damage RPC difference |
