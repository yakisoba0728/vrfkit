# Section, healing and timeline observations

Use a [CLI export](USAGE.md#export) to inspect section writes, check
heal sources or follow a section through time. The reports include raw
windows and replay-local identities. Keep them outside the export and
private.

```powershell
python tools/extract_section_observations.py --export out/replay --out out/sections.json
python tools/extract_healing_observations.py --export out/replay --out out/healing.json
python tools/section_timeline.py --export out/replay --out out/timeline.json
```

Default exports set `quality.checkpoints_enabled` to false and omit
`checkpoint_fields.parquet`. The readers then report zero checkpoint
rows and hash only the inputs present. An export made with
`--checkpoints` must include the table, even when it has no rows.

| Route | Array | Serialized amount |
|---|---|---|
| MulticastNotifyDamage_Point | LifeChangeEvents | DamageTaken |
| MulticastNotifyDamage_Base | LifeChangeEvents | DamageTaken |
| MulticastNotifyHeal | LifeChangeBySection | HealTaken |
| MulticastNotifyOverhealDecay | LifeChangeBySection | DecayApplied |
| MulticastSectionLifeChange | LifeChangeEvents | No amount relation assigned |

## Shared contract

Each section records `ChangedComponent`, `LifeResult`, `DeltaLife` and
`bAliveAfterChange`; the tools check the complete raw array window and compare
every emitted member with its raw parent bits and wire order, against the
measured handle/name/checksum declarations. An observation groups rows by
time, packet, channel, actor, object, export group and outer RPC handle. That
is not an RPC invocation ID, so group counts are not unique gameplay actions.

For the Point and Base damage RPCs, the exact manifest builds
`++Ares-Core+release-13.10`, `++Ares-Core+release-13.11` and
`++Ares-Core+release-china-13.11` use
`LifeChangeEvents` at handle 10 and members 11 through 14. Other builds
use the legacy parent 9 and members 10 through 13. Both layouts keep
`DamageTaken` at 0 and require the same checksums. The heal, overheal-decay
and reset outer RPC handles are 3, 4 and 5 on 11.06-12.00 and 6, 7 and 8 from
12.01 on; the exact outer name and checksum identify the handle. A conflicting
declaration or wire layout breaks timeline continuity.

`LifeResult` is reported section state. The amount comparison sums section
deltas in f64, rounds once to f32 and compares exact f32 bits, signed zero
included (iterative f32 accumulation is reported beside it, never
substituted): DamageTaken against the negative sum, HealTaken and
DecayApplied against the positive sum. A missing value is never filled with
100, zero or a prior state; values above 100 and zero with a true alive flag
stay as sent. None of this is effective HP, armour absorption, death or
healing credit. Checkpoint rows stay separate state evidence, never appended
to main observations or counted as actions.

Every tool hashes its input tables before and after reading and fails if one
changed. `provenance.implementation_sha256` covers the command and every
local Python module it imports, directly or indirectly. This includes
`export_scan.py` for declarations and `domain_lifetimes.py` for the shared
actor history in the healing and timeline reports.
The section reader stops before publication if an f32 or packed reference
disagrees with its typed value, an array parent has a typed value, or a raw
window to be preserved contains non-binary data. A boolean mismatch makes
the section state invalid and keeps the source rows for inspection.

Each JSON write is atomic. The tools reserve `manifest.json` and every
standard export table path, including absent checkpoint tables. They
also protect existing case variants, other existing Parquet tables in
the export and existing `.py` files directly in `tools/`.

## Sections

`extract_section_observations.py` writes `route_declarations`,
`observations`, `checkpoint_observations`, `counts` and `provenance` (schema
1). `source_rows` keeps every selected row, raw window, typed columns and
physical ordinal. Check `section_state.eligible_for_state_comparison`,
`schema_errors` and `ambiguity_reasons` before using the interpreted members;
`section_state.relation` shows a disagreeing amount rather than zeroing it.
Parentless RPCs, orphan children, non-health sections and unresolved section
references are distinguished, and `RespawnNumber`, `VictimRespawnNumber` and
`LifeChangeEventIndex` stay raw tokens. Counts include every route and zero
bucket. Array windows require minimal packed integers and zero padding.
Child indexes use canonical ASCII decimal. Malformed coordinates, conflicting
outer declarations and child names cannot authorize a state comparison.
Each interpreted top-level name and checksum must identify one parameter.
Two handles claiming the same pair make the export ambiguous because the
flattened parameter row carries only its enclosing function handle.
Both the sections and timeline commands print counts of invalid
arrays and groups with schema errors. Each entry in `counts.invalid_reasons`
counts a group once per distinct reason, so these counts can overlap.
Timeline output keeps these counts under `provenance.raw_observation_counts`
and preserves the decoder's `array_error` on each affected barrier.

## Healing

`extract_healing_observations.py` reads `MulticastNotifyHeal` through the
section parser and adds the declaration and heal-name gates, source and
recipient corroboration, and summaries of validated, unambiguous main
observations only (check `amount.status` and `ambiguity_reasons`). A replay
that never declares `MulticastNotifyHeal` has no observations; an observed heal
row without its declaration still fails loudly. A missing `HealCauser` does not
invalidate a verified amount. `EventInstigatorPawn` names
an open character pawn; `EventInstigator` is that pawn's PlayerController and
never joins to `actors.parquet` -- join through the pawn's `Controller` or
`Owner`. Each of `HealCauser`, `EventInstigator` and `EventInstigatorPawn`
must carry a typed `value_i64` equal to its raw window, so an export older than
that typing fails with `untyped reference`: re-export it.
`counts.source_edge_status` tallies every edge status with zeros, because an
`invalid` reference window can accompany a validated amount. A reference with
a mismatched scope, name or checksum remains raw and cannot establish a
source or subject. A schema error also excludes that group from amount sums.
Recipient membership covers every
pawn a manifest player's `SpawnedCharacter` named (`tools/player_identity.py`).
Missing or regressing lifecycle clocks leave the source unresolved. A wake
may change channel only after a dormancy record matching the active actor
and channel. The heal must fit between the same actor boundaries on both
the packet and millisecond clocks. A selected owner or instigator reference
with a missing clock or contradictory order stops publication. A checkpoint
row can match an optional main parameter only if the main declaration
includes it.

## Timeline

`section_timeline.py` writes one document of main-stream `nodes`, `barriers`,
`scalar_warnings` and counts. Each node keeps its source observation, section
index, identity, values and its observed same-reference predecessor with the
numerical difference. `scalar_relation` is the extractor's amount comparison;
`route_arithmetic` tests f32(previous + DeltaLife) for damage and healing and
f32(previous - DeltaLife) for overheal decay, and resets have no incoming
edge. Mismatches and missing predecessors stay visible. A null
`ChangedComponent` reference has no predecessor. Disjoint groups break
continuity through their final physical row, including when another
section or another object of the same actor appears between those rows.

Two ordering policies decide `continuity.eligible` (time order) and
`packet_view.eligible` (packet order); `continuity.game_life` and
`component_life` are always `unproved`. Both need matching active actor and
channel open records (dormancy is not destruction); ties, regressed clocks,
actor/object and scope changes, resets, malformed observations and missing or
changed opaque tokens censor a link. A change of actor class on wake also
breaks continuity. An actor or channel boundary that contradicts the other
clock produces `lifecycle_clock_conflict`. Equal clocks retain their own
tie rules. A token must contain a complete, nonempty bit window.
Packet order also orders distinct
packets within one millisecond, but same-packet observations stay tied, and
checkpoint packet IDs are a separate counter never spliced in
(`provenance.population` is `main_only`).

## Measured corpus

An earlier study compared 714 exports of builds 13.01, 13.02, 13.04 and
13.05 with independent readers.

| Population | Count |
|---|---:|
| Coordinate groups / sections / source rows | 2,883,168 / 4,153,928 / 49,626,044 |
| Observations: Damage Base / Point / Heal / Overheal Decay / Section Life Change | 220,823 / 447,688 / 1,526,040 / 387,660 / 300,957 |
| Parentless observations (Damage Base / Point) | 1,536 / 99 |
| Heal groups without `HealCauser` | 7,833 |
| Timeline barriers / scalar warnings | 1,635 / 46 |
| Eligible comparisons, time / packet order | 1,874,166 / 1,892,315 |
| Eligible comparisons disagreeing with the route arithmetic, time / packet | 13 / 15 |

No checkpoint rows matched these routes. The 46 scalar warnings are all Damage
Point, each one positive f32 ULP; they agree with iterative accumulation,
which disagreed on 1,297 observations of an 11-file pilot, so neither rule is
a game algorithm. The 13 time-order disagreements are OverhealDecay ending at
a `LifeResult` of zero with a small positive one-step residual; the packet
view adds two more of the same shape. The values stay as sent. The heal edge
typing came later: on three fresh exports (13.01, 13.05, 13.06) all 7,711
heal observations validated, with zero `invalid`, `null` or `duplicate`
edges.

A full 1,073-replay (29-build) recheck produced 4,295,405 validated arrays,
zero invalid arrays and zero schema errors (including the legacy heal,
overheal-decay and reset outer handles 3/4/5 on 11.06-12.00). It found 69
scalar warnings, all Damage Point and all matching iterative f32 accumulation,
and 19 packet-eligible route-arithmetic disagreements, all OverhealDecay
ending at `LifeResult` 0 with a positive one-step residual (9.5e-7 to 7.6e-5);
17 were also time-order eligible. These discrepancies are consistent
with clamping and accumulation effects. Preserve the reported values
and keep the arithmetic check separate.
