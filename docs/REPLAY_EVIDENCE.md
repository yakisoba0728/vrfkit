# Comparing replay observations

Start with a question about one observation. Did a shot pass through the
reported impact? Was a charge spent near a cast? Do two reports describe
the same hit? Each comparison below uses evidence from a second stream
and keeps the cases where the streams disagree.

The counts cover **1,073 replays on 29 builds** from 11.06 through 13.11,
including china-13.11. A particular route can be absent in a build.
See [input captures](INPUT_EVENTS.md), [replicated effects](GAS_AND_PATCHVOLUME_INVESTIGATION.md)
and the [inventory of preserved windows](RECOVERED_RPCS.md) for the bit
layouts and route-specific coverage.

## Work from one export

Use a [source build](ADOPTION.md) of `main` and run from the repository root.

```bash
./target/release/vrfkit export match.vrf --out match-export --checkpoints
python tools/check_preserved_windows.py --export-dir match-export
python tools/extract_firing.py --export-dir match-export --out-dir firing
python tools/extract_combat.py --export-dir match-export --out-dir combat
python tools/extract_lives.py --export-dir match-export --out-dir lives --with-checkpoints
```

Use new directories. Keep all output private. The [command guide](USAGE.md#following-state-changes)
lists additional readers and files. Check `receipt.json` for the build,
input and output hashes, counts and rejections. Ordinals start at zero in
the complete source table. They can change when re-exporting with another
revision, for example when a parent array gains a child row.

In `firing/points.ndjson` choose a `damage_row_ordinal`. Look for the same
`first_row_ordinal` in `combat/damage.ndjson` and follow the candidate
`shot_row_ordinal` to `firing/shots.ndjson`. Inspect the projectile index,
equipment and nearby movement. A body hit also has a [life comparison](LIVES.md).
Use a body's preceding reset history even if another body for the same
player was active later. Treat a checkpoint as a separate observation.
Never count its contents as extra live actions.

## Check the shot against the impact

The firing reader found 3,124,592 firing plays with 3,499,979 projectile
vectors. Every play agreed with the preceding held item, its owner and the
character's player state. Only 1,175,632 plays had a same-tick press of a
primary or secondary button. Some builds lack the input stream entirely.

1. Match time in milliseconds, instigator pawn, weapon and damager player
   state. This gives at least one candidate for 626,438 of 656,250 point
   damage calls.
2. Round the firing origin to hundredths of a centimetre and each direction
   component to multiples of `1/32767`. Compare with the independently
   transmitted damage origin and direction. Exactly one vector matched for
   626,079 calls. None had multiple matches.
3. For each axis require `abs(origin + t * direction - impact) <= 0.5`
   with the **same** nonnegative `t` for all three axes. Use the original
   double-precision ray and the whole-centimetre impact cell. All 626,079
   matches passed. See [the interval calculation](../tools/firing_geometry.py)
   for the separate test using only the rounded damage fields.

The same source two seconds later supplied candidates for 1,119 calls.
Other shooters on the original tick supplied candidates for 25,431.
Neither control produced a direct match. The linked calls touched 617,984
projectiles, including 7,907 with multiple damage observations. The data
does not establish a cause for every repeated hit.

All 3,103,536 available preceding movement samples placed the origin within
10 cm horizontally and 35 to 90 cm above the sampled position. Only 153,711
of 3,101,325 shifted samples did. The next same-tick magazine write confirmed
3,090,650 of 3,090,659 explicit ammunition counts. A further 33,933 plays
omitted the count and were followed by zero. Preserve the omission.

## Compare damage, reports and scores

The combat reader found 997,721 damage calls, including 341,471 base damage
calls. On all 995,349 calls with a life array,
`abs(DamageTaken + sum(DeltaLife)) <= 1e-5`. The other 2,372 calls had no
such array. Keep missing sections separate when comparing [section life](SECTION_OBSERVATIONS.md).

* Among 595,626 player-body hits, all 147,945 fatal calls had a
  `characterDeath` event for that victim from 0 to 50 ms earlier. A
  `KillData` witness was available for 146,843. Both comparisons gave
  zero matches two seconds later. Victim agreement alone cannot identify
  who received credit.
* The 42,888 assist arrays held 47,312 entries. A same-tick interaction
  corroborated 47,275, with zero in the shifted control.
* `comparisons.ndjson` groups by time and player pair and also by damage
  type and region. Among 1,140,762 groups, 1,137,429 had reports on both
  sides and 1,137,109 agreed on hit, damage and kill increments. A hit
  can enter both levels of grouping.
* Counting every observed mark reproduced 329,321 scoreboard writes.
  [Excluding self kills, self-attributed spike explosion deaths and
  uncorroborated assists](../tools/combat_scores.py) reproduced 340,901.
  The file has 341,299 rows including 175 groups of marks beyond the
  last counter. Keep the original totals on disagreement.

## Test a cast against a resource change

`extract_ability_outcomes.py` read 984,062 updates, reconstructed 1,834,612
array frames and followed 394,263 casts. A cast may first appear with an
initial location and receive a different target later. In the Wraith and
Mage smoke observations, all 16,522 releases had a spend, a cast and a
launch. A zone was observed for 16,489. The first matching cast location
was available for 16,371 and never on the release tick.

`extract_ability_resources.py` follows owner and inventory before comparing
a decrease in `AuthResourceAmount`. Of 426,480 decreases, 422,918 had a
body, player state, round and slot. Keep all candidate cast indices sharing
those four keys. The table counts decreases with at least one candidate
under each time comparison. The rows overlap.

| Comparison with the decrease | Original time | Two seconds later |
|---|---:|---:|
| First cast observation at the same millisecond | 216,151 | 18 |
| Cast time projected from the reported phase, within 32 ms | 328,162 | 305 |
| Cast time projected from buy end, within 32 ms | 292,491 | 273 |

These counts include the declared Nox wall charge component. On older
exports its bare `EquipmentChargeComp` instance has no declaration. Keep
the words anonymous there. The remapped component carried 3,952 main and
2,632 saved words on 11 builds. Only 13.01 and 13.05 showed handle 6.

Of 107,042 cooldown starts, 53,276 had a single increase of one on the item
at the next start rewrite or inactive flag, against 11 two seconds later.
A timer can stay open. Among 1,647,854 resource snapshot rows, 1,583,223
matched strictly earlier main state and 1,647,850 matched through the same
time. Four limit fields at round boundaries already matched the following
paired write while the saved amounts still agreed with earlier state.
[Both comparisons](../tools/resource_boundaries.py) remain in the report.

## Reconcile heals and armor

Of 2,206,304 heal calls, 2,194,936 had the required origin, sender,
controller, recipient, round and inventory evidence. Group by source body,
source player state, round, slot and target player state. Starting from the
previous counter, add preceding calls in order, rounding each sum to
binary32. Require exactly one prefix ending at the transmitted total.
[The prefix reader](../tools/ability_totals.py) stops matching that history
after an unresolved update. This tied 2,187,657 calls to 176,910 of 180,183
`HealingDone` target observations. A match establishes arithmetic agreement.
The call itself carries no proven cast index.

In `extract_armor.py` inspect `pool_steps.ndjson`. A pool decrease agreed
with the intervening section increases within `1e-5` on 789,868 steps
and disagreed on 17. Another 18,421 steps were initial, 3,356 had no
pool write and four lacked a prior value. Keep these cases separate from
effective health calculations.

## Follow a reusable ID

`extract_aim_targets.py` read 147,755 registrations, including 134,599
point attachments. The expanded attachment child, when present, must
repeat the original array member exactly. All 188,386 checkpoint records
agreed with the main actor, component, attachment, target ID and lifetime.

The ID is a byte from 0 through 254. Compare two ways to predict it.

* `allocations.ndjson` orders registrations by open time and actor NetGUID.
  Starting after the previous transmitted ID, skip any value whose prior
  actor has no strictly earlier close packet. This predicted 147,720
  registrations. Without skips it predicted 147,655. Arrival order modulo
  256 predicted 145,488. All 1,782 observed reuses followed a close.
* `ticks.ndjson` groups by open millisecond. Predict all available IDs
  before examining this group's transmitted values. Only closes before
  the first packet of the group can free a value. Compare the two lists
  with multiplicity, ignoring order. If a group matches, advance from
  the end of the predicted list. A singleton always supplies an observed
  starting point for the next group. After an unmatched multi-actor group,
  leave predictions null until another singleton.

The second comparison matched **128,473 of 128,474 groups**, covering
147,754 registrations. Omitting the occupancy check matched 128,416
groups. All 10,658 multi-actor groups matched, including 14 with a
different ordering. These permutations account for 28 misses in actor
order and six more at the next registration. They cannot establish which
actor was first within the millisecond. Use the transmitted assignment
for each actor.

The remaining group was a single new character body on 13.11. The same
player state had an earlier body that had closed. The observed byte was
one above the prediction. There was no registration for the missing ID.
The report retains both values and creates no extra actor.

The same caution applies to effect handles. `extract_effect_states.py`
observed 32,096,588 commands including 6,151,214 repeated stops. In
`extract_force_modules.py`, 2,163,199 of 2,835,761 removals had no preceding
application to remove. Preserve the operation and any observed lifetime
separately. See [levitation](LEVITATION.md), [blinds](BLINDS.md) and
[cellular patches](CELLULAR_PATCHES.md) for examples with independent
movement and target evidence.
