# Mode intake verification

`tools/mode_intake.py` has two independent jobs. It checks observed Parquet
exports for Bomb and Swiftplay and compares private discovery, holdout and
control traces for future modes. The harness never writes a profile, changes
a decoder or assigns a queue from a class name. It requires Python with
PyArrow and the local tools checkout.

```sh
python tools/mode_intake.py inspect private/full --expect Bomb --require-checkpoints
python tools/mode_intake.py inspect private/swift --expect Swiftplay
python tools/mode_intake.py verify private/intake.json
```

Exit code 0 reports observations or evidence ready for review. Exit code 1
refuses input with a fixed reason and, where applicable, a numeric unknown
code. Exit code 2 indicates an invalid invocation. Reports contain aggregate
counts. Never share a raw input, trace, recording path or identity map.

## Observed controls

Export the same recording with `vrfkit export` and `--checkpoints` for a
full inspection. A main-only export can be inspected without
`--require-checkpoints`. Provide `--expect` from an independent source.
An observed class pair alone cannot distinguish a custom queue.

`require_profile(mode, build)` recognizes only measured pairs. Bomb appears
on 28 of the 29 measured builds, excluding Global 13.09. Swiftplay appears
on Global 11.06, 13.01, 13.02, 13.04, 13.05, 13.09, 13.10 and 13.11 and
China 13.11. The exact build keys, paths and state group lengths live in
`OBSERVED`, `STATE`, `PACKAGE` and `STATE_SLOTS`. Coverage on one branch
does not authorize another branch.

`inspect_export` verifies each stream from its own tables.

1. Match the manifest flag and checkpoint count. Keep the main tables free
   of checkpoint columns. Join saved rows by checkpoint index and verify
   the label within each index. Labels and actor numbers may repeat across
   snapshots. Require a separate registry, actor history and declarations
   for every stream.
2. Find one unambiguous active GameState actor. Check the live channel,
   declaration and transmission of `GameModeClass` at handle 14 with
   checksum 3576505449. Require one canonical packed object reference with
   exact consumed width, a matching class leaf and the expected root package.
   Check the state group length when supplied by a checkpoint. Require
   agreement on the mode across all streams. A stale, missing, duplicate
   or conflicting reference fails the check.
3. Use the existing team decoder for sparse `Wins` and `Points`. Track
   each scoring unit and counter independently. Count explicit zeros,
   single-counter updates, changes and decreases. A first value has no
   measured delta. A decrease alone cannot prove a reset. The separate
   player score component remains an inventory count.
4. Validate the declared zero-body round reset RPC, GameState phase
   properties and broadcasts, transition order, pause bits and completion
   codes. Keep repeats separate from phase changes. Retain numeric completion
   codes. Each stream starts with unknown state.
5. Count all `RespawnNumber` matches separately from verified inventory
   writes on live character bodies. Require a valid inventory owner, slot,
   checksum and integer window before comparing counters. Validate the
   character reference and three vector arguments of a complete, contiguous
   `MulticastResetForRespawn` call. Pair a single reset and a single unit
   increment on the same body at the same millisecond within one stream.
   Report unpaired evidence separately. Distinguish a reset with no write
   from a reset with only an initial counter. A first value of one cannot
   establish a unit increment. Packet numbers can differ.
6. Count the `CallingPlayer` heads of measured modifier notifications.
   Require a live modifier manager, a matching component registry entry,
   the receiver and argument declarations and an exact packed reference.
   Count `ClientNotifyValueChanged` and `ClientNotifyTriggered` separately.
   On Global 13.01 the GhostInput and CharacterChange receivers use `_h0`
   without a checksum on the row. These are included in
   `modifier_change_heads` and separately in `modifier_handle_only_heads`.
   A second argument never adds another head. Flat rows cannot establish
   the complete RPC boundary or a new modifier value.

`main` and `checkpoints` are separate count maps. Inventory leads such as
`PlayerArray` and modifier heads do not establish player identity, custom
queue status, a scoring rule or a winner. Missing counts have no observations
in the inspected scope. A successful inspection is a positive control for
the measured routes only.

## Preparing a private candidate intake

Collect three independently captured recordings. Capture one complete
positive discovery case, one untouched holdout and one known-mode standard
control. Prefer a matched map and build. Authenticate ruleset, variant,
settings, region, map, queue and final results outside both decoders. Keep
the original header, metadata, chunk and event group inventory, missing
groups, declaration chains, owner histories, static indices, argument order,
type evidence and raw windows in private storage. Record clock boundaries
and which saved streams actually exist. Investigate each unsupported case
separately before proposing a profile.

`verify_intake` checks a normalized comparison document. The Rust and Python
traces must come from independent readers. The caller attests the source,
capture independence and identity mapping. The verifier cannot authenticate
a recording, prove readers independent, or infer the meaning of an arbitrary
unknown wire format. It independently decodes the class reference, checks
raw window framing and declarations, compares both readings and replays
the reported semantic operations against a third source. An agreed synthetic
fixture is useful for testing the gate only.

The executable examples in
[the intake tests](../tools/tests/test_mode_intake.py) construct all five
candidate documents with `dossier(candidate)`. Their paths, numbers and
windows are synthetic. Keep real traces out of the repository.

### Schema 1

Use strict UTF-8 JSON with unique keys, at most 64 MiB. Objects have closed
key sets. Integers are unsigned 32-bit values unless the checker imposes a
smaller bound. Boolean and floating representations cannot stand in for
integers. Ordered lists have at most 65,536 elements and the roster at most
256 players. Use local ordinals in place of identifying labels.

- The root contains `schema` equal to 1, `candidate` and `captures`.
  Candidates are exactly `Team Deathmatch`, `Deathmatch`, `Skirmish`,
  `Escalation` and `Custom`.
- Each capture contains `role`, `provenance`, `inventory` and `streams`.
  Require one each of `discovery`, `holdout` and `control`, distinct
  capture ordinals and distinct main trace windows.
- Provenance contains `source` (`observer` or `official`), positive local
  ordinals `capture`, `variant`, `settings` and `map`, `ruleset`, `queue`
  (`custom` or `standard`), `region` (`global` or `china`), exact `build`,
  `unit` (`team` or `player`), `units`, `rules` and `identity`. `units[p]`
  is the zero-based scoring unit for player `p`. Unit IDs are contiguous.
  Individual scoring requires `units[p] == p`. Match the build, region,
  ruleset, variant, settings, unit type, rules and identity on the holdout.
- `identity` is `[stateClassPath,modePackage,[slots,handle,crc]]`.
  The state path includes its class leaf. The package is the resolved
  target's outer package. A known control must match an observed pair.
  A new mode cannot borrow either known class path.
- Inventory contains `header_strings`, `chunks`, `chunk_bytes`,
  `event_groups`, `event_bytes`, `duration_ms` and `checkpoints`. The
  first six are totals. Use zero for both event totals when absent.
  `checkpoints` lists nondecreasing snapshot start times within the
  duration. An empty list explicitly records no saved streams.
- `streams` contains the main stream first, then each checkpoint in order.
  Each stream contains `index`, `start`, `identity`, `actors`,
  `declarations`, `rust`, `python` and `truth`. Main has null index and
  start zero. Checkpoints have consecutive zero-based indices and matching
  inventory starts. Discovery and holdout must agree on the presence of
  checkpoint evidence.

### Per-stream evidence

`actors` lists `[actor,receiver,channel,openPacket,closePacket]` entries.
Use a fresh positive local actor number per lifetime. An omitted close is
represented by null. A closed lifetime excludes the closing packet. The
same channel can be reused only after the prior lifetime closes. The
stream `identity` object contains `state`, `actor`, `channel`, `packet`,
`name` equal to `GameModeClass`, `slots`, `handle`, `crc`, `width`, `raw`
and `objects`. Each registry entry in `objects` is
`[reference,leafOrPackage,parentOrNull]`. Resolve only a canonical, positive
class reference through this stream's registry and lifetime.

`declarations` maps operation names to objects with `receiver`, `slots`,
`handle`, `crc`, `width`, `shape` and `codes`. Use a positive local shape
ordinal for the measured layout, including its type, array shape, static
index and argument order. Keep the same ordinal mapping across the cohort.
Require consistent receiver lengths, in-range handles and checksums.
Record allowed integer codes explicitly. A declaration without a matching
discovery transmission cannot authorize a holdout operation or code.
Discovery main and saved layouts are checked separately.

Both reader objects have `build`, `index`, `windows`, `outcome` and
`refusals`. A window contains `op`, `t`, `packet`, `actor`, `channel`,
`handle`, `crc`, `width`, `shape`, `raw`, `used`, `code`, `args` and
`delta`. Use absolute replay milliseconds and nondecreasing packet and
time order. Supply exactly the bytes for `width` bits in lowercase hex with
zero high padding bits. Require `used == width` and a width from 1 to
65,536. These are normalized operation windows. Preserve the original
wire framing, including zero-argument calls, in the private source evidence.

| Operation | Ordered arguments | Check |
| --- | --- | --- |
| `warmup`, `live`, `clock`, `reset` | `[remaining]` | Initial warmup then live on main. A saved stream can open live. Clock readings cannot increase without an explicit boundary or move during a pause. A reset clears prior scores and progression. |
| `join` | `[player,unit,controller]` | Exact roster membership and unique active controller. |
| `disconnect` | `[player]` | Release the active controller and body. |
| `spawn` | `[player,body]` | A fresh body for a joined player. Check the variant's spawn restriction after death. |
| `death` | `[player,body,killer,assistant]` | Require the current body. Allow null killer or assistant. Keep self, environmental and same-unit deaths separate from opposing kills. |
| `score` | `[unit,value]` | Update only this unit. A known prior value requires the exact nonnegative delta. A decrease needs a witnessed reset. |
| `stage` | `[unit,index]` | Track unit progress independently of team score. |
| `credit`, `equip` | `[player,value]` | Record personal contribution and actual equipment separately. |
| `orb` | `[player]` | Require a current body. |
| `modifiers` | `[pause,restore,autoRespawn]` | Three integer flags. Begin main with all off. Change one flag at a time and enable at most one. |
| `pause` | `[flag]` | A literal change between 0 and 1. |
| `finish` | `[reason,...winningUnits]` | Finish in live play with complete scores. A draw has no named winner. No subsequent windows. |

Use null `delta` for a first score after initialization or reset and every
non-score operation. A main capture must show the roster, warmup, live
phase, a measured score increase, a clock decrease and completion. A saved
stream needs an initial phase and a score observation. Missing scores stay
null. A snapshot never inherits a result from main.

### Acceptance gates

`outcome` contains `scores`, `winners`, `ranking` and `finish`. `truth`
contains the same fields plus `source` equal to `scoreboard` or
`recorded_events`. Use a null finish and empty winners for snapshots. Only
individual Deathmatch main traces use a ranking, with competition ranks
such as `[1,1,3]`. Require exact equality between readers, independent replay
of sparse changes and the external result, including the holdout.

Each `refusals` object gives positive counts for `wrong_build`,
`neighbor_handle`, `changed_crc`, `wrong_receiver`, `stale_actor`,
`array_shape`, `omitted_value` and `truncated_body`. Run each challenge in
both readers and every stream. The verifier also applies these mutations
locally to an observed score window. Reject unexplained bits, unsupported
codes, layout changes and differences in ordered windows, counters or
outcomes.

| Candidate | Rule fields and required positive evidence |
| --- | --- |
| Team Deathmatch | Positive `limit`. Show team score, opposing kill, assist, simultaneous deaths, respawn and stage advance. Record an orb if present. Cover both score-limit and timed finishes across the two captures. |
| Deathmatch | Positive `limit`. Show a nonzero warmup score, explicit reset and zero, kill, self or environmental death, respawn, individual leaders and any ties. Check timed or score finish against the clock or limit. |
| Skirmish | Exact `sizes`, `spawn` (`round` or `respawn`), `loadout` ordinal and `victory`. Require observed equipment, death and a reset or respawn. For elimination the winning unit must be the sole surviving unit. |
| Escalation | Positive `last_stage` and `threshold`. Separately witness kills, personal credit, team advance and a delayed equipment change. Cover a final-stage win and a timed finish. |
| Custom | An observed underlying Bomb or Swiftplay ruleset with empty `rules`. Match the standard control by build, region, map, variant, settings, roster units, ruleset and class identity. Exercise a pause and resume, a restore with reset or an actual modified respawn. |

The final report separates candidate and control counts for main and saved
streams. `ready_for_review` always carries `profile_enabled: false`.
A successful comparison authorizes no new ruleset, build, receiver, stream
or modifier. Keep unobserved cases disabled pending a separate implementation
and review against authenticated recordings.
