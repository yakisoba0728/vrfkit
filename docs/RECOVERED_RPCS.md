# Accounting for unresolved ClassNetCache payloads

The exporter preserves the raw windows it cannot split under a declared
actor or component. Most of the large ones carry replicated arrays. The
rest include single RPCs whose source group is only an instance name. Use
the readers below with a checkpoint export. They leave the original rows,
quality counters, CLI and Parquet schemas intact.

## Start with the original row

```bash
python tools/check_preserved_windows.py --export-dir match-export
python tools/extract_recovered_rpcs.py --export-dir match-export --out-dir recovered-rpcs
python tools/extract_map_targeting.py --export match-export --out map_targeting.json --recover-unresolved
```

The first command checks both streams. The second writes `calls.ndjson`
and `receipt.json` for the supported main-stream RPC routes. The third
adds the recovered map and teleport records to the map report. All three
take the original export as input.

Each call record gives the zero-based physical row ordinal in
`fields.parquet`, its identity and `raw_bits_hex`. On success look up
`call.declaration_group`, `function_handle` and `function_checksum` in
the main manifest. A function can inherit a different `parameter_group`.
The body and parameter offsets are in **bits from the start of the
original row**. A rejected candidate carries a reason in `status` and a
null `call`. The RPC command returns nonzero on rejections. A selected
window with a non-null, non-binary `raw_bits` value cannot be preserved
and stops publication. An instance outside the reader's selection has no
call record. Run the first command to detect such gaps and inspect the
first failing ordinal in each stream.
Keep reports, field traces and exports private.

### Disjoint populations

Across 1,073 recordings on 29 builds the two main-stream marker fields
held 5,872,420 primary windows. The table counts each exactly once.

| Reader | Whole payload | Post-RepLayout tail |
|---|---:|---:|
| [Gameplay effects](GAS_AND_PATCHVOLUME_INVESTIGATION.md), ordinary components | 4,150,032 | 98,220 |
| Gameplay effects, wall-trap components | 495 | 1 |
| [Ground volumes](GROUND_VOLUMES.md) | 27,478 | 10,333 |
| Recovered single RPCs | 1,585,861 | 0 |
| **Main total** | **5,763,866** | **108,554** |
| Checkpoints, gameplay effects | 0 | 1,682 |

* `__vrfkit_unresolved_class_net_cache_payload__` uses handle
  `0xffffffff`. `__vrfkit_unparsed_rep_layout_tail__` uses handle 0.
  Both have null compatible checksums. A tail starts after the parsed
  properties in the same block.
* The extra `_cnc_h1` row after a bare `AbilitiesAndBuffsComponent`
  payload is a second view of that same data. Its coordinates, bit
  count and contents must agree exactly with the enclosed body. An
  orphan, duplicate or missing child fails the audit. Directly named
  gameplay effect fields are outside these two marker populations.
* In each stream, the marker rows must sum to
  `net.unresolved_rpc_payloads_preserved` and `net.rpc_stream_failures`.
  Their bit counts must sum to `net.skipped_bits`. The audit separately
  reconciles `sink.rep_layout_cnc_tails_preserved`, the attempted parent
  count and zero unwalked parents. The exporter still reports the
  original failures. This table measures the additional readers.

## Why the call boundary matters

1. Select a measured source before reading its handle. Check the build,
   actor and object, including the outer actor of a dynamic component.
   A placed actor can open with no class path. Check its exact instance,
   `PersistentLevel` and level package instead. The two Plummet instance
   suffixes have a restricted shape. A preserved call has no typed
   projection. A supporting field can supply only its expected scalar,
   and that scalar must agree with the raw bits.
2. Use the **declared slot count** of the candidate ClassNetCache. The
   largest exported handle only describes what this replay has declared
   so far. Checkpoint group declarations can confirm the count or veto a
   conflicting one. `slot_evidence = measured_build` records the limited
   cases using a measured count when checkpoints have no such group.
   Placed actors require checkpoint confirmation. All function and
   transmitted member names and checksums come from the main manifest.
3. Read `SerializeInt(max(slots, 2))`, then an IntPacked body length in
   bits. The length must equal the entire remainder. Check zero padding
   outside the row's bit count. A parameterless command has zero **body**
   bits. There is still a handle and a packed length in its outer window.
4. A parameterized body starts with a zero checksum flag. Each member
   has an IntPacked handle encoded as its zero-based index plus one,
   a positive IntPacked width
   and a bounded value. Handles increase in declaration order. Packed
   zero terminates the stream. Omitting every member takes **nine** body
   bits. An omitted member has no value or offset.
5. For the three measured array parameters read the packed size,
   consecutive one-based indices, terminated child lists and final
   zero array index. Match the nested declarations. Check exact
   consumption at every level. Never accept a plausible prefix.

For example, the wall-plate `OnDie` signature has both a true empty
layout on four early builds and a parameterized layout later. Of 4,354
wall or shootable death calls, 28 have zero body bits, 162 have an empty
parameter list and 4,164 carry a damage causer. All 4,164 explicit
references also occur as `DamageCauser` on the same target and tick.
Moving the comparison forward two seconds finds zero.

## Recovered calls by family

The table groups physical calls by the observed instance route. A single
call can have multiple locations, multiple references or no parameters.
The [signature tables](../tools/rpc_signatures.py) contain the exact
build exceptions and member checksums. Separate [state
profiles](../tools/state_rpc_signatures.py) restrict actors and handles
for the empty state and projectile commands.

| Family | Calls | Checks and limits |
|---|---:|---|
| Damage sections | 696,673 | 477,808 life notifications, 111,911 new owners and 106,954 clears. Owners resolve to a damage handler with an outer. A life notification can omit the amount while transmitting `bNewAlive` |
| State-machine resets with own state | 281,393 | One later `CurrentState` write on the same tick, actor, component and channel, with a state owned by that actor. The write retains its own packet and ordinal. Its packet cannot precede the command |
| Synchronized timers | 157,283 | 108,436 expiry writes, 26,406 duration calls and 22,441 stops. A duration can be omitted on the measured expand timer |
| Tactical map and teleport | 127,662 | Six slots on the early route and twelve later. 31,268 single clicks and 24,732 array calls. Also clears, stops and map closes |
| Attacker and defender announcers | 98,311 | A static event and package, three-bit priority 3, three audience flags, a binary64 timeout of 1 or 5, one switch pair and a signed seed. Switch words were both zero. Keep them as words |
| Additional state, cover and projectile commands | 47,801 | Empty commands checked against observed actor lifetimes and per-route evidence. Includes three secondary reset machines |
| Kill or assist notifications | 18,962 | A victim reference and either an omitted response or an explicit zero byte |
| Dagger projectile calls | 9,921 | Ten measured projectile classes, three binary64 location components and a unit direction. The declaration spells it `FiringDireciton` |
| Hitscan notifications | 5,336 | Rotation components under `249`, translation and unit scale. All 2,078 transmitted damage-response elements contain an explicit null reference |
| Trap transitions | 3,776 | Three-bit numeric state under two component names and three actor classes |
| Placed actors | 138,743 | 112,497 wall, shootable, switch and bomb-site commands, 21,166 ambient calls, 5,001 control panel calls and 79 break, door or barrier commands |
| **Total** | **1,585,861** | Main stream only |

### Independent evidence and counterexamples

* **Map clicks.** The additional coordinates comprise 31,268 single
  vectors and 29,793 elements of one- or two-point arrays. The
  `ChooseTeleportSpot_StateComponent` route contributes 1,569 of the
  61,061 coordinates. Each of its 769 later array calls repeats a single
  point from the same tick. Retain both calls and their distinct roles.
  A cursor sample alone cannot establish a confirmed click.
* **Announcer.** 24,239 `LastStanding` observations have an opposing
  `OneEnemyRemaining` observation at the same time, including
  multiplicity. The two-second shift matches zero. All 11,347
  `ObjectivePlanted` events are within 28 ms of the corresponding
  plant event. Timeout and seed handles move across revisions and the
  priority checksum changes. Do not infer an audible event at a client.
* **Timers.** Comparing `NewNetExpireTime` directly to the file time
  in seconds put only 5,028 of 108,436 differences between -0.25 and
  60 seconds. In a separate movement comparison, 25,466 writes with a
  duration earlier on the same component and tick had a movement clock
  within 30 ms. Expiry minus that clock agreed with duration within
  150 ms in every case. Adding two seconds to the expected duration
  matched zero. A stop can occur well before expiry.
* **Victims.** Of 18,962 kill-or-assist notifications, 18,869 have a
  death event naming that victim within 50 ms. The two-second shift
  matches zero. This does not identify the killer. Compare the actual
  damage call, kill update and death event in `extract_combat.py`.
* **Transitions.** 3,432 of 3,776 trap calls have a later same-tick
  write of the same state. The two-second shift matches zero. All 298
  calls carrying code 6 coincide with actor close and have no state
  write at that tick. Keep the command and the state observation
  distinct.
* **State commands.** Among 38,184 additional commands tested against
  state histories, the target is the last written state in 27,040
  cases and the next state within 16 ms in 7,017. The remaining 4,127
  require specific neighboring states or secondary-machine evidence.
  Testing two seconds earlier still matches 11,335 targets, and two
  seconds later matches 1,218. Duration alone cannot choose an alias.
  Other routes use ordered projectile commands, a wave initialization
  or the three distinct covers opening the same sequence.
* **Placed actors.** All 39,765 phase values agree with both the game
  state and controller at the same tick. All 750 bomb locations agree
  byte-for-byte with the plant RPC. Neither comparison matches two
  seconds later. All 1,166 measured ambient actors produce one command
  per round start, zero or one millisecond later. Control panels produce
  2,476 ordered pairs of stops and 49 plays linked to a user and input.
  Instance identity alone cannot establish the meaning of an empty body.

## Check the declaration order

```bash
cargo +1.86.0 run --release --locked -p vrfkit --example field_exports -- match.vrf > trace.tsv
python tools/check_rpc_frames.py --export-dir match-export --trace trace.tsv
```

Use the **same recording** for both commands and check the first command's
exit status before using the file. The [Rust frame
observer](RUST_API.md) visits declarations before that frame's packets.
The example accumulates global packet ranges across chunks. A frame can
have no packets and distinct frames can share a timestamp. The numeric
trace is provisional until its final summary. The checker compares the
summary, path indices, handles, checksums and slot counts with the main
manifest. It rejects a missing, repeated, contradictory or late field.
These consistency checks cannot prove two files have the same origin.

A useful negative control is to try **only the envelope** against other
declarations in the same frame. The checker reports how often several
match. An empty body often fits unrelated commands. Even a matching
parameter declaration can be inherited by several caches.

For example, the base and child kill-or-assist caches declare the same
function with the same checksum and width. In all 507 recordings with
the timed component its first call coincides with the base declaration.
The timed component uses that cache. The two other measured components
use the child. Five ambient instances similarly use the MultiPosition
cache and a base parameter group. For armor, the first calls across
3,170 declarations of the three handles line up with the basic armor
cache. Exports now bind the section's RPCs to that Blueprint cache.
`armor_cache_rows` counts its rows separately from preserved windows.
`extract_recovered_rpcs.py` reads only whole unresolved calls, so
already split parameters do not appear a second time in its output.

Use `extract_armor.py` for the named Blueprint parameters, the native
and whole-envelope forms in older exports, and checkpoint properties.
Its `blueprint_parameters` counter counts calls, including the zero-bit
clear marker. Parameter bit offsets refer to the source row, so a split
owner GUID starts at zero. The amount and flag of a life update must be
adjacent rows of the same call.

The original raw windows remain the authority. Exact framing proves the
limits of a call. The selected declaration, reference checks and adjacent
observations give evidence for its interpretation. Extending a route to
another actor, build or wire form requires repeating those checks.
