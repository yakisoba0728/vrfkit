# Movement inputs from the replay

The ordinary `movement.parquet` has position, view angles and velocity.
It omits three input words and several flags carried on the same move.
Use [the Rust reader](MOVEMENT_PROVENANCE.md#optional-move-fields) to
retain those fields without changing the export schema. The moving actor
can be a character, a summoned pawn or a separate targeting form. It has a
different identity from the controller that sends the RPC.

## Check the wire samples

Build a local reader with the same parser as the export. Set `--reader`
to the executable you just built. This path selects a program to **run**.
Keep derived records private along with the source replay.

```bash
cargo +1.86.0 build --locked --release -p vrfkit --no-default-features --example movement_wire
python tools/extract_movement_inputs.py --reader target/release/examples/movement_wire \
  --replay match.vrf --export-dir export --out-dir movement-inputs
```

Use a new output directory outside the corresponding [CLI export](USAGE.md).
Checkpoint tables are optional and are never joined to these main rows.

| File | What to look up |
|---|---|
| `movement_inputs.parquet` | One companion row for every physical row of `movement.parquet`. Join by zero-based `movement_row_ordinal`. |
| `writes.ndjson` | Each `bCrouchHeld` or `ReplicatedMovementMode` write and the two neighboring samples on the same actor's track. |
| `cues.ndjson` | Selected one-shot and continuous effects, including slides. `alignment` shows the movement sample or why the match is unavailable. |
| `markers.ndjson` | Every set variant-1 flag with positions, velocities and any corresponding cue field ordinals. |
| `receipt.json` | Counts, comparison outcomes and hashes for inputs, outputs and tools. |

Read the exit status too. A changed export or incompatible reader prevents
publication. A rejected sample keeps its wire columns, with derived values
null. A rejected field or call keeps its windows and physical ordinals.
These rejections, lost blocks and movement decode errors give a nonzero
exit. Missing corroboration on an otherwise valid observation is recorded
separately.

Rebuild the `movement_wire` example and regenerate the export together.
Version 2 of the private pipe also compares skipped movement properties,
their payload bits and the separate one-bit fast-forward flag count.
`extract_movement_inputs.py` returns 1 for skipped properties, even
when their payload is empty. Check `movement_skipped_properties` as
well as `movement_skipped_property_bits` in `receipt.json`. The reader
counts the known fast-forward flag separately.

The example streams main samples over a private binary pipe. Each record
carries the 14 ordinary movement fields, the additional values and the
[transport and update coordinates](MOVEMENT_PROVENANCE.md). The reader
preserves an absent object reference, absent optional byte and absent
variant flag separately from zero or false. The Python consumer checks
the build, physical row count, all 14 columns in order (including binary32
bits for signed zero), lost block count and movement sink counters. Missing,
surplus, reordered or changed ordinary samples fail the comparison. Rows
with identical ordinary columns remain distinguishable by position in the
stream. Do not associate a separate replay by clock or row count alone.

`tools/movement_wire.py` exposes `read(replay, reader, export, manifest,
visit)`. The callback gets a starting zero-based row ordinal and up to
65,536 rows at a time. Keep any files provisional until the call returns.
A successful return includes the count and hashes of the replay and
reader, checked before and after the read. The pipe is internal to these
tools. Save the original replay to preserve complete component and RPC
payloads, including bit windows that have no decoded sample.

The `status` column records the first failed check, in order. An
unresolved character gives `movement_actor`. An unsupported move type,
state, control mask or mode gives `movement_header`. A triple outside
the direction rule gives `movement_direction`. An accepted row has
`decoded`. Even on a decoded row, crouch, reduced speed and posture
require a primary body.

An independent bit reader and the optional replay reader agreed on all
31,246,238 main samples in a one-replay-per-build pilot over 29 builds.
This included 92,279 samples whose source packet and completion packet
differed. Each sample also matched the ordinary columns and separately
captured extra words. No checkpoint samples appeared in this pilot.

## Read a sample

The RPC's controller is `BaseJanusController_C` through 12.06 and
`BaseReplayController_C` from 12.07. Its ClassNetCache slot is 2 on
11.06 through 11.10 and 3 thereafter. The receiver verifies the function,
the three declared parameters and the optional fast-forward parameter.
The controller must cover both the initial and completion packets on
that channel. A change of channel after dormancy can invalidate a split
update even when its last packet matches. Look up `character_net_guid`
separately. `character_body` matches
the primary `/Game/Characters/X/X_PC.X_PC_C` class shape. It makes no
player-identity claim. For example, Smonk's post-death form has its own
track. Use the [separate ownership evidence](INPUT_EVENTS.md) for identity.

### Direction

Take the three little-endian words in stream order from `rotation_input`.
Subtract 32768 from each unsigned word. The centered triple `(0,0,0)`
means neutral input. A nonzero triple is consistent with a quantized
world-space direction. Divide each component by 32767 to obtain
`input_x`, `input_y` and `input_z`. Preserve the transmitted components
even if their length differs slightly from one.

For centered integers `n` in the symmetric range -32767 through 32767,
test whether the component rounding intervals intersect the sphere of
radius 32767. The exact integer test is

```text
sum(max(2*abs(n) - 1, 0)^2) <= (2*32767)^2 <= sum((2*abs(n) + 1)^2)
```

In an expanded pilot of 33 replays on 29 builds, 14,831,016 triples were
neutral. The other 23,201,297 passed this test. A radial tolerance of
half a unit would discard 1,280,488 of them. There were 59,151 nonzero Z
inputs, including 840 on primary bodies. Interpreting the third word as
padding or applying signed 16-bit division by 65536 loses this structure.

For consecutive primary body ticks in mode 1 with planar input and a
transition from zero to positive horizontal speed, the input had a
positive dot product with the new velocity in 91,266 of 92,644 cases.
The perpendicular speed was below 0.08 cm/s on 82,014 forward starts and
101 reverse starts. Holding yaw fixed across two such ground ticks
(without requiring a speed change), 9,499,471 of 9,942,694 input angles
fell within 0.005 degrees of a multiple of 45 degrees relative to yaw.
Across all 20,077,093 pairs with planar input, current yaw aligned
10,338,823 times and previous yaw 13,422,050 times. Do not turn every
sample into a keyboard key or substitute velocity for input.

### Mode, posture and speed

The companion retains `rotation_yaw_multiplier` and `unused_byte` under
their historical names. It gives the latter as `movement_mode` and
labels two bits of the former on primary bodies. `movement_state` was
zero in the pilot. `flag48` remains uninterpreted.

| Field | Independent observation in the 33-replay pilot |
|---|---|
| `crouch_held` (mask 2) | Of 30,878 separate `bCrouchHeld` writes, 30,771 had consecutive movement ticks strictly bracketing the packet within 25 ms. In 30,638 the bit changed to the written value. 133 disagreed. |
| `movement_mode` | Of 36,844 `ReplicatedMovementMode` writes, 32,881 were already set on both neighboring ticks, 1,900 matched a transition, 134 disagreed and 1,929 lacked a tight bracket. Reads of the replicated field alone often lag the movement change. |
| `posture_fraction` | 1,920,449 optional bytes, divided by 255 when present on a primary body. Omission stays null. Crouching, release and sliding can all transmit intermediate values. |

Each comparison checks the actor's opening, channel and exact field
declaration. The crouch handle changes from 51 in 11.x to 53 in
12.00 through 12.03, then to 58. The checker rejects a crouch write
on 12.11, where no declaration was observed. The mode handle changes from 27 to 30 at 12.04. Rows without a usable neighbor,
same-packet observations, clock gaps and invalid samples remain distinct.

On primary bodies, mode 1 had zero vertical velocity on all 32,027,622
samples. In mode 3 the vertical velocity was nonzero on 3,128,442 of
3,137,591 samples. In 2,980,084 of 3,099,056 consecutive mode-3 pairs
the velocity change rounded to -15.7 or -15.8 cm/s. All 38,310 returns
from 3 to 1 had zero vertical velocity. These observations support
ground and airborne readings. Modes 0 and 5 also occur across actor types.
The report leaves the numeric codes intact.

Two checks on the original 29-replay pilot help interpret the remaining
bytes. Both use ordered, consecutive ticks on one primary body.

* **Posture.** From an omitted baseline, the common full progression is
  `round(255 * i / 35.2)` for steps 1 through 35, then 255 on step 36.
  A release traverses the complementary values. With mode 1 and unchanged
  X and Y throughout, 929 of 932 complete rising sequences lowered the
  position by 20 cm within 0.03 cm. None matched 19 cm. Only 50 of 436
  corresponding releases raised the position by exactly 20 cm within
  that tolerance. Avoid using Z displacement as the posture decoder.
* **Reduced speed.** For `reduced_speed_flag` (mask 16), compare horizontal
  speed on ticks -6 through -1 with ticks 30 through 35 around the rising
  edge. Require mode 1, nonzero input, no crouch bit, no posture byte or
  set variant-1 flag, and one change of this bit at tick 0. Require both
  six-tick means above 50 cm/s and each range at most 0.16 cm/s. The
  second mean was 60% of the first within 0.15 cm/s on 1,346 of 1,418
  comparisons, including 540 to 324 and 675 to 405 cm/s. Taking both edge
  directions, moving the window 128 rows along the actor's track and
  requiring the bit to stay set
  throughout yielded zero such matches in 4,019 stable windows. The
  corresponding falling-edge test had only 24 stable pairs, one matching
  the reverse ratio. The flag alone cannot predict speed.

### Slides and position changes

`cues.ndjson` selects 13 exact effect assets by their class and package.
It verifies the call on `EffectManagerComponent`, the manager's outer
actor, the ordered parameter declarations and the positive binary32
`StartMovementTime`. Convert the latter to a tick by multiplying by 128.
Look for a unique sample on that same actor with the indicated tick offset
and a replay time within 100 ms of `cue time_ms + offset * 1000 / 128`.
Multiple or missing samples stay unresolved. A repeated tick in a later
round is a different observation. See [the cue rules](../tools/movement_cue_routes.py) for
the full paths and measured builds.

| Cue (short description) | Movement tick minus effect tick |
|---|---:|
| Sprinter crouch slide | 0 |
| Wraith short teleport arrival or global teleport movement lock | 0 |
| Deadeye teleport arrival, Phoenix self-resurrection, Pine teleport arrival delay | 0 |
| Sequoia and opponent post-teleport animations | 0 |
| Environment character or projectile teleporter | +1 |
| Sequoia return from arena | +64 |
| Stealth teleport cast | +65 |
| Terra rewind unequip delay | -1 |

In the expanded pilot all 178 slide calls had a unique matching sample
7 to 16 ms later with an initial 20-unit increase in the optional byte.
For `posture_step` only, a missing previous byte gives the baseline zero.
Both transmitted values remain visible. In 164 cases the previous byte
was absent and the sequence was `20 40 60 80 100 120 139 159 179 199 219
239 255`. The other 14 started partway through a posture change. Requiring
the complete sequence would miss those calls. A single 20-unit step
cannot locate the onset either. The next tick also advanced by 20 in
175 cases.

Of the 314 other cues, 313 matched a set `variant1_flag`. Moving each
query one tick earlier or later gave zero flag matches in either direction.
One Stealth cast had no flag on the predicted tick. Conversely 11 of the
324 flagged moves had no selected cue. Inspect `cue_field_ordinals` on
each marker and keep the original sample even when no cue matches.

**Distance alone gives the wrong population.** Across all actors with
consecutive ticks there were 650 displacements greater than 100 cm,
including only 303 of the 324 flags. In one continuous fall, 123
unflagged vertical steps each exceeded 100 cm. For those steps the
trapezoidal prediction `(previous vel_z + current vel_z) / 256` matched
the change in Z within 0.05 cm. A Pine cue also matched a flagged move
with no displacement. A flag, a nearby effect and an observed change in
position are three separate facts.
