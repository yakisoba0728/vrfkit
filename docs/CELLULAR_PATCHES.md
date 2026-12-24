# Cellular patches and slow-field footsteps

Two patch classes carry another ground representation in the main-stream
`NetMulticastUpdateNodeGrid` RPC. This accounts for the 3,650 Thorne slow
fields and the six early Pandemic circular patches that send no
[ground fragments](PATCH_GEOMETRY.md#which-actors-send-cells). The two
representations have different item layouts and status codes.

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

The box includes both endpoints. `LineSize = Max.X - Min.X + 1` and
`n = LineSize * (Max.Y - Min.Y + 1)`. From zero-based array index `i`,
`X = Min.X + i % LineSize` and `Y = Min.Y + i // LineSize`.
The unique state-3 node with distance zero is at (0, 0).

The invalid form omits `NodeArray` entirely. It sends a false
`bPatchIsValid` bit, both endpoints at the origin, stride 1, positive
and negative maximum finite f32 for the two height fields respectively,
and zero distance. The wire distinction between an absent parameter
and an explicitly encoded empty array matters here.

## Interpreting the nodes

The status-3 nodes reproduce both height limits. `MaxDistance` is a
transmitted distance on a state-3 node. On four of the six early Pandemic
grids a different node has a **greater** distance. Preserve the transmitted
value. The six grids have 947 nodes, including 194 with the edge bit set.
On that route even status 4 can have a finite distance below the f32
maximum. Status 0 carries zero heights, distance and normal.
