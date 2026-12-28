# Active blinds, recipients and duration

To find who received a flash, start with `entries.ndjson`. Each entry is
one observed blind on a particular actor. Use `effects.play_row` to read its
location, `source` for the caster's item and `participants` for the target
and team evidence. One source can affect several recipients. To include
Guide and Stealth sources with **no** observed recipient, start with
`bursts.ndjson` instead.

```bash
python tools/extract_blinds.py --export-dir export --out-dir blinds --with-checkpoints
```

Give the command a new output directory outside a [CLI export](USAGE.md).
Omit `--with-checkpoints` for a main-only export. Check `receipt.json`
for counts, rejection reasons, the time tolerances and the hashes of the
inputs, reader sources and output files. Keep both the export and the
results private. Row ordinals are zero-based in the original source table,
before any selection. Entry and write indices are local to this report.

The measurements below used checkpoint exports of 1,073 replays
on 29 builds. The reader rejected zero selected records. A separate bit
reader checked the parent arrays and commands. Independent joins checked
cast counters, movement samples, cue locations and control windows.

## Reconstruct a lifetime

1. Read `writes.ndjson` for the manager component, actor and channel.
   `ActiveBlinds` is a sparse array at handle 2. Each write has its own
   parent ordinal, element index, changed members and bit offsets in the
   parent. The companion `LongestActiveBlindDuration` at handle 13 is a
   separate scalar. There were 59,175 arrays and 58,834 scalar writes.
   An empty array ends all current entries. There were also 83 nonempty
   arrays with no changed elements and one extra zero byte after the
   normal terminator. The decoder checks this byte.
2. Apply the patch by **array position** and then follow the resulting
   `BlindId` across positions. 140 entries moved, one of them twice.
   Both `BlindId` and `EffectID` must be unique among the current entries.
   A continuing blind can lose its causer. The first value, current value
   and each member's provenance remain available.
3. A new identity normally needs all nine members. In three single-slot
   replacements, the previous blind expired exactly on the first tick at
   or past its nominal duration. The next patch supplied the IDs, clock
   and a different nonzero causer. One also changed config and duration.
   The reader records the inherited members. Other incomplete starts
   are rejected. A damaged update invalidates the affected history.
4. Match a unique `MulticastPlayContinuousEffect` in an earlier packet
   of the same millisecond, on the same target and channel. Verify the
   effect container and all four identity fields. Match removal against
   `MulticastStopContinuousEffect` on that same manager. The reader
   retains the candidate ordinals when a comparison cannot be made.

| Members | Wire checks |
|---|---|
| `BlindId`, `EffectID` | Unsigned 32-bit ID and positive signed 64-bit ID |
| `SourceID` | Indexed FName zero in the earlier layouts, then `DedicatedServerWorldSourceID` |
| `bLocalEffect`, `bTransient` | One bit each, both false |
| `InitialDuration`, `StartNetMovementTime` | Positive f32 seconds and a nonnegative f32 on the 128 Hz grid |
| `BlindConfig`, `CausingActor` | Odd 16-bit packed reference and even 8-, 16- or 24-bit packed reference, including a zero causer |

Through 12.04, `SourceID` precedes `EffectID`. They swap in 12.05.
The indexed `SourceID` layouts through 12.09 use only the parent
window. On measured builds from 13.01, the ordered child rows must
immediately precede the parent. Each child must match its window,
name, coordinates and typed value. The decoder accepts changed member
widths from 1 through 297 bits and checks each member's format. A
checkpoint declaration must have 15 slots. There is no measured manager
population for 12.10, 12.11 or 13.00.

The duration scalar equals the largest initial duration in the active
set on all 59,175 main writes, counting an empty set as zero. Compare
the immediately following scalar on the same coordinates or, for 341
arrays without one, the prior scalar on this component. Choosing the
duration of the blind projected to expire last fails 64 comparisons.

All 29,686 entries have a play. Of these, 29,504 have a matched stop
and 182 remain open. Do not infer a stop from a duration. Among the
stops, 70 report a movement time of -1. For 24,776 others the actual
stop tick equals the start tick plus `ceil(128 * InitialDuration)`.
A further 4,598 differ by one tick. Larger differences remain in
`effects.stop_difference`.

The checkpoint history uses its own declarations, GUIDs, actor opens and
scope. All 61 saved entries uniquely matched a main lifetime on actor,
component, interval and values except for one field. In **all 61** the
checkpoint `CausingActor` was zero. The reader preserves that zero and
reports the comparison separately.

## Check source, team and cast

The causer, its instigator, the instigator's reciprocal player state and
the active inventory item are separate links. Require earlier owner and
instigator writes on the item and one eligible slot. For a Stealth decoy,
the direct owner is insufficient. Require a unique matching item in the
body's inventory. `tracks.ndjson` and `source_references.ndjson` expose
the intermediate evidence. All 29,686 sources resolved in this sample.

| Configuration | Entries |
|---|---:|
| Guide E | 10,423 |
| Phoenix E | 10,365 |
| Stealth Q | 3,019 |
| Grenadier | 2,502 |
| Breach Q | 1,413 |
| Stealth 4 | 1,015 |
| Paprika Q | 521 |
| Nox | 428 |

Of these entries, 19,612 had a direct enemy recipient, 4,473 an ally and
4,043 the caster. The remaining 1,558 include 532 controlled pawns and
1,026 entries without a resolved target. A controlled pawn can receive a
blind without establishing one on its controller's body.

`statistics.ndjson` checks the replicated number of distinct targets.
`amounts.ndjson` gives the change to each target's value. Compare positive
amounts by source body, source state, round, item slot and target state.
Allow a delivery difference of -50 to +2,000 ms and a phase-relative
effect clock difference of at most 50 ms. Require a unique candidate in
both directions. An exact causer already linked to a single cast can
also support a repeated activation whose effect clock stayed unchanged.

There were 27,873 clock matches and 39 further matches through such a
causer. Shifting the comparison by -2 or +2 seconds gave 27 and 28
matches respectively. Team and duration were excluded from selection.
All 27,912 team comparisons agreed, including 4,008 self receipts under
`AlliesBlinded`. Inspect `statistic.amount_difference` before using a
target counter as a duration.

### What a hit cue can establish

For Guide, 8,393 cue calls could be compared with the presence of a
direct enemy entry. Of these, 8,378 agreed. Nine `NonHit` cues had a direct
enemy entry and six `HitConfirm` cues had none. In 86 further cases, a
recipient of unknown relation could have been an enemy and none was
confirmed. Their `enemy_agrees` is null. A known controlled pawn alone
does not make a direct body hit uncertain. Six other source actors had
no cue. A missing cue provides no negative evidence. Across 10,423
Guide entries, the location on the play and that on the cue differed by
less than 0.09 cm. Only 462 pairs were exactly equal.

## Check a reported duration against movement

`motion.aligned` compares an **already observed** direct receipt against
a view estimate. Use `values.InitialDuration` for the recorded duration.
The estimate has no access to that field. It cannot determine visibility,
occlusion, an unobserved hit or what appeared on a player's screen.

* For `n = 128 * StartNetMovementTime` require one row each at `n-1`
  and `n` on the exact body within 210 ms of the entry. Verify actor
  lifetime and physical order. A Boolean, string, null or nonfinite
  coordinate, yaw or pitch leaves the pair at `invalid_sample` with
  no estimated duration. Blend 65% previous and 35% current
  position. Use current yaw and pitch. Integrate prior crouch holds
  over a 35.2-tick transition between 76 and 58 cm of eye height.
* Project the vector from the eye to the play location into that view.
  Let `h` and `v` be absolute horizontal and vertical angles in degrees.
  With `clip` clamping to [0, 1], set `x = clip((80-h)/30)` and
  `y = clip((75-v)/41)`. The usual view factor is the smaller of
  `.02 + .38*x^2 + .60*x^3` and `.02 + .24*y^2 + .74*y^3`.
* Multiply by `max(.1, (6500-distance_cm)/5000)`, clip to [0, 1] and
  multiply by the build and configuration cap in
  [blind_geometry.py](../tools/blind_geometry.py). The range floor
  has little support at extreme distances.
* Guide's cap is `min(2.25, 1 + age_ms/600)`. Measure age from the
  projectile open to the source open. Pair by owner and instigator with
  an earlier close packet 0 to 15 ms before the source opens. Require
  uniqueness in both directions.
* Stealth 4 uses the decoy cue's heading, a 100 cm origin correction and
  a separate cone multiplier. Its view curve and that of Stealth Q on
  11.06 and 11.07 have a higher floor. Unsupported vertical transitions
  remain unmodeled. The output also gives estimates without the cone
  or with full flight when applicable.

The formula was fixed before checking movement fits on 182 held-out
13.05 replays, the largest by file size on that build. The control
takes the same measurements 16 movement ticks later. Samples missing
either tick have no estimate. Four aligned views across all builds had
no supported model.

| Population | Compared | Absolute error <10 ms | Absolute error <50 ms | Mean absolute error |
|---|---:|---:|---:|---:|
| Held out, aligned | 5,979 | 5,873 | 5,951 | 2.03 ms |
| Held out, +16 ticks | 5,978 | 4,316 | 4,768 | 183.00 ms |
| All, aligned | 28,124 | 27,653 | 28,003 | 1.34 ms |
| All, +16 ticks | 28,115 | 20,509 | 22,624 | 177.00 ms |

These are empirical fits to recorded recipients. The held-out set tests
one build. No evidence here establishes that another build uses the same
curves.
