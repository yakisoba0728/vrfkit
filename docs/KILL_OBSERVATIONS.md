# KillData observations and the kill ledger

Use a [checkpoint-enabled export](USAGE.md#export) from a
[measured build](#measured-builds). Both commands check the main and
checkpoint fields, declarations and reference tables. The ledger also
reads `events.parquet`. Choose output paths outside the export. Keep
the files private because they include source identifiers and raw data.

```bash
python tools/extract_kill_observations.py --export match-export --out kill-observations.json
python tools/extract_kill_ledger.py --export match-export --out kill-ledger.json
```

For a main-stream summary without an export, use
[`vrfkit gameplay --json`](GAMEPLAY_API.md#native-deaths-and-killdata).

## Observations

`extract_kill_observations.py` writes serialized element updates (schema 1,
kind `vrfkit_killdata_observation_export`), not a deduplicated kill ledger. A
replay can repeat a payload, send several elements in one parent array, or
send a partial element holding only `bDidKillTriggerFinisher`, so a missing
member stays `null`/absent and is never copied from another record.

Each observation is keyed by source table, checkpoint identity when
applicable, physical `KillData` parent-row ordinal and element index. It keeps
packet/object coordinates, a parent-raw digest, exact member raw windows and
the measured values (victim, equippable class, weapon theme, assisting
players, damage type/value/region, game time, round timestamp/number,
finisher flag). `time_ms`, `GameTimeElapsed` and `RoundTimestamp` are separate
clocks, never converted into one another. References keep their numeric ID
and scoped resolution status: victim and assisting players against the
matching actor table, the rest against the NetGUID table; unresolved IDs stay
in the output.

The tool fails when declarations differ from the measured group/name/checksum
identities, array framing is incomplete, a nested handle is unexpected, a
typed child differs from its raw window, child coordinates cross scopes, or
children are not physically adjacent to their parent. Name and checksum
selection keep a damaged label from hiding a parent. Packed lengths and
references must use their minimal encoding, padding must be zero, and every
observed assistant list must be complete and ordered. Each checkpoint index
has one text ID. The same ID can recur at another index.

`provenance` records the manifest, input Parquet and transitive reader
SHA-256 hashes. It retains the extractor and `wire_bits.py` hash keys for
compatibility.

## Ledger

`extract_kill_ledger.py` (schema 1, kind `vrfkit_character_death_ledger`)
keeps labelled `characterDeath` events, component-local KillData state and the
links between them, with the whole observation stream in
`source_observations`.

`state_projection.entities` is keyed by `(export_id, object_net_guid,
element_index)`. A complete main observation creates a base state; later
finisher-only updates to that key are revisions. `tools/kill_state.py` fails
on a partial update before a base, duplicate complete keys, conflicting
ownership, duplicate coordinates or an unmeasured partial shape. Checkpoint
observations are snapshots compared against the base and every revision.
The signature uses validated member handles, widths and bytes. Elements of
one parent must agree on the parent digest, actor, component and clocks.
Physical ordinals span the whole source table. A checkpoint row cannot
belong to multiple checkpoint indices, even for different elements.
A nonzero component reference must be distinct from its owning actor.
Absent raw members cannot contribute a value to a revision. Actor and
NetGUID resolution labels depend on the snapshot's tables. Matches keep
`resolution_difference_revision_indices` to identify those differences.
Snapshots never create entities. Unmatched ones stay in
`checkpoint_snapshots.unresolved`.

The ledger validates each `characterDeath` and `roundStarted` payload in
full, including the tag, words, bounded FString, terminator and float value
agreeing with `time1`. Invalid payloads stay visible and cannot join.
A recognized payload under a different event group is retained with
`payload_group`.

Death words name character pawns and KillData names PlayerStates. The ledger
uses each pawn's `PlayerState` field within its actor lifetime to connect
them. A wake on a new channel with the same class
preserves the mapping and increments `actor_wakes`. Subsequent mapping writes
must use the new channel. Both packet IDs and time must be nondecreasing,
and an unorderable update blocks reuse of earlier evidence. A new lifetime
resets the mapping.

A match requires all four conditions.

- Both pawns resolve to the KillData owner and victim.
- `round_number` equals the unique strictly prior validated `roundStarted` word.
- KillData's `time_ms` is 0-50 ms after the event's `time1`.
- There is exactly one candidate on each side.

`same_player_state` and
`different_killer_same_victim_context` describe observed identities, not
suicide or kill-credit rules, and are not summed as kills. The inputs are
hashed before and after; a changed input fails the run.

## Measured builds

`MEASURED_BUILDS` uses the 26 exact release strings in
[`SAMPLED_26`](../tools/export_scan.py). These cover 11.06–11.11,
12.00–12.09, 13.01, 13.02, 13.04–13.06, 13.08–13.11 and china-13.11.
Both readers hash the inputs, then check the build before decoding
observations. Even matching declarations cannot admit another build.
The 12.10, 12.11 and 13.00 CI fixtures have no KillData children and
both commands reject them.

The join table below stops at 13.10; 13.11 and china-13.11 are admitted by the
same build gate without a row of their own here.

| Exports | Validated deaths | Complete main entities | Joins | Unmatched deaths / observations | Finisher revisions | Checkpoint snapshots matched | Lag (ms) |
|---|---:|---:|---:|---:|---:|---:|---:|
| 48 legacy (11.06--12.09) | 7,381 | 7,335 | 7,332 | 49 / 3 | 12 | 73,518 | 8-35 |
| 714 (13.01, 13.02, 13.04, 13.05) | 101,966 | 101,212 | 101,179 | 787 / 33 | 197 | 1,010,872 | 5-41 |
| 38 (13.06) | 5,408 | 5,373 | 5,370 | 38 / 3 | 8 | 53,563 | 7-30 |
| 1 (13.08) | 171 | 169 | 169 | 2 / 0 | 0 | 1,881 | 8-20 |
| 2 (13.09) | 308 | 307 | 307 | 1 / 0 | 0 | 3,079 | 8-11 |
| 27 (13.10) | 2,803 | 2,784 | 2,784 | 19 / 0 | 5 | 21,874 | 8-18 |

In every run no join was ambiguous, no checkpoint snapshot was unresolved,
every finisher revision changed the state (all `false` to `true`), and every
unmatched observation kept same-round, same-victim context with a different
killer. A 100 ms lag cap changed no match. The 714-export run was also checked
by an independent identity reconstruction and join comparison; on 13.06 the
event row counts read straight from `events.parquet` and the standalone
observation document both matched.

At `cb96bd5b` a fresh check of the [48 public legacy matches](LEGACY_BUILD_SUPPORT.md#reproducing-1106--1209)
reproduced the first row, including all 12 revisions and the 8–35 ms
lag range. The Rust main-stream report and Python ledger agreed on
the death and update links, including the 49 deaths and three complete
updates without a match. Only the Python ledger in this comparison
reads checkpoint observations.

## Public example

On the [public 12.09 full match](MOVEMENT_COMPARISON.md#executed-public-input-verification)
at `cb96bd5b`, both the ledger and `gameplay --json` reported 166 native
deaths, 165 unique matches and one death without a candidate. All 165
complete main updates matched, with no finisher revisions. The Python
ledger also matched all 1,651 checkpoint observations. Counting those
snapshots as additional kills would count the same state many times.

To check a single join, use `killdata_join.observation_source_index` on a
`death_events` entry to index `source_observations.observations`. Check
the physical parent ordinal and element index there. A missing index
calls for inspecting the join status and the candidate list.
