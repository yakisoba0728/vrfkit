# Patch components, fragment changes and observed effects

Use these reports with a [checkpoint export](USAGE.md#export). The joins use the
main stream. Each command takes a new output directory outside the export.

```bash
python tools/extract_patch_geometry.py --export-dir match-export --out-dir patch-geometry
python tools/extract_patch_effects.py --export-dir match-export --out-dir patch-effects
```

To find a damage or effect reference, start with `observations.ndjson` in
the effects report. For the complete cell history, match `patch_net_guid` to
`components.ndjson` in the geometry report. To inspect a covering cell, use
its `physical_row_ordinal`, `entry_index` and `item_index` in
`fragments.ndjson` and `ground/items.ndjson`. Ordinals are zero-based within
one export. The geometry report examines a whole history, including later
writes. The effects report uses the state seen so far.

Both commands retain the [ground reader's](GROUND_VOLUMES.md) raw windows and
receipts in `ground/`. The effects report also keeps the
[gameplay effect reader's](GAS_AND_PATCHVOLUME_INVESTIGATION.md) results in
`effects/`. Rejected windows keep their audit records. If a retained
`raw_bits` value is neither binary nor null, the reader cannot publish the
report. Check the parent and nested receipts before using the results.
The [ground reader](GROUND_VOLUMES.md#current-route-selection) admits
different builds for the bare and declared routes. On a rejected prefix
or window, check `rejection_reasons` and `unassigned_window_ordinals`
in the geometry receipt. Counts below cover a historical run of 1,073
replays across 29 builds, including files with no patches.

## Which actors send cells

Of 13,520 patch actors, 13,514 send component properties on 26 builds.
The bare route is an even object named `PatchVolume` under the patch.
The 68 declared objects are named `GroundVolume` under
`Patch_Pandemic_X_Circular_C`. Six earlier actors of the latter class
on 11.09 and 12.00 send neither of these component routes.

| Main-stream source | Windows | Owner or component evidence |
|---|---:|---|
| Bare whole ClassNetCache payload | 27,478 | `PatchVolume` |
| Bare post-RepLayout tail | 10,265 | `PatchVolume` |
| Declared post-RepLayout tail | 68 | `/Script/DynamicVolume.GroundVolumeComponent` |
| Total | 37,811 | 9,827 actors on 25 builds, 357,024 cell writes |

There are 37 Deadeye actors with zero scale, a final count of zero and no
cells. All 3,650 Thorne slow fields send attachment information without
`FragmentInfo`. They and six early Pandemic actors instead carry a
[separate cellular grid](CELLULAR_PATCHES.md) in an actor RPC.
The three builds without either prefix or cells are 12.10,
12.11 and 13.00. On 13.09 only the attachment case occurs.

## Reading the component

`prefix.ndjson` retains all 80,093 selected writes. The bare rows lack names
and checksums. `patch_components.py` takes the handle in that replay's
component declaration and requires the expected name **and** checksum,
owner class, build, channel, lifetime and object chain. It checks declared
rows against their own identity as well. A general component remap would
miss the version changes and the separate tail grammar.

| Handle | Declared field | Checksum | Observed representation |
|---|---|---:|---|
| 1 | `bIsActive` | 2967469237 | One bit, true in all 9,864 writes |
| 2 | `AttachParent` | 4168371630 | Packed `SceneRoot` reference under the patch |
| 4 | `AttachChildren` | 810359350 | One shape in a 64-bit dynamic array |
| 9 | `RelativeScale3D` | 2597833350 | Three equal doubles on the bare route |
| 14 | `bShouldBeAttached` | 78135473 | One bit, true on all 13,514 components |
| 19 | `VolumeMaxExtentShape` | 3308540791 | Shape reference from 11.10 onward |
| 20 | `Translation` | 475238650 | Three doubles through 11.09 |
| 21 | `Scale3D` | 2542820640 | Three doubles equal to 160 through 11.09 |
| 22, 20 or 21 | `FinalCount` | 2642881703 | Signed 32-bit integer |

`FinalCount` moves from handle 22 through 11.09 to 20 on 11.10 through
12.04, then 21 from 12.05. The earliest empty Deadeye instance omits
`Translation`. Thorne sends only handles 2, 14 and either 4 or 19. The
declared route omits handle 9.

The child array carries count 1, index 1, member handle 5
(`AttachChildren`, 204961225), width 16, the packed reference and two zero
terminators. Packed integers must be minimal. The odd shape reference resolves
to `CapsuleComponent_0` on the bare route and `BoxComponent_0` on the declared
route. Its outer is the component. All 9,700 instances that send both the
array and `VolumeMaxExtentShape` name the same shape.

## Three ways to count fragments

Read `components.ndjson` for per-component counts and `fragments.ndjson`
for the source and replacement addresses. The three identifiers answer
different questions.

| Identifier | What the history shows |
|---|---|
| `item_id` | 356,898 distinct FastArray items summed across components. New IDs start at 1 and grow consecutively. There are 126 resends and no deletes. |
| `fragment_id` | The member named `253` is present from 12.08. There are 337,138 distinct IDs across 9,303 components. In 9,029 components the IDs run from zero without gaps. |
| `grid` | 355,314 distinct XY positions across all components. An XY can have multiple items, including polygons at different heights. |

All 9,864 final counts equal the number of distinct **network items**. The
count includes items whose last state is 3. Excluding those gives 356,745.
In 9,749 cases the count is the field immediately **before** the last
cell window in the same packet. In 78 cases it arrives in a later packet.
The other 37 are the empty Deadeye instances. Wait for the history to finish
before comparing the count.

Each of 153 status-3 writes has a later item in the **same delta** with
the same fragment ID and XY, a new network ID, a changed polygon sharing
at least one old point, and changed travel distance. In 126 cases the old
item was seen earlier. Its sole change is status, 125 from 2 and one from 1.
The other 27 first appear in state 3 in the declared route. The pair can
have intervening items. Use the `pair` links instead of assuming adjacent
IDs. `patch_fragments.py` checks base keys, ordered windows, complete items
and paired replacements before exposing a component history.

## Status, radius and flags

The component bit at handle 1 and the cell's `bIsActive` (518428974) are
separate fields. The per-cell bit is true on only 1,059 of 351,354 bare
writes, all on Deadeye. In 399 of 3,289 Deadeye histories with cells,
one window starts with one to six true bits. This can be the first,
second or third window. In the other 2,890 histories all bits are false.
On the declared route the bit is true on all 5,643 writes outside state 3
and false on all 27 in state 3. These patterns do not establish a damage or
effect gate.

`patch_geometry.py` recovers the grid from repeated polygon vertices,
without using status or travel. It subtracts the nearest whole number of
grid steps relative to spawn on each axis, bins the residual positions
at 0.001 world unit and takes the median in the unique most populated bin.
This catches shifted grids. A vertex within `1e-5` of the grid on both
axes is a corner. A bare grid uses 160 units with no turn. Its rotation
score wins uniquely on 9,741 objects and ties on 18. The declared grid uses
200 units and the best of four quarter turns. All 927,283 measured corners
belong to their named squares under these frames.

For the bare route the observed nonzero `RelativeScale3D` components are
415 for Pandemic acid and Sarge, 440 for Phoenix, 565 for Deadeye,
585 for Aggrobot, 590 for Nox and 615 for Cable and NetToss.
Treat this value as a radius about the patch's **spawn XY**.
`circle.outer_evidence` tests both of the following.

1. At least one nominal corner of the fitted square is beyond the radius.
2. The polygon has an exterior segment or a vertex within 0.1 unit of the radius.

This test is false on all 124,683 state-0 writes and true on all 139,393
state-1 writes. Just testing the farthest corner misses 17. State 2 occurs
on both sides, with 53,498 false and 33,654 true. A missing in-radius corner
also fails as a classifier. It occurs on 74,710 of 87,152 state-2 writes
and 5,608 state-0 or state-1 writes. The
[enum labels](GROUND_VOLUMES.md#names) remain limited to 13.06.

## Travel and observed paths

For every one of the 339,070 writes with per-vertex distances,
`TravelDistance` equals the **bit-exact f32 mean**. Add in transmitted order
with f32 rounding after each addition, then round the division by the
vertex count to f32. Rounding only at the end disagrees 69,742 times,
reversing the order 76,192 times and multiplying by a rounded reciprocal
21,794 times. Three absolute errors against a higher precision mean slightly
exceed the original audit's `1.35e-6` tolerance.

Of 880,536 grid corner distances, all admit one displacement-compatible
pair of straight and diagonal step counts within `1e-5` under the reader's
64-step bound. Costs are 1 and `sqrt(2)`. The measured paths need at most
13 steps. Direct unobstructed octile distance misses 38,228 corners.

`fragment_paths.py` also tests whether actual neighboring vertices support
a chain of these increments from the origin. There are 37,505 zero-distance
origin observations, 842,941 other observations with a chain, and 90 without
one. An edge is an XY comparison. The earliest available predecessor for
22 observations arrives later in wire order, and 11,470 chosen edges have a
height difference over 100. This cannot establish a walkable route or the
order in which the game computed the grid.

For each off-grid vertex with distance data, the report tests all axial and
diagonal rays from corners in the same polygon. `advance` is the larger
absolute coordinate difference. `offset` is the distance increment times
the grid spacing, divided by `sqrt(2)` on diagonals, minus `advance`.
The comparisons allow 0.01 unit.

- For bare polygons, radius contacts commonly give zero offset. Other
  candidates use +2, -1 or the one-unit lower limit. There are 673,559
  vertices with one match, eight with multiple matches and 5,091 without one.
- For declared polygons all 7,239 have one match. An axial advance of 20
  has zero offset in 2,990 cases. The other 4,249 give -25.

These are measured alternatives. The report preserves contradictory rays
and the original coordinates.

## Direct causers and player position

`patches.ndjson` keeps the patch owner, instigator and count evidence.
A wake can change channels after dormancy. The original spawn remains
in force. Conflicting lifetimes or clocks stop the report. Every selected
reference and prefix must have valid call coordinates. A conflicting typed
value rejects the write and clears its previous value before the next join.
`observations.ndjson` records 84,582 changed gameplay effect items naming a
patch as causer and 93,770 `MulticastNotifyDamage_Base.DamageCauser` writes.
Repeat observations count. On every effect the source equals both the
preceding patch instigator and the preceding owner of the associated item.
The associated item equals the patch's own owner in 76,624 cases. There
are 5,233 null owners and 2,725 other references. Keep these roles distinct.

The report selects the last movement row by packet and physical ordinal
for the target character with packet no later than the observation and
age 0 to 50 ms. It tests boundary-inclusive XY containment against the
latest polygon for each network item in field order. Of 178,352 references,
171,585 have geometry, 158,459 have position and 151,740 have both.
At least one polygon covers XY on 127,265 of those comparisons. A second
reader using winding numbers independently checked the point tests.

| Same polygons, paired samples available | Pairs | Original XY covered | Control XY covered |
|---|---:|---:|---:|
| Same character two seconds earlier | 145,112 | 121,338 | 67,923 |
| Same character two seconds later | 144,052 | 120,110 | 35,403 |
| Other characters at the observation | 1,199,781 | 1,007,182 | 66,397 |

Overlaps give 127,297 covering cells. The cell bit is false on 121,497,
including 64,474 damage observations with exactly one covering cell.
The sampled movement Z is outside the reported floor-to-ceiling range
on 115,404. Six covering cells are in state 3. Accordingly, the reader
keeps explicit causers even when geometry, flags, height or movement are
missing or disagree. Containment alone never creates an effect or credits
a player.
