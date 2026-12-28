# Legacy build support (11.06--13.00)

All sixteen builds from 11.06 through 12.09 have verified payload transforms:
their 48 available replays pass ReplayData validation and checkpoint-enabled
export, and each build's native reader matches Rust on 79 cases (1,264 native
cases in `native_vectors.rs`, beside the 88 golden vectors; the file also
holds 79 cases each for 13.08 and 13.09). Unknown branches
fail closed. The common all-build audit is
[BUILD_VERIFICATION.md](BUILD_VERIFICATION.md).

## Measured array routes

The [route plan](../crates/vrfkit/src/sink/measured_routes.rs) selects the
eligible array expansions once per branch. The exporter also checks each
declaration and payload before writing [child rows](DATA.md#structured-array-children).
Eligibility alone does not guarantee a parent or child in a recording.

| Registered builds | Enabled out of 18 | Exclusions or subset |
|---|---:|---|
| 11.06 | 13 | No owner arrays, `SelectedV2`, `ActiveBlinds` or projectile path |
| 11.07, 11.08 | 14 | As 11.06 with the projectile path |
| 11.09 | 14 | As 11.07 with `SelectedV2` and without `VisibleCharacterOverrides` |
| 11.10–12.03 | 15 | No owner arrays or `ActiveBlinds` |
| 12.04, 12.05, 12.08 | 17 | No `ActiveBlinds` |
| 12.06 | 15 | No `ActiveBlinds`, projectile path or `VisibleCharacterOverrides` |
| 12.07 | 16 | No `ActiveBlinds` or projectile path |
| 12.09 | 16 | No `ActiveBlinds` or `VisibleCharacterOverrides` |
| 12.10, 12.11, 13.00 | 6 | Only the two owner arrays, `SelectedV2`, `ServerActiveEffects`, `SpawnedAttributes` and `AuthPlayspaces` |
| 13.01, 13.02, 13.04–13.06, 13.09–13.11, china-13.11 | 18 | All routes |
| 13.08 | 17 | No projectile path |

The owner arrays are `AllPlayersObfuscatedPlayerInformation` and
`TrackedRewards`. The projectile path is `MulticastSetPath.NetworkedProjectilePath`.
The legacy nested layout covers registered branches through 13.09. The
13.10 layout also covers both 13.11 branches. Unsupported branches admit
no measured routes.

### Public row counts

At `cb96bd5b` the [public build audit](BUILD_VERIFICATION.md#public-recheck)
read 48 [full matches](#reproducing-1106--1209) plus one short fixture
each for 12.10, 12.11 and 13.00. A separate scan of the exported field
names counted the following children. Each route matched its manifest
counter on every input, separately for main and checkpoint fields.
A typed child has a non-null `value_i64`, `value_f64`, `value_bool` or
`value_str`. These counts include nested children. Parent rows remain
in the export and are excluded here.

| Route | Main | Main typed | Checkpoint | Checkpoint typed |
|---|---:|---:|---:|---:|
| `AllPlayersObfuscatedPlayerInformation` | 7,587 | 7,587 | 108,402 | 108,402 |
| `TrackedRewards` | 173,562 | 62,224 | 154,630 | 55,225 |
| `SelectedV2` | 161,760 | 152,220 | 3,283,500 | 3,090,048 |
| `KillData` | 78,144 | 75,887 | 783,354 | 760,599 |
| `ServerActiveEffects` | 145,513 | 145,482 | 232,491 | 232,301 |
| `RequestedIgnoreActors` | 195,640 | 195,640 | 0 | 0 |
| `ActiveBlinds` | 0 | 0 | 0 | 0 |
| `MulticastSetPath.NetworkedProjectilePath` | 22,272 | 22,272 | 0 | 0 |
| `FocusProjectiles` | 10,923 | 10,923 | 0 | 0 |
| `VisibleCharacterOverrides` | 6,032 | 6,032 | 1 | 1 |
| `AuthUsingCharacters` | 2,698 | 2,698 | 0 | 0 |
| `SpawnedAttributes` | 13,526 | 13,526 | 11,224 | 11,224 |
| `SoundTheAlarm.SpottedCharactersOnDeath` | 13,624 | 13,624 | 0 | 0 |
| `AbilityCastsThisRound → EffectLocations` | 42,399 | 42,399 | 22,386 | 22,386 |
| `ActorListTransitionContext.Actors` | 34,948 | 34,948 | 23,006 | 23,006 |
| `PlayspaceComponent.AuthPlayspaces` | 3,766 | 3,766 | 10,606 | 10,606 |
| `AimToolingPointsTargetComponent.AttachChildren` | 5,628 | 5,628 | 0 | 0 |
| `AttachmentDataAssets` | 11,977 | 11,977 | 2,938 | 2,938 |
| **All routes** | **929,999** | **806,833** | **4,632,538** | **4,316,736** |

The first eight routes alone still account for the 784,478 main and
4,562,377 checkpoint children in the original comparison. Typing has
since expanded, including player subjects, `SelectedV2` words and
`ServerActiveEffects` values. For a count of typed rows, use the value
columns from the same export as the parent windows. A zero can mean a
disabled route, an absent update or an empty array.

### Historical comparison of eight routes

The original check required the measured handle, name and checksum for
every applicable declaration, a clean array walk and at least one child
on the build. An independent Python walk checked the counts, field order,
context, bit windows and typed values against each parent. It included
nested `EquippableAttachments` and `AssistingPlayers` references. See
[why some routes stay off](#why-routes-stay-off) for layouts outside
that evidence.

These additional historical runs cover the same eight routes, separately
from the public counts above. Their typed figures describe the decoders
used for each run.

| Build | Replays | Admitted routes | Main children (typed) | Checkpoint children (typed) |
|---|---:|---|---:|---:|
| 13.08 | 1 | All eight except the path | 26,121 (16,363) | 144,435 (94,792) |
| 13.09 | 2 | All eight | 51,670 (33,059) | 252,290 (164,660) |
| 13.10 | 27 | All eight | 451,740 (278,923) | 2,224,578 (1,433,520) |

### Property-array routes (0.9.0)

The same raw-window and child comparison covered three further
object-reference arrays on 1,068 replays.

| Route | Admitted on |
|---|---|
| `AresAbilitySystemComponent.SpawnedAttributes` | all 29 builds |
| `UsableComponent.AuthUsingCharacters` | all but 12.10, 12.11 and 13.00 (unobserved there) |
| `ShooterCharacterVisionComponent.VisibleCharacterOverrides` | all but 11.09, 12.06, 12.09, 12.10, 12.11 and 13.00 (unobserved there) |

An unobserved route is off, not verified. Each has its own
`route_children_*` counter in the summary (`visible overrides`, `using
characters`, `spawned attributes`), the manifest and the tools.
`VisibleCharacterOverrides` also spares the one trailing zero byte of an empty
delta, counted as `VisibleOverrides trailers`; the parent row keeps it.

### Routes added after 0.9.0

These routes use the same all-or-nothing rule (exact walker, zero array
counters, every child independently re-derived on every replay of every
admitting build), and `FocusProjectiles` widens:

| Route | Admitted on | Off where |
|---|---|---|
| `SoundTheAlarm.SpottedCharactersOnDeath` (RPC parameter array, `BombGameState_C_ClassNetCache` and `Swiftplay_EoRCredits_GameState_C_ClassNetCache`) | 11.06-12.09, 13.01, 13.02, 13.04, 13.05, 13.06, 13.08, 13.09, 13.10, 13.11, china-13.11 | 12.10, 12.11, 13.00: the function is not declared |
| `AbilityCastsThisRound[i].EffectLocations_43_...[j]` (nested in the `AbilityCastsThisRound` route) | the same builds | 12.10, 12.11, 13.00: the component is not declared |
| `FocusProjectiles` (every character PC group and `Pawn_Gumshoe_E_PossessableCamera_C`; layouts 45/46 and 47/48) | 11.06-12.09, 13.01, 13.02, 13.04-13.06, 13.08-13.11, china-13.11 | 12.10, 12.11, 13.00: no character PC group carries a parent update |
| `ActorListTransitionContext.Actors` (layouts 0/1 on 11.06, 1/2 on 11.07+) | 11.06-12.09, 13.01, 13.02, 13.04-13.06, 13.08-13.11, china-13.11 | 12.10, 12.11, 13.00: the group is not declared |
| `PlayspaceComponent.AuthPlayspaces` (parent 2, member 3) | all 29 builds | -- |
| `AimToolingPointsTargetComponent.AttachChildren` (single-object array, parent 4 / member 5, checksums 810359350 / 204961225) | all builds except 12.10, 12.11, 13.00 | 12.10, 12.11, 13.00: the fixture declares no such parent update |
| `AttachmentDataAssets` on equippable groups (single-object array, parent/member 18/19 on 11.06-11.08 and 19/20 on 11.09+, checksums 1096870928 / 412140949) | all builds except 12.10, 12.11, 13.00 | 12.10, 12.11, 13.00: the fixture declares no such parent update |

`ArrayRoutePlan::pinned` in [`measured_routes.rs`](../crates/vrfkit/src/sink/measured_routes.rs)
selects the admitted set and nested layout for each branch. The handle pairs
above describe measured declarations. For a single-object route,
[`declared_member`](../crates/vrfkit/src/sink/blobs/single_object.rs) checks
the live pair against the route's allowed layouts, including both names and
checksums. [Manifest counters](USAGE.md#quality----the-completeness-accounting)
distinguish child counts, accepted empty trailers and declaration refusals.

### FocusProjectiles evidence

On the original public 12.05 sample, 102 main `Clay_PC_C` updates included
53 populated deltas and 49 empty deltas. Three empty deltas had an extra
zero byte. The 53 packed references matched projectile actor opens but had
no final GUID path. All 18 checkpoint parents were empty. Later samples
established the wider [group and build coverage](#routes-added-after-090).

Each accepted member produces `FocusProjectiles[i].FocusProjectiles` before
the raw parent, with the member's raw window and its NetGUID in `value_i64`.
The group can vary. Both live declarations must match, each element needs
one member and both levels require terminators. Only an empty delta may have
one trailing zero byte. A malformed array produces no partial list of
children. The reference alone establishes no gameplay credit.

### Component remaps

The [component evidence](DATA.md#account-ids-attachments-and-component-evidence)
lists five additional RepLayout pairs, observed handle widths and the
29-build sample. Check new exports with `tools/check_component_remaps.py`.

### 13.08 and 13.09

In the three historical inputs above, 13.08 had no `MulticastSetPath`
declaration. All 172 `ActiveBlinds.SourceID` windows across both builds
used the 297-bit inline form. All 477 checkpoint blind arrays were empty.
The [kill ledger](KILL_OBSERVATIONS.md#measured-builds) matched 476 of
479 native deaths. The separate [build verification](BUILD_VERIFICATION.md)
reports three inputs for 13.08 and five for 13.09.

### 13.10

Among the 27 historical inputs, three lacked `BlindManagerComponent`
and 18 lacked `MulticastSetPath`. The remaining declarations yielded 679
blind elements (6,082 children, all inline source IDs) and 1,296 path
elements (3,888 children). All 1,988 checkpoint blind arrays were empty.
The kill ledger matched 2,784 of 2,803 deaths.

For these 30 inputs, opening the routes preserved the base rows in
order. Independent comparisons with each checkpoint's own declarations
found no child mismatches. The comparison rejected a changed value,
a missing child and a corrupted raw window.

### Why routes stay off

- **`AllPlayersObfuscatedPlayerInformation` and `TrackedRewards`, before
  12.04.** Two members (`StartOfRoundMoneyCache`,
  `StartOfRoundLoadoutValueCache`) sit at `OwnerExclusivePlayerInfo`
  handles 19--20, so `TrackedRewards` is at 21 instead of 18 and every later
  member moves by +3, with unchanged names and checksums. The member tables
  are keyed by handle, so none of the 26,325--32,416 main-stream
  `TrackedRewards` children per build would be typed.
- **`SelectedV2`, 11.06--11.08.** `DynamicMappings` (checksum 149045687) is
  declared at handle 13 and arrives with zero-width payloads, moving the
  nested `EquippableAttachments` array to handle 14. The current measured
  layout expects that array at 13. The general struct walker can retain
  a zero-width leaf, which does not establish its type.
- **`ActiveBlinds` through 13.00.** Through 12.04 `SourceID` and
  `EffectID` swap handles 4 and 5. Some later 12.x windows use a nine-bit
  indexed `SourceID`. Rust expands children only on admitted builds, with
  handle 5 and a 297-bit `SourceID`. The independent Python evidence
  reader looks up the two handles by declaration and accepts either
  width. Use it without `--compare-typed` to inspect raw legacy parents.
  See [blind lifetimes](BLINDS.md) for the separate report.
- **Unobserved routes.** The path produced no child on 11.06, 12.06,
  12.07 or 13.08. The short 12.10, 12.11 and 13.00 fixtures support
  only the six routes in the [current table](#measured-array-routes).

## Reproducing 11.06--12.09

The Rust suite uses committed vectors and needs no installed game.
These PowerShell commands assume the default Cargo target directory and
a local input named `match.vrf`. Use a fresh output directory.

```powershell
cargo +1.86.0 test -p vrf-transform --locked
cargo +1.86.0 build --release -p vrfkit --locked
.\target\release\vrfkit.exe validate match.vrf --diagnostics
.\target\release\vrfkit.exe export match.vrf --out match-export --checkpoints
```

For a collection use the [build audit](BUILD_VERIFICATION.md#reproduce).
The independent [type evidence](USAGE.md#type-and-array-evidence) checks only
the identities in its specification. The archived native comparisons
used the versioned listings in `tools/fixtures/native_recovery.json` and
`tools/fixtures/native_transform_readers.json`.

The 48 full matches are from
[`Matthias1590/unsupported-replays`](https://github.com/Matthias1590/unsupported-replays/tree/c5ba8419b96afa8e88e7afb3e594cf4cce9c75fe):
three per build, 11.06--11.11 and 12.00--12.09, renamed `.vrf` without
changing their bytes. Compare the SHA-256 values with `input_sha256` on
each branch of [the committed report](../tools/fixtures/build_verification.json).
