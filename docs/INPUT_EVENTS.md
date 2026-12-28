# Controller captures, inventory and hold interactions

Use these reports together to distinguish an input from the state the game
subsequently replicated. For example, an equip input contains a NetGUID. A
slot press contains a slot selection. To find out which item the character
actually equipped, check `NewCurrentEquippable` too.

Start with a [CLI export](USAGE.md#export) made with `--checkpoints`. Choose four
new output directories outside the export. Only the modifiers and the optional
effect join need the checkpoint tables.

```bash
python tools/extract_input_actions.py --export-dir export --out-dir actions
python tools/extract_item_sequences.py --export-dir export --out-dir sequences
python tools/extract_slot_modifiers.py --export-dir export --out-dir modifiers
python tools/extract_hold_interactions.py --export-dir export --out-dir holds --with-effects
```

Read `receipt.json` before using each report. Physical row ordinals
count from zero in the source table before filtering. Keep the raw
windows, times and in-replay identifiers private.

The [15 capture builds](#slots-and-item-references) begin at 12.08.
`extract_item_sequences.py` requires one of these builds and the capture
declarations. On older builds, `extract_input_actions.py` skips state and
inventory tracking. A zero `counts.inventory_rows` in its receipt says
nothing about whether the replay contains inventory writes. The Rust
[input history](GAMEPLAY_API.md#controller-inputs-and-inventory) still
tracks main-stream inventory on those measured branches. Slot modifiers
and hold evidence can also exist without captures.

## Find the character

In 1,073 replays across 29 builds, 1,030 replays on 15 builds carry
`ClientReplayReceiveInputEventProcessingCapture`. Each call in those exports
has two consecutive rows, `PlayerID` then `InputEventData`. The two rows
share a controller actor, object, channel, packet, time and ClassNetCache
group. The exported handle on both rows is the function handle 0. In the
`ReplayPlayerController` parameter declaration the handles are 0 and 1,
with checksums 2396673102 and 2690731358. The function checksum is 1158893449.

`actions.ndjson` keeps the wire windows and both physical row ordinals, even
on rejection. A parameter window with non-null, non-binary `raw_bits`
stops publication. The action's `player_id` is the first parameter read
as a little-endian i32. Only `value_i64` may accompany this parameter
and it must agree with the bytes. `InputEventData` must be untyped.
Missing optional columns in legacy exports count as empty.
The four required coordinates (actor, channel, packet and time) must
be unsigned 32-bit integers. An object is optional and its nonzero GUID
must differ from the controller actor. Two missing clocks
cannot establish a call. Duplicate controller groups or handles and
non-integer declaration keys stop publication.

Look up the unique preceding `PlayerId` on a Bomb or Swiftplay
end-of-round-credits PlayerState, then the last preceding `SpawnedCharacter`
on that state. Use physical row order even within a packet. Keep cleared,
missing or ambiguous observations unresolved. A conflicting typed value
on a state or inventory write invalidates the preceding association.
All 58,595,804 measured calls
resolve this way. Equating the ID to the state actor NetGUID happens to
work on 385,401 calls and equating it to the character NetGUID on zero.

## Read the second parameter

The [Rust decoder](../crates/vrf-decode/src/input_event.rs) and
[Python decoder](../tools/input_event.py) read the entire parameter
least significant bit first. Pass the full `replay_build`, including the
`++Ares-Core+release-` prefix. A one-byte IntPacked integer gives a body
length in bits. The low four body bits are the tag. Zero pad the body to
the next byte boundary, then read one more byte. Only tag 4 admits a
nonzero final byte, and only the value 1.

| Tag | Calls | Body bits including tag | Remaining body in wire order |
|---:|---:|---:|---|
| 0 | 21,822,372 | 41 | pressed bit, four-bit code, f32 movement time in seconds |
| 1 | 18,943,664 | 15 | pressed bit, ten-bit selection word |
| 3 | 6,627,093 | 6 | jump pressed bit, zero bit |
| 4 | 10,349,209 | 12, 20 or 28 | packed item NetGUID, including null |
| 8 | 97,578 | 20 or 28 | packed non-null item NetGUID |
| 10 | 755,888 | 13 | eight-bit interaction code, pressed bit |

The older `extract_input_events.py` reports version-one statistics.
It reads a 32-bit `PlayerID` as a signed integer. A lone `value_i64`
is usable if it fits in i32. When raw bytes are present, they must be
exactly four bytes and agree with any typed integer. A value in any
other typed column makes the ID unusable. The tool counts unusable IDs.
It stops on a typed projection of `InputEventData`, a non-text field
name or group column, or an invalid call coordinate. The two parameters
must be consecutive physical rows with matching coordinates, in either
order. An unrelated row interrupts the pair even if filtering hides that
row. The group and function handle must also agree when the export has
those columns. A nonzero object GUID must differ from the actor GUID.
In that report the fifth body bit is a continuation bit for
tags 4 and 8 and part of the code for tag 10. Its 36-bit tag-0 `sequence`
is the code concatenated with the clock. In all 10,427,302 same-player
successive tag-0 pairs with a step of one, the clock bits were unchanged.
In 10,420,801 of those pairs both edges were releases.

### Timed buttons and jumps

Both decoders require tag-0 codes 0–14 and finite times. They allow
nonnegative seconds and the sentinel `-1.0`. The sample carried 113,744
copies of `-1.0` and 21,708,628 positive times. Allow clock resets. Of the positive times, 21,451,243
had a same-character `movement.parquet` sample within 30 ms of the input.
In 19,658,218 cases the clock differed from `timestamp / 128` of the
nearest sample by less than 100 ms. Moving the query forward by two seconds
gave 20,848,822 nearby samples, none with a clock match even at 100 ms.

`button_hint` describes associations. A held fire input can produce many
rounds and an input can be ignored. The table counts presses with at least
one observation within 50 ms on the same character. The last column applies
the same window two seconds later. Item observations use the preceding
`Owner` of the item. Reload and firing states use the path of the reference
in `EquippableStateMachineComponent.CurrentState`.

| Code | Hint | Presses | Observation | Nearby | Shifted |
|---:|---|---:|---|---:|---:|
| 0 | primary | 2,440,127 | magazine ammo decrease | 1,242,634 | 108,677 |
| 0 | primary | 2,440,127 | `FiringState` | 714,360 | 34,899 |
| 1 | secondary | 1,047,049 | `TargetZoomLevel` write | 302,321 | 14,674 |
| 2 | reload | 227,577 | `ReloadState` | 143,439 | 784 |
| 6 | drop | 52,476 | an item loses this owner | 47,694 | 1,045 |
| 14 | crouch | 1,531,138 | `bCrouchHeld` write | 1,489,660 | 132,023 |

Of the nearby crouch writes, 1,487,706 nearest ones held true. Codes 4,
5 and 7 through 13 appear only as releases.

Code 3 has 11,243 presses in 354 recordings. Take the character's last
`NewCurrentEquippable` from a strictly earlier tick. On that item 974
presses have a `ZoomStateLevel2` write within 50 ms, 788 on `BoltSniper_C`
and 186 on `Gun_Deadeye_X_Giantslayer_Prototype_FireRatePrototype_C`.
Including `BufferedZoomLevel2` raises this to 1,158 distinct presses
versus 35 two seconds later. However, the preceding item was melee in
4,070 cases. On 7,304 presses the same player's next input is an
immediate release of code 3 on the same tick. Of these, 4,159 have a
nearby equipment write. The observations do not establish a single
action or physical key for code 3.

For tag 3, use an independent upward transition in the movement stream.
For successive same-character samples less than 25 ms apart, require
`abs(previous.vel_z) < 10` and `vel_z > 250`. Among 1,653,845 transitions
in exports with jump presses, 1,643,127 had a press within 20 ms, compared
with 40,451 after shifting the query two seconds. There were 3,215,052
presses, so counting them would substantially overcount those transitions.

### Slots and item references

The low four bits of the tag-1 selection word give a slot between 0 and
15. The unused middle bits are zero. In 2,306 captures the high bits
also select a nonzero `MultiContents` index. Exact length alone cannot
distinguish the two layouts. The same word 269 selects slot 13 index 2
on 13.05 and slot 13 index 1 on 13.11.

| Builds with input captures | Measured selection words |
|---|---|
| 12.08, 12.09, 13.01, 13.02, 13.04, 13.05, 13.06 | `slot + 128 * index`. Nonzero indices 1 and 2 for slot 12, 1 through 3 for slot 13 |
| 13.10, 13.11 | `slot + 256 * index`. Nonzero indices 1 and 2 for slots 13 and 14 |
| 12.10, 12.11, 13.00, 13.08, 13.09, china-13.11 | Only a zero index was observed |

To check this, take the next capture by the same player after a press,
requiring the same replay time and a non-null tag-4 item. Resolve the
preceding `AresInventory.ItemSlots` write at handle `slot + 2`, then the
indexed item on that slot object. Of 1,069 such pairs with a nonzero
index, all picked the same item. Applying the earlier layout throughout
would pick the wrong index on all 76 later pairs. The reference match tests
the interpretation independently of which bit widths consume the window.

For any slot, `slot_observation` gives the previous binding and item write
ordinals when available. A clear differs from a missing write and a known
list can be shorter than the requested index. A malformed replacement
invalidates the old observation. `MultiContents` can append or replace only
a prefix. The measured main-stream sparse changes comprise 725 appends,
seven replacements of item zero and three replacements of items zero and
one. Unwritten items retain their own source ordinals.

Tags 4 and 8 use a minimal IntPacked reference at body offset 4.
The one-byte form is a tag-4 null. Nonzero references must be even
and occupy two or three bytes. The readers reject tag 8 on 12.10,
12.11 and 13.00.
All 6,290,852 nonzero references resolved to an actor class. Of the
6,193,274 nonzero tag-4 calls, 5,237,678 matched the nearest same-character
`NewCurrentEquippable` within 50 ms by **item**, and 4,523,349 matched at
the exact time. The separate trailer byte was 1 on 3,997,995 null and
452,667 non-null calls. [Item sequences](#item-sequences) compare the
trailer with the next input and independently observed inventory writes.

For tag 8 the nearest loss of ownership within 50 ms was for the same
item on 97,572 of 97,578 calls. Looking for any loss of ownership at the
shifted time gave 1,690 hits. There were 48,789 adjacent same-player
pairs of tag-8 calls identical in time and item. Keep both.

### Item sequences

Use `extract_item_sequences.py` on one of the 15 builds with controller
captures. Read `runs.ndjson` alongside `actions.ndjson` from the **same
export**. The physical row ordinals change when an exporter adds more
expanded array members. No checkpoint data or external match log is
needed. A malformed capture, an unresolved body or a bad inventory or
event witness aborts this comparison. The original windows remain in
the export and the action report.

Read **all six tags** in physical order, separately for each mapped
character NetGUID. A run begins at a tag-4 call with trailer byte 1.
Continue while the next input for that body has the same tag, trailer
and item reference, including zero. Interleaved inputs for other bodies
do not break the run. An intervening jump, for example, does. There is no
timeout. Emit each run at the next different input for that body and
flush unfinished runs at the end in first-ordinal order.

* `data_row_ordinals` locates every repeated `InputEventData` window.
  The preceding field is its `PlayerID`. The common body is in
  `raw_bits_hex` and `bit_count`. The first and last calls retain
  their times and packets.
* `following` is the next input on that body. Its `gap_ms` starts at the
  last call of the run. A missing next input gives JSON null. The
  receipt calls a non-null tag-4 reference with trailer byte 0 `item0`.
* `prior` and `next` bracket the **first** call by strict physical row
  order on the character's `AresInventory.NewCurrentEquippable`.
  `next_after_last` starts at the last call. `following` has its own
  brackets even on a non-item input. Every bracket must agree with
  packet and time order. Each witness includes the write ordinal and
  original bits.
  A missing write differs from a write of zero. The inventory route uses
  checksum 3387035138 at handle 21, shifting to 22 on the four measured
  13.09 and later builds. Verify the actor's open channel and the
  `InventoryComponent` outer. Of 5,550,325 writes, 208,461 were null.
* `round_event_ordinal` and `death_event_ordinal` use the latest round
  start and same-body victim event within 500 ms ending at the first
  call, ties included. Event ordinals refer to `events.parquet`.
  The receipt also runs these tests on **each** tag-4 call. Shifted
  controls move the entire window two seconds later.

The first comparison holds the deadline fixed at the call time. On
3,056,118 trailer-one calls the next input for that body had the same
millisecond. It always arrived in a different packet. It either repeated
the reference with trailer 1 (3,012,312) or carried a nonzero reference
with trailer 0 (43,806). Of 2,687,363 such pairs starting with trailer
0, 2,686,090 continued with a different tag. Equal timestamps alone
therefore do not explain this pattern.

| Reference | Trailer | Calls | Equal to prior write | Equal to next write within 100 ms | Round start within prior 500 ms | Death within prior 500 ms |
|---|---:|---:|---:|---:|---:|---:|
| Null | 0 | 157,940 | 157,909 | 25 | 0 | 126,796 |
| Null | 1 | 3,997,995 | 20,264 | 163 | 3,748,969 | 20,817 |
| Item | 0 | 5,740,607 | 1,435,563 | 4,196,409 | 200,419 | 19,537 |
| Item | 1 | 452,667 | 223 | 365,215 | 15,539 | 1,252 |

The shifted round window matched 1,005 null calls with trailer 1. The
shifted death window matched zero null calls with trailer 0. Treating
every null as a clear would conflate these two populations.

The second comparison counts runs. There were 211,231 null runs
and 355,364 non-null runs. The longest null run contained 1,361 calls.
Of the 566,595 runs, 23 had no following input and 2,167 ended with a
different kind of input. The remaining 564,405 ended with `item0`.
For each of those, ask whether the latest inventory write already has
the **following** reference, first at the start of the run and then at
the following input.

| Initial reference and following item | Runs | Match at start | Match at following input | Matching latest write between the two inputs |
|---|---:|---:|---:|---:|
| Null then item | 211,076 | 191,797 | 191,980 | 183 |
| Same non-null item | 330,090 | 14 | 324,255 | 324,247 |
| Different non-null item | 23,239 | 20,207 | 22,703 | 2,496 |

For 324,124 of the 353,329 non-null runs followed by `item0`, the gap
was 7 or 8 ms. A repeated reference and a return to the earlier item
leave different inventory evidence. These comparisons do not identify
the trailer's engine name or establish which input caused a change.
Keep every original call for timing and input counts.

### Contiguous release batches

Treating every release as a deliberate player action can make the
analysis misleading. `release_batches.ndjson` groups two measured run
shapes. Every call remains in `actions.ndjson`. Join on
`release_batch_index` or slice from `first_action_index` for `action_count`
records. A missing batch index leaves the individual edge unclassified.

A run requires consecutive parameter pairs, packet IDs advancing by one,
a single player, controller, channel and replay timestamp, and bit-identical
tag-0 clocks. It starts with increasing timed releases containing the nine
release-only codes listed above. Next come increasing slot releases with
item index zero. The two observed suffixes differ.

- Compact runs end at slot 13 (14 from 13.09 onward) and may include an
  interaction clear. They can omit slots. No compact form was seen in
  12.10 or 13.00.
- Extended runs include slots 6, 11, 12 and 15. From 13.09 onward the
  wire then sends an extra slot zero, marked `trailing_slot_zero`. Keep
  that literal zero. There is no measured slot 16 input. A jump release
  can follow, then a required interaction clear.

Across the 29 builds, the reader found 556,157 compact and 197,110
extended batches. Together they account for 20,760,537 input calls.
An independent check started at each of the 753,674 code-4 releases
and walked both ways, looking for the same sequences in the raw bits.
It recovered the same 753,267 ranges. The remaining 407 anchors lacked
a complete range. Of the accepted batches, 16,635 had a trailing slot
zero, 193,320 included a jump release and 243,692 included a clear.

### Interaction codes

Tag 10 carried codes 1 and 254 on both edges and 255 only on release.
A code-255 release can end a release batch. For the other two, compare
`InteractableUserComponent.CurrentUsingComponent` on the mapped character.
These are same-character observations within 50 ms, with the same
two-second shift as above.

| Code | Edge | Calls | Component write | Nearby | Shifted |
|---:|---|---:|---|---:|---:|
| 1 | press | 51,385 | non-null | 22,174 | 893 |
| 1 | release | 52,303 | clear | 9,215 | 796 |
| 254 | press | 188,912 | non-null | 14,701 | 703 |
| 254 | release | 185,974 | clear | 4,682 | 641 |
| 255 | release | 277,314 | clear | 86 | 1 |

No specific key binding follows from these observations. For example,
the same interaction code may be near a plant attempt or a different use.
Use the target component to distinguish them.

## Slot modifiers across three layouts

`modifiers.ndjson` covers 69,737 main and 188,386 checkpoint
`AresInventory.SlotModifiers` windows. The checksum 94312920 survives
both changes below. The checkpoints use their own declarations, binding
rows and `checkpoint_index`. An index is zero-based. Handles in the table
are the exported handles after removing the wire bias.

| Builds | Parent | Two array elements | Main | Checkpoint |
|---|---:|---|---:|---:|
| 11.06 through 12.03 | 25 | handle 26, packed component reference | 2,425 | 5,973 |
| 12.04 through 13.08 | 25 | handles 26 and 27, byte pairs (14, 0) and (15, 1) | 62,427 | 169,231 |
| 13.09 through 13.11 including china-13.11 | 26 | handles 27 and 28, byte pairs (15, 0) and (16, 1) | 4,885 | 13,182 |

The first form points to two distinct `SlotModifierComponent` objects.
Their `Inventory` fields independently point back to the parent inventory
on all 16,796 objects. The first element reports `TargetSlot` 14 and
omits `AddedCompatibility`. Leave that compatibility null. The second
reports 15 and 1. The inline forms declare `TargetSlot` checksum 117149320
and `AddedCompatibility` checksum 615017706. Each value occupies eight bits.
These are measured pairs, with no assumption about an underlying enum
name or a default for the omitted legacy value.

All 516,246 target indices and all 507,848 explicit compatibility indices
resolve through `ItemSlots` on the same inventory, character, packet and
snapshot. This also confirms that the later target 16 is a real inventory
slot. It does not supply any missing bits in a controller capture.

## Reconstruct a hold

`users.ndjson` records contiguous updates on each character's
`InteractableUser` component. A start points to a non-null `Usable` on
another actor and sets `Character` to the user actor. `holds.ndjson`
links those starts to clears and records the target actor, the NetGUID
paths or actor class where available, and the original field coordinates.
Check the following evidence separately.

1. The target's `UsableComponent.AuthUsingCharacters` array must point
   back to the user component at the original start. Its nonempty parent
   is read independently of the emitted `User` child and compared bit
   for bit. A reference to the pawn instead of the component fails.
2. A clear advances `ChangeId` by one, clears both references, resets
   `RespawnNumber` and `CurrentUsingStartTime` to -1 and sends the negative
   maximum finite f32 in `NetTimestamp`. The clear carries `UseFinishType`
   1 or 2. A sparse two-clock rewrite advances `ChangeId` by two. It ends
   a segment as `clock_replaced` and starts another with the original target.
   It supplies no finish code. Gaps, interruptions and an open end are
   kept distinct.
3. At the start, compare `ReplayLastTransformUpdateTimeStamp` on the
   character to `CurrentUsingStartTime`. Their difference can be a head
   start, notably 3.5 seconds in a resumed defuse. Positive
   `HighestProgress` samples on the confirmed target track this offset
   plus elapsed seconds. A value above one is valid. A zero reset on the
   clear tick is kept out of the peak and error calculation.
4. `start_inputs` and `end_inputs` retain same-character tag-10 captures
   at the boundary times. With `--with-effects`, the nested effects report
   supplies four kinds of effect history on that character starting at
   the same time. The signed
   `delete_minus_end_ms` can be negative. A missing deletion or end
   leaves the difference null.
5. For a closed hold with a continuous, unique character mapping,
   `ultimate_points` gives earlier and same-time PlayerState writes for
   `NumUltimatePoints` and `TotalAcquiredUltimatePoints`. A difference
   requires one end-time write and a valid earlier value. Other game
   events can alter points at the same time. Do not assign credit from
   this difference alone.

### Evidence for interpreting a hold

The corpus contained 45,651 starts and 164 clock replacements. Of the
resulting 45,815 segments, 45,569 closed, 164 ended on a replacement,
72 stayed open at the end and 10 were interrupted. For 45,813 segments,
the target confirmed the original user component. Replacing that reference
with the user's character gave zero matches. Moving the lookup two seconds
later gave 102. The two unconfirmed starts were on ultimate point orbs.

An independent read of the user writes and FastArray changes found
one matching history for each of 45,692 segments. All 123 unmatched
segments were on `GameObject_Pine_4_UsableTeleport_C`. The table drops
the `Default__` prefix from definition names.

| Definition | Observed targets | Starts | Deleted on the end tick |
|---|---|---:|---:|
| `BombInteractionBuff_C` | Plant site | 17,628 | 17,556 |
| `Buff_InteractionFreeze_C` | 17,111 point orbs, 8,806 timed bombs and 871 Aggrobot reclaims | 26,788 | 26,557 |
| `Buff_RemoveObject_C` | 688 tracking darts, 500 Cable nets and 27 `NetTossRemovableDebuff_C` | 1,215 | 1,214 |
| `Buff_Grenadier_AllyRechargingUsable_C` | 57 Grenadier recharge game objects and 4 recharge items | 61 | 60 |

Using the target actor in place of the user gave zero matches across
all four definitions. Moving the lookup two seconds later gave 77
freeze and 31 plant matches, zero for removal or recharge. Deletion
preceded the end in 223 cases. Another 82 lacked a comparable pair
of times. The report keeps both observations.

The clock offset matters for defuses. In 2,087 segments on `TimedBomb_C`,
the character clock was about 3.5 seconds ahead of the supplied start.
Across all targets, 14,107,586 positive progress observations fell within
10 ms of elapsed seconds plus the measured offset. Ignoring the offset
matched 13,631,925. Adding two seconds matched none. In the complete
progress stream, 9,725,028 of 14,164,764 samples were above one.

For finishes, compare the clear tick with the bomb event RPCs. Plant and
defuse completion RPCs name a character. Cancel and stop commands are
compared by tick alone.

| Target and `UseFinishType` | Clears | Evidence on the same tick |
|---|---:|---|
| Plant site, 1 | 12,146 | All named the same planter in `BombPlantedRPC` |
| Plant site, 2 | 5,364 | All had `BombPlantCancelRPC` |
| `TimedBomb_C`, 1 | 3,492 | 3,490 named the same defuser in `BombDefusedRPC`. All had `BombDefuseStopRPC` |
| `TimedBomb_C`, 2 | 5,190 | 5,100 had `BombDefuseStopRPC`. None had a matching defuse completion |

In particular, a defuse stop can accompany a successful defuse. Use the
separate completion RPC when counting successful defuses. Leave other
uses of these byte values scoped to their own targets.
