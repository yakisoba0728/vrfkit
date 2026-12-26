# KillData observations and the kill ledger

Two commands read the measured `KillData` array rows of one export made with
`--checkpoints` (both read main and checkpoint field, declaration and
reference tables):

```powershell
python tools/extract_kill_observations.py --export out/replay --out out/kill-observations.json
python tools/extract_kill_ledger.py --export out/replay --out out/kill-ledger.json
```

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

Both tools accept 11.06--12.09, 13.01--13.06 and 13.08--13.11 plus china-13.11 (`MEASURED_BUILDS`) and refuse
12.10, 12.11, 13.00 and any future build before reading a row, even one whose
declarations happen to match: parser support is not enough, and those three
builds emit no KillData children.

The join table below stops at 13.10; 13.11 and china-13.11 are admitted by the
same build gate without a row of their own here.

| Exports | Validated deaths | Complete main entities | Joins | Unmatched deaths / observations | Finisher revisions | Checkpoint snapshots matched | Lag (ms) |
|---|---:|---:|---:|---:|---:|---:|---:|
| 48 legacy (11.06--12.09) | 7,381 | 7,335 | 7,332 | 49 / 3 | 12 | 73,518 | 8-35 |
| 714 (13.01--13.05) | 101,966 | 101,212 | 101,179 | 787 / 33 | 197 | 1,010,872 | 5-41 |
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
