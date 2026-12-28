# Cellular patches and slow-field footsteps

Two patch classes carry another ground representation in the main-stream
`NetMulticastUpdateNodeGrid` RPC. This accounts for the 3,650 Thorne slow
fields and the six early Pandemic circular patches that send no
[ground fragments](PATCH_GEOMETRY.md#which-actors-send-cells). The two
representations have different item layouts and status codes.

## Run the report

Use a [checkpoint export](USAGE.md#reading-preserved-windows) and give
the command a new output directory outside that export.

```bash
python tools/extract_cellular_patches.py --export-dir export --out-dir cellular
```

Start with `receipt.json`. It records the build, row counts, rejections
and hashes of the inputs, readers and outputs. Each call has a `status`
and a `windows` list in physical order. Ordinals count from zero in the
named source table before filtering. Keep these outputs private. They
include raw parameters and in-replay actor identifiers.

| File | One line per | How to use it |
|---|---|---|
| `grids.ndjson` | Grid RPC | Read `event.nodes` in network order. An explicit invalid grid keeps its header and has null nodes. |
| `pulses.ndjson` | Patch movement update | Check `event.flag` and `footstep_row_ordinals`. A single update can have several matching footsteps. |
| `footsteps.ndjson` | One-shot effect for the slow-field footstep asset | Read the recipient and patch references, movement comparisons, same-time pulses and preceding slow-effect writes. |
| `causers.ndjson` | Changed gameplay-effect item whose context names one of these patches as causer | Use `physical_row_ordinal` and `item.replication_id` to find the original window in `effects/windows.ndjson`. Includes non-slow effects. |

When a main-stream call identifies a patch, the tool also writes the
[gameplay-effect report](GAS_AND_PATCHVOLUME_INVESTIGATION.md) under
`effects/`. The outer receipt includes the inner receipt hash and separate
rejection counters. Rejected calls retain their witnesses and cannot create
movement or effect links. A selected checkpoint RPC remains a counted
rejection. Reusing the same NetGUID in a different snapshot never selects
a main-stream footstep.

## Reading a grid

In Rust, pass one complete call from `fields.parquet` to
`vrf_decode::cellular_patch::decode(&params, branch, route)`. Each
`Parameter` borrows that row's `raw_bits` and takes its `bit_count` and
`compatible_checksum`. Keep rows in physical order and pass the full
`++Ares-Core+release-...` build. Before calling, check the actor class,
channel, lifetime, and the function and parameter declarations. A decoding
error invalidates the call. Keep the original rows for inspection.

| Rust route | Owner class | Function handle | Build scope |
|---|---|---:|---|
| `Route::Thorne` | `Patch_Thorne_4_SlowField_Production_C` | 3 | 23 measured builds |
| `Route::Pandemic` | `Patch_Pandemic_X_Circular_C` | 1 | 11.09 and 12.00 |

The [Rust](../crates/vrf-decode/src/cellular_patch.rs) and
[Python](../tools/cellular_grid.py) readers admit Thorne on 11.06,
11.08–11.11, 12.00–12.09, 13.01, 13.02, 13.04, 13.05, 13.09–13.11 and
china-13.11. Check the route separately for each call.

Both actor caches declare function checksum 29324730. The parameter group is
`/Script/ShooterGame.CellularPatch:NetMulticastUpdateNodeGrid`. Every exported
parameter row carries the **function** handle. Use the following declarations
to recover the order within the body. In particular, the two `X` and two `Y`
rows have different parent paths.

| Parameter handle | Member under `NewGrid` | Checksum | Representation |
|---:|---|---:|---|
| 0 | `Min.X` | 2015810256 | i32 |
| 1 | `Min.Y` | 2039689165 | i32 |
| 2 | `Max.X` | 1675081106 | i32 |
| 3 | `Max.Y` | 1650608271 | i32 |
| 4 | `LowestNode` | 640684540 | f32 |
| 5 | `HeighestNode` | 2293516150 | f32, spelling as declared |
| 6 | `MaxDistance` | 934544349 | f32 |
| 7 | `NodeArray` | 303536822 | Dynamic array |
| 8 | `NodeArray[i].FloorZ` | 613356914 | f32 |
| 9 | `NodeArray[i].CeilingZ` | 1009425482 | f32 |
| 10 | `NodeArray[i].Distance` | 2487721383 | f32 |
| 11 | `NodeArray[i].Normal` | 3801603171 | Three unsigned 16-bit components, each decoded as `(u - 32768) / 32767` |
| 12 | `NodeArray[i].bEdgePoint` | 2228541529 | One bit |
| 13 | `NodeArray[i].Status` | 2922277532 | Three bits, retained as a number |
| 15 | `bPatchIsValid` | 87046630 | One bit |
| 16 | `LineSize` | 1192550726 | i32 |

Using the repository's [compatible checksum](GROUND_VOLUMES.md#types)
method, the parent `NewGrid` of type `FNodeGrid` reproduces all 15
identities other than `Status`. `Min` and `Max` are each `FIntPoint`.
For array members continue through `NodeArray` of type `TArray`, then
a second `NodeArray` of type `FPatchNode`. `Normal` reproduces as
`FVector_NetQuantizeNormal`. `bEdgePoint` reproduces as `uint8` with a
one-bit wire value. The C++ spelling of the status type remains unknown.
The checks are executable in `tools/tests/test_cellular_grid.py`.

## Array grammar

A present array starts with a minimally packed element count `n`. All
indices 1 through `n` occur in order. Each index is followed by the six
members in declaration order, each with a packed handle plus one, a packed
bit width and exactly that many bits. A zero packed handle terminates the
element. A zero packed index ends the array. No alignment is inserted
between members or elements, and padding above the last bit must be zero.

Each element through index 127 costs 260 bits including index and terminator.
Index 128 and up costs 268 bits. At that point the **count** has also grown
by eight bits. Including both array overheads, the measured length is

```text
16 + 260*n + 8*max(0, n-127) + 8*(n >= 128)
```

The box includes both endpoints and the origin. Both readers cap it at
169 nodes. `LineSize = Max.X - Min.X + 1` and
`n = LineSize * (Max.Y - Min.Y + 1)`. From zero-based array index `i`,
`X = Min.X + i % LineSize` and `Y = Min.Y + i // LineSize`.
The unique state-3 node with distance zero is at (0, 0).

Only Thorne on 11.09, 13.01 and 13.05 admits the observed invalid form.
It omits `NodeArray` entirely and sends a false
`bPatchIsValid` bit, both endpoints at the origin, stride 1, positive
and negative maximum finite f32 for the two height fields respectively,
and zero distance. The wire distinction between an absent parameter
and an explicitly encoded empty array matters here.

## Interpreting the nodes

Both readers accept only statuses 0, 2, 3 and 4. An edge bit requires
Pandemic and status 3. The status-3 nodes reproduce both height limits. `MaxDistance` is a
transmitted distance on a state-3 node. On four of the six early Pandemic
grids a different node has a **greater** distance. Preserve the transmitted
value. The six grids have 947 nodes, including 194 with the edge bit set.
On that route even status 4 can have a finite distance below the f32
maximum. Status 0 carries zero heights, distance and normal.

### Neighbors and height checks

The analysis adds three lists of **zero-based** indices to each node.

* `nearby_state_3` includes every status-3 node within one row and
  one column, including the node itself if it has status 3.
* `step_from` compares a different neighbor's transmitted distance plus
  one horizontal or vertical step, or a diagonal step of `sqrt(2)`.
  Both the diagonal length and the addition are rounded to f32.
  A match requires exact equality. Status 0 and maximum-f32 destinations
  are excluded.
* `step_with_same_heights` narrows those matches to neighbors with the
  same floor **and** ceiling heights.

A match is a local witness. Equal paths can give several matches. The
report preserves all of them and does not pick a traversal order. It
also keeps nodes without a match. Status 2 has an up normal and a finite,
positive distance. On the observed Thorne route, status 4 has an up normal
and maximum-f32 distance. These observations leave the enum names open.

For a valid Thorne grid the report separately estimates `world_xy`.
Rotate the integer coordinates by the nearest quarter turn to the spawn
yaw, multiply by 200 cm and add the spawn XY. The spawn is the **node**
at (0, 0). A square lies between four nodes. If the spawn pose is missing,
non-finite or halfway between two rotations, leave the frame and all
derived positions null. The tool also leaves Pandemic positions null.

Two comparisons test this model. First, `plane_checks` uses pairs of
adjacent status-3 nodes on slopes. It takes pairs whose normals differ
by at most three quantization steps per component and whose floors differ
by more than 0.1 cm. It excludes a vertical up normal at the first node.
For a displacement on the same plane, the dot product of this node's
normal with `(delta_x, delta_y, delta_floor_z)` should be close to zero.
The report records the signed residual in cm and tests its absolute value
against 0.05 cm. Second, it projects independent movement samples into the
grid and reports all in-bounds corners around each sample. A nearby
status-3 corner alone cannot establish a hit or a slow.

## Following one slow-field footstep

1. Start with a decoded row in `footsteps.ndjson`. Its recipient is the
   actor whose `EffectManager` sent `MulticastPlayOneShotEffect`.
   Require the exact `FXC_Thorne_4_SlowFieldFootsteps_Production_C`
   asset and package. Within `ObjectValues` the one `FXC.EffectContext`
   entry supplies the patch NetGUID directly. Check that actor's class
   and lifetime. Two fields can overlap, so proximity cannot identify
   the patch.
2. Read `grid_row_ordinal` for the preceding grid on that actor. An
   intervening rejected grid breaks the link. Follow `prior_debuffs` to
   the latest preceding gameplay-effect window carrying a
   `Default__Debuff_Thorne_SlowField_C` write on the same recipient with
   the same explicit causer. All matching items in that window survive.
   A previous write establishes history only. An intervening removal is
   possible.
3. Compare `same_time_pulses` on this patch. The patch-level call
   `CallPlayerMovingInSlowField` has handle 0 and checksum 3422081457.
   The one-bit `PlayerMovingInSlowField` parameter (checksum 2424469202)
   transmits true. The alternative is an empty nine-bit call with an
   omitted argument, reported as null. Several recipients can have
   footsteps at the same millisecond. The lists preserve packet order
   and show whether a pulse was in a later packet.
4. Inspect `movement.previous` and `movement.next`. The report uses the
   recipient's own `character_net_guid`, including on the observed
   summoned pawns. The two distinct surrounding packets must each have
   just one move for that actor, in physical order, on consecutive ticks
   and at most 25 ms apart. A movement sample in the effect packet itself
   prevents the comparison. Missing evidence stays null.

The eight one-shot parameters use handles 0, 1, 10, 22, 23, 24, 27 and
28. These carry the container, a zero wait reference, the object list,
three transform triples, the movement clock and the alliance filter.
The triples are `249`, `Translation` and `Scale3D` in declaration order.
They compare equal to two zero triples and a unit scale. Numeric equality
can hide the sign of zero, so the report keeps the transmitted components
and raw bytes. `AllianceFilter` is 3 on this route.

`StartMovementTime` is an f32 in seconds on the 128 Hz movement clock.
Multiply by 128 to compare the two adjacent ticks. `clock_difference`
subtracts that integer from the movement timestamp. The velocity comparison
`landing_transition` requires `vel_z < -100` before the call and
`abs(vel_z) < 10` after it, in cm/s. This helps separate footsteps on
landing from those accompanied by a movement pulse. The comparison does
not assert a cause or turn a pawn's movement into its owner's position.
