# Body resets, revivals and temporary deaths

On every direct player-body hit in the measured exports, both life
numbers matched the number of earlier `MulticastResetForRespawn` calls
on **that body**.
To find the start of the life that took a hit, follow `life.preceding_reset`
from `damage.ndjson` to `first_row_ordinal` in `calls.ndjson`. That reset
gives the position and heading. A matching `revive_rows` entry identifies
a resurrection. A body with no previous reset has count zero.

```bash
python tools/extract_lives.py --export-dir export --out-dir lives --with-checkpoints
```

Use a new output directory outside the [export](USAGE.md#export). Omit
`--with-checkpoints` for main-only exports. The report contains eight
NDJSON files and a `receipt.json` with counts, rejection reasons,
comparison windows and hashes of the inputs, sources and outputs. A
rejected observation produces a nonzero exit. Keep all files private.

The measurements below cover 1,073 fresh exports on 29 replay builds.
Independent readers compared the original bits, declarations, counters,
events and linked records. All 196,393 game-state calls and 595,626
direct-body damage calls passed their layout checks. Keep discrepancies
in the comparisons as observations.

## Follow one body

`references.ndjson` preserves player, body and owner writes. Resolve
the earlier `SpawnedCharacter` and reciprocal `PlayerState` in physical
row order. Check each actor opening and its channel. A later reconnect
can change the body. Start a new count for the new character NetGUID.
A controlled pawn can carry a player's state without being that player's
body. The comparison excludes those pawns, projectiles and other objects.

Rows in `calls.ndjson` and `damage.ndjson` point to zero-based source
ordinals in `fields.parquet` before selection. Calls occupy contiguous
rows and have a common packet, actor, object, channel and time. The
reader validates each function and its ordered parameter declarations.
A rejected reset could address any body. Counts at or after that row
become unknown. The original windows stay in the export.

| Test on the same 595,626 hits | Agreements | Other results |
|---|---:|---|
| Both `RespawnNumber` and `VictimRespawnNumber` equal the prior reset count | 595,626 | 0 |
| Both equal the latest earlier `AresInventory.RespawnNumber` | 595,621 | Two lacked a prior write. Three followed a reset without an updated write |
| Both equal the current round number | 539,610 | 56,016 different |

Every one of the 201,754 writes in `inventory.ndjson` matched the reset
count at that row. Of 190,985 resets, 190,980 had a later inventory write
in the same millisecond. A body can still reset without such a write.
Do not use the similarly named interaction component as its inventory.

`snapshots.ndjson` checks each checkpoint using its own declarations,
actor and inventory. Use `checkpoint_index` to separate snapshots. Packet
numbers belong to their own streams. Compare strictly earlier main
observations by replay time and matching inventory identity, leaving
simultaneous changes unassigned. All 188,384 snapshot counters matched
the preceding inventory value. The prior reset count agreed in 188,382.

## Compare the character counter at a checkpoint

```bash
python tools/extract_respawn_counts.py --export-dir export --out-dir respawn-counts
```

Use this smaller report to check `NumResetsForRespawn` directly. It requires
a [checkpoint-enabled export](USAGE.md#export) and a new output directory. The character counter and the inventory counter
are two distinct properties. Each uses the declaration and actor channel of
its own checkpoint. The join key is checkpoint index, character NetGUID and
time. The character reader checks a 32-bit signed integer and, where
present, its typed projection. An omitted value stays absent.

Each line of `respawn-counts/snapshots.ndjson` gives the physical checkpoint
field ordinal, character, actor opening ordinal, value, and comparisons with
the prior main reset count and same-checkpoint inventory. Follow
`preceding_reset` to `first_row_ordinal` in `resets.ndjson`. Follow
`inventory_row_ordinal` to `physical_row_ordinal` in `inventory.ndjson`.
That file also includes the inventory writes without a character counter.
An absent peer, ambiguous or mismatched actor lifetime, reset at the same
millisecond or unreliable reset history can leave a comparison null.
`rejections.ndjson` identifies invalid evidence. Any rejection exits 1.
Disagreement between two decoded values is reported separately.

All 177,624 character writes matched the number of earlier main reset calls
on the same character. The same-snapshot inventory agreed 177,622 times.
On one 13.01 and one 13.04 replay the character counter was 12 and the
inventory was 11. The twelfth reset occurred 109,071 ms and 113,551 ms
before those snapshots, respectively. Neither body received another main
inventory counter write after that reset.

## Read a reset pose

The first argument is a nonzero even IntPacked body reference. The next
three windows each carry three little-endian doubles. Read the xyz part of
the rotation quaternion (`249`), `Translation` and `Scale3D` in that order.
All measured rotations have x and y zero and all three scale components
are one. For this pose, use twice the arcsine of z in degrees, wrapped to
[0, 360). Keep the original signed z. The
[Rust reader](RUST_API.md#additions-after-090) takes the four complete
windows and the full build name.

`movement.following` uses the first movement sample for this actor at or
after the reset in (millisecond, packet) order, up to 480 ms later.
`movement.previous` looks back at most 110 ms. Each includes the sample
ordinal, original position and yaw, angular errors and distances. There
were 20 resets without a following sample in range. The reader stops
on a selected sample with a missing, nonnumeric or nonfinite position
or yaw. It rejects Boolean values and never substitutes a later sample.

| Heading hypothesis | Within 0.01 degrees | Samples |
|---|---:|---:|
| Reconstructed yaw, following sample | 189,886 | 190,965 |
| Opposite sign, following sample | 84,322 | 190,965 |
| Half the wrapped yaw, following sample | 36,049 | 190,965 |
| Reconstructed yaw, previous sample | 2,210 | 56,299 |

Every one of the 2,789 resurrection resets agreed with the following
heading. Positions can move between the reset and the sample. The
measurement keeps horizontal and vertical errors separately.

## Identify a resurrection

`events.ndjson` carries the validated `roundStarted`, `switchTeams`,
`characterDeath` and `characterUltimateUsed` observations with original
`events.parquet` ordinals. Of the resets, 187,508 arrived within 0 to 1 ms
of the round start and 688 more arrived 75 to 221 ms after a team switch.
The other 2,789 were followed in the same millisecond by
`MulticastReceivePlayerResurrectEvent` for that body in a later packet.

For each resurrection the following observations agreed.

1. The caster and target PlayerState references resolved to current
   bodies. There were 2,177 self revivals with `Smonk` and 612 revivals of
   another player with `Thorne`. These are replay class names.
2. At least one caster ultimate marker occurred in the preceding 50 ms,
   including the call time. A control window shifted 2,000 ms later
   found none. Keep all marker ordinals when the time is repeated.
3. Both optional kill counts agreed with the count of non-self kills
   by the corresponding body from round start through the call.
   Compare omission to zero for this check only. The output preserves
   missing values. Target death rows remain available separately.
4. A later owner report in that millisecond identified the same target,
   `ResurrectorPlayerState` and explicit `RoundNumber`. Use
   `report_rows` to look up `resurrector_row_ordinal` in
   `reports.ndjson`. The report had index 1 in 2,769 cases and index 2
   in 20. The outer round index disagreed with the transmitted round
   in 18 cases. One additional report at index 1 carried a null
   resurrector. An index alone cannot establish a revival.

## Separate temporary deaths from kills

The 2,619 temporary-death calls had no `characterDeath` for the target
within 50 ms on either side. All had an ultimate marker for that body in
the same round, up to 12 seconds earlier. Moving the window 2 seconds
later still found a marker in 1,951 cases. Timing alone offers weak
evidence here. Use the participant links, the function and the
independently replicated damage response.

| Game-state function suffix | With dealer | Without dealer | Evidence in `damage.ndjson` |
|---|---:|---:|---|
| `TemporaryDeathEvent` | 12 | 23 | 12 `legacy_partial` matches |
| `TemporaryDeathEvent_Point` | 945 | 0 | 945 full matches |
| `TemporaryDeathEvent_Base` | 10 | 1,629 | 10 full matches |

A full match uses a later damage notification in the same millisecond
with the same victim and dealer bodies, both PlayerStates and the
corresponding Point or Base function. Each shared scalar must have
identical raw bits and width. Select the inner `EquippableUsed` by
declaration and checksum because a second parameter has the same name.
The damage notification can also have a trailing section of its own.

The temporary call has two leading player slots. Subtract two from
its `LifeChangeEvents` child handles before comparing each element,
member, bit width and value. All 955 arrays matched, with 2,843 section
changes. Shield and attached sections can swap order. The health
section came last. It reported 100 on 925 calls with `bRecoversInstantly`.
The other 30 had `Grenadier` targets. The alive flag remains set on
these routes. Keep the transmitted results and deltas separately,
as in [section observations](SECTION_OBSERVATIONS.md).

The earlier layout sends an eight-bit zero `DamageResponse` for the
12 calls with a dealer. Their player and item links match Point
notifications, but there is no nested damage to compare. The 1,629
modern Base calls without a dealer carry a placeholder response.
The reader retains the origin width and leaves its location unknown.

`episodes.ndjson` groups calls by target body and a single eligible
ultimate time. It keeps every contributing call and marker ordinal.
Without a unique time, keep calls separate. This produced 1,682 groups
on the measured recordings.

| Target class | Observations |
|---|---|
| `Phoenix` | 937 pairs with a dealer call followed by a call without a dealer. In 485 the two packets shared a millisecond. The other 452 were 7 to 19 ms apart. Another 665 groups contained only one call without a dealer |
| `Wraith` | 50 single calls without a dealer |
| `Grenadier` | 30 single calls with a dealer |

Counting each half of a pair as a separate incident would add 937
incidents. Counting only pairs would lose all 745 single-call groups.
These counts describe the recorded calls and possible associations.
They cannot establish the result of an unrecorded follow-up.
