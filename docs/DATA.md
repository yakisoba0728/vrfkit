# Extractable data

What you can get out of a VALORANT replay with vrfkit. With checkpoints the
export is thirteen Parquet tables plus `manifest.json`. Unknown property payloads and unresolved
whole RPCs retain raw bytes, but successfully decoded movement and synthesized
child rows may not duplicate their input bytes. "Untyped" is not synonymous
with "lost"; check stream-loss counters separately.

Legend: ✅ typed (value decoded) · ◐ raw or derivable · ❌ unavailable in the
stated observation scope. Absence in a sample is not proof of format-wide absence.

Current validation is [BUILD_VERIFICATION.md](BUILD_VERIFICATION.md): one
acceptance rule on 1,018 replays of the 24 builds through 13.06, applied in
separate runs to 3 13.08, 5 13.09, 28 13.10, 4 13.11 and 5 china-13.11 replays (29 builds in all).
The [13.11 integration run](BUILD_VERIFICATION.md#1311-integration-run)
covers 49 additional replays and records the limits of derived observations.
Structured-array children are
admitted per build and per route ([below](#structured-array-children)).
Physical row ratios are not semantic completeness.

## Topic index

| Topic | Sections |
|---|---|
| What changed in 0.9.0 and since | [What's new in 0.9.0](#whats-new-in-090), [What's new after 0.9.0](#whats-new-after-090) |
| Who is in the match | [Player identity](#player-identity), [Replay metadata](#replay-metadata) |
| Economy, weapons and loadout | [Economy](#economy), [Purchase and inventory observations](#purchase-and-inventory-observations), [Weapons & loadout](#weapons--loadout) |
| Fights | [Tactical engagements](#tactical-engagements), [Kills & deaths](#combat--kills--deaths), [Damage](#combat--damage), [Resets, revivals and life numbers](LIVES.md), [Blind recipients and durations](BLINDS.md), [Health is absolute, not a subtraction](#health-is-absolute-not-a-subtraction) |
| Abilities and effects | [Abilities](#abilities), [`CastTime` is not measured from `roundStarted`](#casttime-is-not-measured-from-roundstarted), [Status effects](#status-effects-and-where-they-actually-live), [Callout regions](#callout-regions-the-export-names-the-actor-not-the-callout), [Slows in the movement data](#slows-are-visible-in-the-movement-data-itself) |
| Position and time | [Movement & position](#movement--position), [The 128 Hz tick](#the-tick-is-128-hz-by-a-313-pattern-not-by-alternating), [Minimap projection](#minimap-projection), [World units](#replicatedmovementlocation-is-world-units-at-a-per-class-level), [Rotation quaternions](#rpc-transforms-249-is-a-rotation-quaternion-not-a-rotator) |
| Rounds, score and the spike | [Rounds & score](#rounds--score), [Spike & objective](#spike--objective) |
| Structure and typing | [Actor / GUID / structure](#actor--guid--structure), [Structured-array children](#structured-array-children), [TrackedRewards](#trackedrewards-rewards-is-derived-not-typed), [FText history trees](#ftext-history-trees) |
| What is not recoverable | [Limitations](#limitations-replay-format-not-parser-bugs), [Other](#other) |
| Open work and how classes were mapped | [What's next](#whats-next-where-to-start), [Reading component classes out of the game](#reading-component-classes-out-of-the-game), [Closed investigations](#closed-what-the-three-mechanisms-cannot-reach) |

---

## What's new in 0.9.0

Re-export to pick up the typed values, array children and manifest keys below;
none changes a CLI argument or an existing column's meaning. Each typing is
scoped to its exact group, name and checksum and was checked with zero decode
errors and zero typed-versus-independent mismatches on every build that
carries it; each array route is admitted per build (see
[the route table](LEGACY_BUILD_SUPPORT.md#property-array-routes-090)).

### Newly typed fields

| Group | Field | Type | Notes |
|---|---|---|---|
| `DamageableComponent:MulticastNotifyDamage_{Point,Base}` | `DamageIconOverride` | `Byte` | Previously raw (an earlier zero-only sample left its type open). The icon is not established as weapon identity or credit |
| `DamageableComponent:MulticastSectionLifeChange` | `Character`, `LifeChangeEventIndex`, `NetTimestamp`, `RespawnNumber`, `bAliveOnServer` | `ObjectNetGuid`, `Int32`, `Float`, `Int32`, `Bool` | Five of the reset broadcast's parameters; `LifeResult` stays the trustworthy value there (see [health](#health-is-absolute-not-a-subtraction)) |
| `AresInventory` | `ItemSlots` | `ObjectNetGuid` | The 16 (17 from 13.09) slots of a static array, each its own declaration (handles 2..17, one checksum each); all 143,766 rows (41 exports, 29 builds, main and checkpoint) consume as one IntPacked NetGUID, none null, all dynamic |
| `ShooterGameState:MulticastUpdateServerPerformanceInfo` | `ServerFrameTimeMs` | `Float` | Server frame time; `extract_player_profiles.py` summarizes it |
| `FiniteSpeedMovementComponent` | `NumCollisions` | `UInt32` | |
| `NetworkedRandomNumberGeneratorComponent` | `AuthInitialRandomSeed` | `Int32` | |
| `EffectManagerComponent:ReplayRecordOneShotEffect` | `TimeStamp`, `bLocalOnly` | `Float`, `Bool` | |
| `CorpseExploitationComponent` | `bCanBeExploited` | `Bool` | |
| `AresAbilitySystemComponent` | `OwnerActor`, `AvatarActor` | `ObjectNetGuid` | Still not a separately established player owner: every measured value equals the enclosing actor GUID |

### Structured-array routes

Three property-array routes join the nine structured ones, verified across
1,068 replays with every array counter at zero and an independent decoder
matching every child. Each emits additive children before the retained raw
parent, and has its own `route_children_*` counter in the summary
(`visible overrides` / `using characters` / `spawned attributes`), the
manifest and the tools.

| Array | Members | Column | Admitted |
|---|---|---|---|
| `AresAbilitySystemComponent.SpawnedAttributes` | one object reference per element | `value_i64` | all 29 builds |
| `UsableComponent.AuthUsingCharacters` | one object reference per element | `value_i64` | all but 12.10, 12.11, 13.00 |
| `ShooterCharacterVisionComponent.VisibleCharacterOverrides` | one object reference per element | `value_i64` | all but 11.09, 12.06, 12.09, 12.10, 12.11, 13.00 |

`VisibleCharacterOverrides` spares the one trailing zero byte an empty delta
carries (counted as `visible_character_overrides_empty_trailers`, printed as
`VisibleOverrides trailers:`; the parent row keeps the byte), as `ActiveBlinds`
does. An unobserved route is off, not verified.

### Manifest keys added in 0.9.0

| Key | Meaning |
|---|---|
| `header_network_version` | The header's validated network version (19 on `02d4d478`); `info_network_version` is the info section's unvalidated copy, which differs per build |
| `engine_network_protocol_version` | The header's engine protocol version (32 on `02d4d478`) |
| `custom_version_count`, `info_custom_version_count` | Entries in the header's and the info section's custom-version tables; the entries themselves are `vrfkit inspect --json`'s |
| `valorant_header_extension` | The 12.06+ header extension text; `null` for the legacy layout and for an extension that is not exactly one NUL-terminated string |

### Derived views

- `extract_rounds.py` names the plant site from the replicated
  `TimedBomb.PlantedAtSite` and `BombPlantedRPC.PlantSite` values, with an
  omitted enum defaulting to site A; a `BombDestination` actor name is
  diagnostic only (see "Spike sites" below). It adds `plant_x/y/z`,
  `planter_guid`, `defuser_guid`, `defuse_reached_half`, `plant_attempts`,
  `defuse_taps`, `ceremony` and `ultimates_used`.
- `extract_damage_events.py` resolves ability weapons through `net_guids` and
  `DamageCauser` (`weapon_source`), and appends `damage_type`, `damage_type_name`,
  `kill_credit_player_state`, `is_zoomed`, `is_focus_mode` and `impact_normal_{x,y,z}`.
- `extract_active_effects.py` writes `actor_net_guid` as `int64` (it was `int32`).
- New: `extract_economy.py` (per-player round snapshots from `RoundInfos`, plus
  the purchase log), `extract_ability_stats.py` (the per-cast utility table of
  `AbilityCastsThisRound`) and `extract_player_profiles.py` (loadout, tier,
  crosshair, ultimate, ping, callout regions, force modules, server frame
  time); see [USAGE.md](USAGE.md#analysis-helpers).
- `extract_ground_volumes.py` and `extract_fastarray_observations.py` accept the
  builds whose windows decoded exactly (volumes on 13.08 through china-13.11).

---

## What's new after 0.9.0

Re-export to pick up the rows below; none changes a CLI argument or an existing
column's meaning. Unless a subsection says otherwise, every item was checked
on all 1,068 corpus replays of the time (29 builds) with zero decode errors, zero array errors, truncations and residual bits, zero
array-leaf errors, and an independent Python reader of the raw bits agreeing
with every emitted value. A candidate that failed any of those on any build was
narrowed or dropped; the dropped ones are listed under each heading.

### Newly typed fields

| Group | Field | Type | Evidence |
|---|---|---|---|
| `PersonalizationComponent.SelectedV2[i]` | `A`, `B`, `C`, `D` | `Int32` | 1,411,128 rows on all 29 builds, every one exactly 32 bits and non-negative, so `Int32` and `UInt32` read identically here; `Int32` is the spelling the four checksums agree on (one parent seed, where `UInt32` needs four) |
| `Bomb_CombatReportComponent_C` | `HUDConfig` (also nested under `Rounds[].Reports[]` and `Interactions[]`) | `ObjectNetGuid` | 2,354,093 rows, every one a whole IntPacked NetGUID that resolves to a HUD-config class (`InRoundHUDConfig_C` 1,252,743, `BombPlantedHUDConfig_C` 469,393, `GameStateHUDConfig` 416,994, `PreMatchHUDConfig_C` 198,884, `RoundEndHUDConfig_C` 15,233, `BuyPhaseHUDConfig_C` 846). The 75,936 `HUDConfig` rows of other groups stay untyped |
| `Projectile_Gumshoe_4_CageTrap_C`, `Projectile_Gumshoe_Q_CageTrap_C` | `ReplicatedMovement` | `RepMovement` (byte rotator, whole units) | 1,822 and 33,224 rows, all typed; 981 and 15,927 of them consume only as byte rotators; 266 and 5,704 spawn joins on 7 builds, ratio p1/p50/p99 0.9999 / 1.0000 / 1.0002 and 0.9999 / 1.0000 / 1.0001, speed check 1.00 (1,553 pairs) and 1.01 (27,025) |

### Structured-array routes added

| Array | Members | Column | Admitted |
|---|---|---|---|
| `{BombGameState_C,Swiftplay_EoRCredits_GameState_C}_ClassNetCache :: SoundTheAlarm.SpottedCharactersOnDeath[i]` | `SpottedCharacter`, `CharacterPosition` | `value_i64` (packed NetGUID), `value_str` (`VectorDouble`, 192 bits) | 11.06-12.09, 13.01, 13.02, 13.04-13.06, 13.08-13.11, china-13.11 (the function is not declared on 12.10, 12.11, 13.00) |
| `Comp_AbilityStatisticsReplicator_C` `AbilityCastsThisRound[i].EffectLocations_43_87E1E5154C2FB9C8A2D7FABF07AB5AF2[j]` | one vector per element | `value_str` (`VectorDouble`, 192 bits) | the same builds |

`SoundTheAlarm` is an RPC parameter array: 116,717 parents expand into 131,797
elements, 263,594 child rows. It requires the function's two parameter
declarations to be the `SpottedCharacter_*` and `CharacterPosition_*` struct
members. The Swiftplay game state's ClassNetCache group is admitted in the
branch expansion below (2,664 more parents, 3,050 elements, 6,100 children). `EffectLocations` is a nested array of the
`AbilityCastsThisRound` route: 723,829 windows, 756,970 vectors. One 13.05 window
is an empty delta followed by one zero byte; it is spared and counted
(`ability_effect_locations_empty_trailers`, printed as `EffectLocations
trailers:`; the raw parent keeps the byte). Child counters are
`route_children_spotted_characters` and `route_children_ability_effect_locations`
(`spotted characters` / `effect locations` in the `Route children:` line).
`extract_ability_stats.py` reads the new child rows when they are present and
agrees with the raw window when they are not.

`FocusProjectiles` is admitted on every build that declares the array (all but
12.10, 12.11 and 13.00) across every character PC group, both the 45/46 and
47/48 layouts; see [What's new in this branch](#whats-new-in-this-branch) for
the full 505,194-parent measurement.

### Component remap

| Instance | Target class | Evidence |
|---|---|---|
| `FizzleTimerStateMachine` | `/Script/ShooterGame.EquippableStateMachineComponent` | 44 replays (13.09, 13.10, 13.11, china-13.11): 2,634 `AuthStartWorldTime` rows (handle 4, 32 bits) and 1,971 `CurrentState` rows (handle 2; 8, 16 and 24 bits) now named; every width at each handle is one the target's own instances carry (handle 2: 8/16/24; handle 4: 32), and `check_component_remaps.py` reads the pair `ok` |

**`MapTargetingState` is still not remapped.** The instance name is shared by
the Blueprint class `StateComponent_RangeLimited_MultiMapTargeting_C` and the
native `MapTargetingStateComponent`. Where a replay declares the native class
its rows already resolve to it (424,808 `CursorWorldLocation` rows, finite
`VectorDouble`, on 380 replays). On 627 replays 661,474 RepLayout rows stay in
the bare group (529 replays never declare the native class, 98 declare it only
after their first rows); every bare-group row of the instance on all 1,068
replays is handle 2 and 192 bits (1,086,282 rows). A name remap to the native
class changed no row on any replay: the typed and bare counts are identical
with and without it, because the target group is not declared where the rows
are bare. It would also make `check_component_remaps.py`, whose contract is
exactly zero bare rows, read `broken` on those 627 replays.

### Seven more `ReplicatedMovement` classes

For all seven the field is handle 10, checksum 2749104612. The group
path selects the decoder. Each location is in whole units. The three
stationary forms leave the rotation width unknown. Their
`StationaryRepMovement` reader requires clear flags, a scaled packed
location, three absent angles and a scaled, one-bit-per-axis zero
velocity. A present zero angle still requires a width and is rejected.

| Class | Main rows | Checkpoint rows | Independent evidence |
|---|---:|---:|---|
| `GameObject_Iris_E_Smoke_C` | 8,702 | 0 | Stationary, 8,702 same-packet spawns |
| `GameObject_Cashew_E_AirStrikeMortar_C` | 1,911 | 0 | Stationary, 1,911 same-packet spawns |
| `Zone_Gumshoe_4_Cage_C` | 146 | 0 | Stationary, 146 same-packet spawns |
| `Projectile_NetToss_Underhand_C` | 32 | 0 | Byte angles on two throws, checked against their spawns |
| `Projectile_Paprika_E_RedirectPull_Underhand_C` | 372 | 0 | 222 byte-only rows, 91 explosion indicators |
| `Projectile_Paprika_Q_RedirectFlash_Underhand_C` | 568 | 0 | 321 byte-only rows, 157 explosion indicators |
| `Actor_Paprika_X_ForceModuleProxy_C` | 13,652 | 132 | 13,613 short-only main rows and 129 short-only snapshot rows |

**Stationary actors.** All 10,759 movement observations have a single
opening at the same tick, packet, class, actor and channel. Each
coordinate agrees within 0.5 units. Dividing the packed location by 10
or 100 instead fails on every join, allowing for rounding at both ends.
The reverse join leaves 619 mortar openings without movement. Never
create a movement write for an opening.

**Cable.** Byte and short rotations both consume every underhand sample
in the measured 11.08 recording. They give different angles. Only byte
rotations with whole units pass the separate opening location, velocity
and angle checks on both throws and the eleven overhand controls.
Use `tools/check_spawn_rotations.py <export-root> --compare-typed`.

**Paprika.** The projectiles begin attached. A force proxy can open at
the origin. `tools/check_paprika_movement.py <export-root> --checkpoints --compare-typed`
checks other actors' coordinates and reports missing evidence separately. It
fails on an anchor that no whole-unit fit explains; 5 of 314 anchors in 83
replays matched none, and all 5 lie between the last two moving samples.
With a root covering all three classes, add `--require-all`.

* On 88 Pull and 153 Flash launches the first motion, clear attachment
  and selected point share a packet. Speed is within 1 unit/s of 3,500.
  The forward ray passes within 5 units of the selected point.
* Require the explosion indicator and stop on the same tick. For Flash
  the final movement at most 200 ms **after** the indicator matches each
  axis within 0.5 units. For Pull, project from the last moving sample
  at most 200 ms **before** the indicator. One travel time must satisfy
  all three axes. Allow 1 ms of timestamp rounding and up to two 128 Hz
  ticks before the stop, with 0.5 units of position and 0.5 units/s of
  velocity uncertainty per axis. Direct position comparison fails on all
  91 Pull indicators. The forward projection fits 86.
* In five Pull cases the last motion already falls beyond the indicator
  7 or 8 ms before the stop. Check the previous sample independently
  wherever both packets precede the indicator and stop, their times and
  packets increase, the velocities agree and the previous sample is at
  most 200 ms old. Of 84 eligible pairs, all 84 support a forward
  projection from the earlier sample. Exactly five also bracket the
  indicator on the closed segment between samples, requiring a single
  fraction for all axes within 0.5 packed units. These five are exactly
  the final-sample misses. Keep the two checks separate. Neither gives
  a collision timestamp.
* Use a pickup that opens and attaches at the proxy movement tick.
  Of 58 pickups, 31 supply this comparison and 27 open earlier. Another
  35 checks use non-origin [proxy snapshot](LEVITATION.md) coordinates.
  Both comparisons allow 0.06 extra units for the spawn coordinates.
* Dividing the packed position by 10 or 100 passes none of the measured
  launch, indicator, simultaneous pickup or snapshot tests.

**Export comparison.** Across 1,073 replays on 29 builds, all 10,754,671
main-stream movement field rows on 98 classes have typed renderings.
Comparing all 13,949 Parquet files with the earlier exports found changes
in 398 main and 24 checkpoint field files. Of the 539,460,185 rows in
those files, only 25,383 main and 132 checkpoint `value_str` cells
changed, all from null to independently verified movement JSON. Other
columns, including raw windows, matched. The manifest comparison
accounts for the change from untyped to decoded counts and excludes
elapsed run time. All 684,075,264 scored blocks passed validation.

### Shared Event validation and typed projections (Rust)

`vrf_container::validate_known_event(&EventChunk, EventValidation)` is now the
one validator: the export writer calls it in `Layout` mode (the layout checks
alone, as before) and `vrfkit::gameplay::native_event` in `Strict` mode (the
same checks plus exact payload size and no trailing bytes). Export output and
counters are unchanged on every pair measured.
`vrfkit::gameplay` gained opt-in typed projections over `FieldRecord` slices
(`damage_events`, `round_result_events`, `team_economy_events`, `kill_events`,
`round_info_events`); see [GAMEPLAY_API.md](GAMEPLAY_API.md#typed-record-projections).

### Derived views

Four streaming JSON extractors join `tools/` (each reading `fields.parquet` in
batches with `wire_bits.iter_selected` and printing every counter including
zeros): `extract_gunfight_state.py` (per-equippable ammo, raw zoom enums and
state-machine transitions with time-aware holder attribution),
`extract_spike_interactions.py` (plant/defuse attempts paired with cancel or
completion, site names and exact coordinates), `extract_map_targeting.py`
(tactical map cursor tracks and single/multi clicks, cross-checking child rows
against raw windows) and `extract_input_events.py` (input-event capture framing
checks, tag-0 sequence tallies and `--include-events`); see
[USAGE.md](USAGE.md#analysis-helpers).

For map targeting, the caster comes from the ability actor. A component's
`Owner` cannot assign the click. A conflicting typed and raw owner leaves
the caster unresolved. When both a multi-click window and its children
supply coordinates, agreement requires the same element indexes and exact
finite doubles, including the sign of zero. A malformed window contributes
to the decode failure count. A missing coordinate stays null.

---

## What's new in this branch

Every item below was measured on all 1,073 corpus replays (29 builds, main and
checkpoint): zero decode errors, zero array errors, truncations, residual bits
or array-leaf errors, and an independent Python reader of the raw windows
agreed value-for-value with every emitted child and typed value. Each route
emits its additive children before the retained raw parent.

### Newly typed fields

| Group | Field | Type | Evidence |
|---|---|---|---|
| many (`bInPersistentData`, checksum 4104327948) | `bInPersistentData` | `Bool` | 4,416,215 rows on 189 groups and all 29 builds, every one exactly 1 bit, values 0/1; checksum reproduces as `bool`. One table entry teaches the checksum; the eight scoped `bInPersistentData` entries are superseded and removed so the type is not a scoped-only identity |
| `/Script/InputTooling.AimToolingSkeletalTargetComponent`, `/Script/InputTooling.AimToolingPointsTargetComponent`, `/Script/Engine.StaticMeshComponent`, `/Script/DynamicVolume.GroundVolumeComponent` | `bShouldBeAttached` | `Bool` | 338,266 rows on 4 groups and all 29 builds, every one exactly 1 bit (all true); checksum 78135473 reproduces as `uint8`, the storage type of a bitfield bool |
| `/Script/ShooterGame.SplineMovementComponent` | `SpeedAlongSpline` | `Float` | 267,110 rows on 15 builds, every one 32 bits, finite 0.0..4500.97; checksum 785397847 reproduces only as `float` |
| `/Script/ShooterGame.ChildDamageSectionComponent` and four checksum siblings (`ChildRegionDamageSectionComponent`, `BasicArmorAttachedDamageSection_C`, two damage-section classes) | `Life` | `Float` | 224,044 rows on 5 groups and 26 builds, every one 32 bits, finite 0.0..99999.0; checksum 962760191 reproduces only as `float` |
| `/Script/ShooterGame.AresAbilitySystemComponent` | `CachedAttributeSet` | `ObjectNetGuid` | 455,121 rows on all 29 builds, 8/16/24 bits, every one an exact IntPacked NetGUID (all even); checksum 3597239476 reproduces as `UAresAttributeSet*` |
| `BombPlayerState` (and Swiftplay's aliased player state) | `AFKDetectionComponent`, `PlayerScoreComponent`, `PlayerMatchStatsComponent` | `ObjectNetGuid` | 210,473 rows each on all 29 builds, 8/16 bits, every one an exact IntPacked NetGUID (all even); each checksum reproduces as its `U*Component*` pointer |

`tools/extract_checksum_types.py` was regenerated against all 1,073 manifests
with the checksums of scoped identities excluded, so a scoped type never
becomes reachable by checksum alone (the scoped invariant test enforces this).
That added 154 checksum mappings from existing table donors, and #105 added 96
more. The conflicting `ReplicatedMovement` checksum remains excluded.
Four additional mappings replace 21 former scoped identities. This leaves
720 checksum mappings and 237 scoped identities, including seven additional
movement classes. The offline checksum fixture reproduces all four promotions.

| Field | Checksum | Wire type | Main rows | Checkpoint rows |
|---|---:|---|---:|---:|
| `RelativeScale3D` | 1992268157 | `VectorNetQuantize` at scale 100 | 1,040,999 | 1,504,464 |
| `CreatedByCharacter` | 2035145197 | `ObjectNetGuid` | 209,869 | 750,851 |
| `LocationOffset` | 111823753 | `VectorNetQuantize` at scale 100 | 27,506 | 0 |
| `RotationOffset` | 1473289183 | `RotationShort` | 23,389 | 0 |

Rust and the independent Python reader consumed every indicated bit window
exactly. The 18 weapon and melee groups contributed 491,261 main and 261,553
checkpoint scales. Removing their `Raw` entries lets the matching checksum
select the type. Missing checksums still leave those scales untyped.

### Structured-array routes

| Array | Members | Column | Admitted |
|---|---|---|---|
| `FocusProjectiles` on every character PC group and `Pawn_Gumshoe_E_PossessableCamera_C` (layouts 45/46 and 47/48) | `FocusProjectiles` | `value_i64` | 11.06-12.09, 13.01, 13.02, 13.04-13.06, 13.08-13.11, china-13.11 (not 12.10, 12.11, 13.00) |
| `SoundTheAlarm.SpottedCharactersOnDeath` on `Swiftplay_EoRCredits_GameState_C_ClassNetCache` | `SpottedCharacter`, `CharacterPosition` | `value_i64`, `value_str` | the builds that declare the function (11.06, 13.01, 13.02, 13.04, 13.05, 13.09, 13.10, china-13.11 carry Swiftplay parents) |
| `ActorListTransitionContext.Actors` | `Actors` (`AActor*`, checksum 4246115841) | `value_i64` | 11.06-12.09, 13.01, 13.02, 13.04-13.06, 13.08-13.11, china-13.11 (layout 0/1 on 11.06, 1/2 on 11.07+) |
| `PlayspaceComponent.AuthPlayspaces` | `AuthPlayspaces` (parent 2, member 3) | `value_i64` | all 29 builds |

- **`FocusProjectiles`** widens from the single `Clay_PC_C` group to every
  character PC group (and the possessable camera pawn): 505,194 parents
  (359,706 main, 145,488 checkpoint), 190,919 children (main only) and 2,365
  spared empty-delta trailers. The 11.06-12.03 layout declares the parent at
  handle 47 and member at 48; 12.04+ uses 45/46. Both must carry checksums
  957945936 and 831657485; every row consumed exactly as one packed NetGUID.
- **Swiftplay `SoundTheAlarm`** adds the Swiftplay game state's ClassNetCache
  block to the existing Bomb route; the parameter group is the Bomb
  `SoundTheAlarm` group. 2,664 parents expand into 3,050 elements and 6,100
  children on the eight builds whose Swiftplay replays carry the function.
- **`ActorListTransitionContext.Actors`** is a single-object-member array of
  `AActor*` references: 1,023,889 parents (639,240 main, 384,649 checkpoint),
  1,037,606 children (628,206 main, 409,400 checkpoint), 5 trailers (all main),
  8/16/24-bit IntPacked values. Its parent checksum 898531397 reproduces as
  `TArray` and its member checksum 4246115841 as `Actors: AActor*`.
- **`PlayspaceComponent.AuthPlayspaces`** is a single-object-member array on
  all 29 builds: 940,823 parents (614,992 main, 325,831 checkpoint) and
  940,823 children, 8/16-bit IntPacked values, zero trailers. The values are
  playspace references (for example `DefaultPlayspace`); the parent checksum
  3019321445 reproduces as `TArray`, the member checksum 2423962200 is exact
  identity only.

### Additional wire readers

The following fields have separate readers. Their source windows stay
in the export. The readers check the source declaration before using
a measured wire shape.

* `MulticastStopContinuousEffect.StopEffectType` has checksum
  2591136279. All 4,509,232 transmitted parameters in the 1,073-recording
  scan contained the two-bit value 1. `extract_continuous_effects.py`
  preserves an omitted parameter separately. One value cannot establish
  the enum labels.
* `BombTeamComponent.241` (hardcoded FName `Team`, checksum 965928656)
  is a byte selecting index 0 or 1. `extract_effect_states.py` compares
  it with the earlier `RedTeam` or `BlueTeam` component and later-build
  team actor and roster evidence. A team index can keep its value while
  the attacking and defending roles change.
* `AimTooling*.TargetID` (checksum 2097128563) is a registration byte.
  `extract_aim_targets.py` preserves it and tests reuse in a circular
  range from 0 through 254. [Compare a whole millisecond](REPLAY_EVIDENCE.md#follow-a-reusable-id)
  before inferring an allocation order from actor NetGUIDs. Skip an
  occupied value until its prior actor has a strictly earlier close
  packet. A wake after dormancy moves the actor to the channel named in
  that wake. Check the close against the last such channel. Keep the
  transmitted ID even when the prediction differs.
  Checkpoints have their own attachment records.
* `AresInventory.SlotModifiers` has [three layouts](INPUT_EVENTS.md#slot-modifiers-across-three-layouts).
  The early form points to components. The two inline forms carry
  `TargetSlot` and `AddedCompatibility` bytes at different handles.
  `extract_slot_modifiers.py` checks both sides of the slot references.

#### Checking PlayerState account identity

`UniqueId` at handle 20 has the `FUniqueNetIdRepl` checksum 1496955607.
The measured form occupies 408 bits. Read byte `0xf8`, then two
positive-length NUL-terminated narrow FStrings, `Riot` and a lowercase
hyphenated account UUID. Require exact consumption. The reader accepts
this form only. Do not publish the returned string.

Use `tools/check_unique_ids.py --export-dir <checkpoint-export>` for
a counts-only comparison. Check the separate 328-bit `Subject` on the
same actor and class within the same stream and checkpoint index. Each
index needs a single nonempty text ID, though two indices can have the
same ID. Then check the manifest's player entry. A listed player without a verified main
ID fails the check. All 10,673 main and 199,834 checkpoint
IDs matched the separate Rust and Python readings and passed their
identity checks. This includes two main and 32 snapshot observations
of `BaseObserverPlayerState` on 13.04. The checker also compares the
compact JSON in `value_str` when present. An observer's subject must agree
with its own field and be absent from the player roster. The
[Rust API](RUST_API.md#additions-after-090) redacts debug formatting.

### Raw arrays with separate readers

* `DamageableComponent:MulticastNotifyDamage_{Point,Base}.AssistsList`
  (checksum 785905880) is a `TArray`. The [combat report](REPLAY_EVIDENCE.md)
  and the [Rust reader](RUST_API.md#additions-after-090) distinguish
  `AssistingEquippableClass` from `AssistingEquippable` and retain omitted
  fields. Each entry also has a five-bit `AssistType` and an IntPacked
  `Assister`. The measured `AssistTag` windows are 16 or 24 bits.
* `ForceModuleManagerComponent:NetMulticastEnforceEndOfLifeCleanup.ModulesCleanedUpByServer`
  (checksum 3644336026) is a `TArray`. The [force report](USAGE.md#following-state-changes)
  reads `HandleNumber` (checksum 1457545067, 32 bits) and `ModuleType`
  (checksum 2697682273, three bits).
* `AllPlayersObfuscatedPlayerInformation` (checksum 1349268968) has
  four parent handles. `BaseJanusPlayerState` uses 26 or 29,
  `BaseReplayPlayerState` uses 29 and `OwnerExclusivePlayerInfo` uses
  50 or 47. One `BaseObserverPlayerState` checkpoint also uses 29.
  The [Rust reader](RUST_API.md#additions-after-090) and
  `tools/connection_windows.py` read the original array, including its
  capacity, changed indices and omitted members. Offsets 1, 2 and 3
  hold a 408-bit subject, a one-bit AFK flag and a three-bit status.
  Only the owner route at parent 47 also has expanded export rows.
  The usual upper bounds are five owner slots and ten player-state
  slots. Four replays on 13.02 and 13.05 have eleven distinct players.
  Two on 13.04 include a separate observer. Verify these identities
  before accepting the extra slot. Keep all account values private.
  [Compare the copies](CONNECTIONS.md) by owner and team before
  using a connection code or AFK observation. The [per-player report](CONNECTIONS.md#reconstruct-changes-without-checkpoints)
  preserves all conflicting copies and explicit member origins. Its
  main-stream predictions matched 108,009 base and 199,800 owner
  observations at checkpoint times. The accompanying
  [controller report](CONNECTIONS.md#compare-controller-assignments)
  preserves each player owner write, its previous reference and
  all views at the same millisecond.

### Round 2 data typing

Measured on all 1,073 corpus replays (29 builds, main and checkpoint;
1,887,601,857 field rows): every export passed the full manifest counter set
with zero decode, array, truncation, residual-bit and array-leaf errors, and an
independent Python reader of the raw windows agreed value-for-value with every
exported typed value of the new identities: 13,706,052 rows across the 95
checksum-typed identities, 2,247,688 `UniqueId`/`SubjectUniqueId` rows, and
503,900 route children, with 0 untyped, 0 mismatches and 0 decode failures.

**New `UniqueNetIdRepl` type.** `BombPlayerState.UniqueId` (checksum
1496955607) and
`OwnerExclusivePlayerInfo.AllPlayersObfuscatedPlayerInformation[].SubjectUniqueId`
(route handle 48, checksum 436080552) are 408-bit `FUniqueNetIdRepl` windows:
one u8 prefix byte, then two FStrings (type and id). On all 1,073 replays every
row is exactly 408 bits: 210,507 `UniqueId` rows on all 29 builds and
2,037,181 `SubjectUniqueId` child rows on 19 builds (12.04-13.11 and
china-13.11); the prefix is always 248, the type `Riot`, and the id a UUID. On
the 77-replay 29-build sample all 96,657 decoded rows matched a manifest
subject (0 mismatches). `value_str` is compact JSON with no spaces:
`{"prefix":248,"type":"Riot","id":"<uuid>"}`. The id is an account UUID, not
a display name or Riot ID. `tools/extract_unique_ids.py` independently decodes
the raw window and cross-checks the typed JSON and manifest subjects.

**New structured-array routes.**

| Array | Members | Column | Admitted |
|---|---|---|---|
| `AimToolingPointsTargetComponent.AttachChildren` (parent 4 / member 5, checksums 810359350 / 204961225) | `AttachChildren` (packed NetGUID) | `value_i64` | 11.06-12.09, 13.01, 13.02, 13.04-13.06, 13.08-13.11, china-13.11 (26 builds; 12.10, 12.11 and 13.00 fixtures declare no such parent update) |
| `AttachmentDataAssets` on equippable groups (parent/member 18/19 on 11.06-11.08, 19/20 on 11.09+; checksums 1096870928 / 412140949) | `AttachmentDataAssets` (packed NetGUID) | `value_i64` | the same 26 builds |

- **`AttachChildren`**: 134,599 children on the 26 builds, every one an exact
  IntPacked NetGUID and agreeing with the independent decoder; 0 empty-delta
  trailers and 0 declaration refusals in the full sweep, and the manifest route
  counter equals the emitted child rows.
- **`AttachmentDataAssets`**: 369,301 children on the 26 builds, every one an
  exact IntPacked NetGUID and agreeing with the independent decoder; 0 trailers
  and 0 declaration refusals, and the manifest counter equals the child rows.

**New component remaps.** Each pair is RepLayout-only and the target class is
declared in every replay carrying the bare instance on the 29-build sample:

| Instance | Target class | Evidence |
|---|---|---|
| `DashStateMachine` | `/Script/ShooterGame.EquippableStateMachineComponent` | 14 builds: handles 2 (`CurrentState`, 8/16/24 bits) and 4 (`AuthStartWorldTime`, 32 bits) |
| `SlowRoundStateMachine` | `/Script/ShooterGame.EquippableStateMachineComponent` | 13 builds: handles 2 (8/16/24), 3 (`TransitionContext`, 8/16/24), 4 (32) |
| `ReclaimStateMachine` | `/Script/ShooterGame.EquippableStateMachineComponent` | 7 builds: handles 2 (8/16/24), 3 (8/16/24), 4 (32) |
| `EquippableStateMachine_FireLaser` | `/Script/ShooterGame.EquippableStateMachineComponent` | 9 builds: handles 2 (8/16/24), 3 (8/16/24), 4 (32) |
| `EquipmentChargeComp` | `/Script/ShooterGame.EquipmentChargeComponent` | 5 builds: handles 2, 5 and 7 all 32 bits (`AuthResourceAmount`, `ChargesBoughtThisRound`, `TotalChargesAllowedToPurchaseThisRound`) |

`check_component_remaps.py` on the 29-build sample reads 55 ok, 4 absent and 0
broken (the five new pairs included in the 55); the full sweep found 0 rows
left under the five bare groups and 0 target rows without a field name.

**New checksum-typed fields.** 93 new checksum donors plus `AttachComponent`
(checksum 924082277), `CosmeticRandomSeed` (2863861815) and `UniqueId`
(1496955607) teach `checksum_table.rs` 96 new mappings (620 -> 716); the nine
superseded scoped entries for `AttachComponent` and `CosmeticRandomSeed` were
removed (260 -> 251 scoped identities before the seven movement additions). Every row below was independently
decoded from `raw_bits` on all 1,073 replays; Rows is main plus checkpoint,
Builds is the number of corpus builds declaring the identity.

| Field | Type | Checksum | Rows | Builds |
|---|---|---:|---:|---:|
| `AttachComponent` | `ObjectNetGuid` | 924082277 | 3,337,764 | 29 |
| `CosmeticRandomSeed` | `Int32` | 2863861815 | 2,308,049 | 29 |
| `RandomSeed` | `Int32` | 421145256 | 1,466,120 | 29 |
| `ToAllies` | `Bool` | 1572189330 | 1,356,626 | 29 |
| `ToSelf` | `Bool` | 733345932 | 1,196,134 | 29 |
| `MustBeInRangeToStart` | `Double` | 1715502639 | 509,116 | 27 |
| `ToEnemies` | `Bool` | 58381699 | 439,054 | 29 |
| `Must Be in Range to Start` | `Double` | 1691631813 | 269,725 | 26 |
| `InitialDelay` | `Double` | 591136853 | 210,823 | 10 |
| `UniqueId` | `UniqueNetIdRepl` | 1496955607 | 210,507 | 29 |
| `ShooterCharacter` | `ObjectNetGuid` | 3160740819 | 191,234 | 29 |
| `PlayspaceComponent` | `ObjectNetGuid` | 1862267368 | 191,191 | 29 |
| `AssignedTeamState` | `ObjectNetGuid` | 2746033454 | 157,624 | 9 |
| `RandomInt` | `Int32` | 1312762680 | 152,709 | 25 |
| `LastKnownDamageOwner` | `ObjectNetGuid` | 205313645 | 148,845 | 26 |
| `CallingCharacter` | `ObjectNetGuid` | 2073560626 | 147,945 | 26 |
| `ComponentReference` | `ObjectNetGuid` | 452474960 | 129,782 | 10 |
| `TimeDilation` | `Float` | 2589039588 | 86,563 | 29 |
| `InControlRotation` | `RotationShort` | 740084253 | 76,388 | 26 |
| `OriginalPawn` | `ObjectNetGuid` | 3611687831 | 76,388 | 26 |
| `PossessingController` | `ObjectNetGuid` | 631909918 | 76,388 | 26 |
| `ServerPosition` | `Float` | 4166588428 | 67,711 | 15 |
| `bShouldPerformanceInstabilityTrackingBeEnabled` | `Bool` | 2431377823 | 60,909 | 29 |
| `WaitsOnAnnouncer` | `Bool` | 277614815 | 56,336 | 29 |
| `bStealthIsActive` | `Bool` | 2156076087 | 44,880 | 22 |
| `ProjectileGravityScale` | `Float` | 1122087800 | 40,007 | 26 |
| `ClearPossessingController` | `Bool` | 546531464 | 37,890 | 26 |
| `NewBombHolder` | `ObjectNetGuid` | 143321527 | 37,680 | 26 |
| `NewCharacter` | `ObjectNetGuid` | 1059266951 | 37,680 | 26 |
| `OldBombHolder` | `ObjectNetGuid` | 2540096549 | 37,366 | 26 |
| `QueueTimeout` | `Double` | 2140361407 | 37,132 | 29 |
| `TeamExclusiveTeamInfo` | `ObjectNetGuid` | 2223100799 | 31,506 | 9 |
| `bIsUsable` | `Bool` | 953593237 | 30,216 | 13 |
| `Icon` | `ObjectNetGuid` | 1854721878 | 30,167 | 26 |
| `bReplicates` | `Bool` | 1099658017 | 28,259 | 23 |
| `ProjectileHasBeenDestroyed` | `Bool` | 3803359993 | 25,258 | 18 |
| `bCanBeConcealed` | `Bool` | 3316077419 | 23,863 | 19 |
| `TeamState` | `ObjectNetGuid` | 3819052822 | 22,990 | 8 |
| `RuntimeRadius` | `Float` | 3152283665 | 21,205 | 9 |
| `WorldGravityZ` | `Float` | 1726438979 | 21,082 | 29 |
| `bBotDesiredCharactersReady` | `Bool` | 3681717420 | 21,082 | 29 |
| `bMegapacketApplied` | `Bool` | 3049098969 | 21,082 | 29 |
| `bReplicatedHasBegunPlay` | `Bool` | 2622764780 | 21,082 | 29 |
| `bCurrentWasDropped` | `Bool` | 2730324422 | 19,637 | 26 |
| `ElapsedTime` | `Int32` | 1053591435 | 19,116 | 10 |
| `NewPoint` | `VectorDouble` | 2909398189 | 17,990 | 18 |
| `NewNetExpireTime` | `Float` | 1476346269 | 17,922 | 29 |
| `Planter` | `ObjectNetGuid` | 3204108415 | 17,850 | 26 |
| `Votes` | `Int32` | 3299783730 | 17,600 | 28 |
| `Inventory` | `ObjectNetGuid` | 1959830 | 16,796 | 10 |
| `bHidden` | `Bool` | 4123802426 | 16,105 | 26 |
| `Pulsate` | `Bool` | 3211685722 | 14,790 | 25 |
| `Defuser` | `ObjectNetGuid` | 1324040165 | 12,681 | 25 |
| `StartOfRoundMoneyCache` | `Int32` | 2290153656 | 11,939 | 10 |
| `OldCarrier` | `ObjectNetGuid` | 3650253119 | 11,656 | 26 |
| `StartOfRoundLoadoutValueCache` | `Int32` | 3549149446 | 11,355 | 10 |
| `SpawnedActor` | `ObjectNetGuid` | 944466432 | 11,102 | 24 |
| `VotesNeeded` | `Int32` | 636732861 | 10,941 | 28 |
| `bValidActor` | `Bool` | 1422349623 | 10,191 | 24 |
| `TotalTimeForCurrentState` | `Float` | 2140525032 | 10,123 | 28 |
| `DaggersRemaining` | `Int32` | 4033540970 | 9,892 | 25 |
| `SubscribedToComponent` | `ObjectNetGuid` | 3385325008 | 9,505 | 14 |
| `ContextActor` | `ObjectNetGuid` | 2032464971 | 9,160 | 26 |
| `MaxFlashDuration` | `Double` | 3938467084 | 8,485 | 18 |
| `bShouldUseMeshMaterialManager` | `Bool` | 962048367 | 8,398 | 10 |
| `bIsRecording` | `Bool` | 281549743 | 7,595 | 14 |
| `PlayerMovingInSlowField` | `Bool` | 2424469202 | 7,062 | 23 |
| `HitCharacter` | `ObjectNetGuid` | 2752856521 | 6,287 | 24 |
| `bAllowCorpseMovement` | `Bool` | 4078173117 | 6,240 | 14 |
| `DamageCauser` | `ObjectNetGuid` | 60302591 | 6,148 | 14 |
| `AbilitySystem` | `ObjectNetGuid` | 770468446 | 5,914 | 26 |
| `CurrentlyAttachedActor` | `ObjectNetGuid` | 181589433 | 5,697 | 22 |
| `Is Placed In World` | `Bool` | 2433885202 | 5,534 | 11 |
| `IsOwnerAlive` | `Bool` | 3186661938 | 5,318 | 11 |
| `RewindEndPointLocation` | `VectorDouble` | 2110657263 | 5,035 | 14 |
| `bWasBackstab` | `Bool` | 1816745053 | 4,918 | 26 |
| `bAlwaysFastEquipNormalSpeed` | `Bool` | 2087295095 | 4,902 | 14 |
| `bIsRewinding` | `Bool` | 689322255 | 4,539 | 14 |
| `SpawnedTargetingForm` | `ObjectNetGuid` | 3647856333 | 4,084 | 11 |
| `KilledActor` | `ObjectNetGuid` | 883078002 | 3,981 | 26 |
| `CheckpointNumber` | `Int32` | 4019761052 | 3,872 | 25 |
| `Progress` | `Double` | 1974666688 | 3,872 | 25 |
| `Position` | `VectorDouble` | 3030909687 | 3,695 | 20 |
| `RegenPool` | `Double` | 3985044800 | 3,403 | 25 |
| `RewindPathSplineLength` | `Double` | 4122439715 | 3,360 | 14 |
| `TrackedActor` | `ObjectNetGuid` | 3754994936 | 3,240 | 18 |
| `bHasTrackedSubobjects` | `Bool` | 2038623359 | 3,150 | 1 |
| `NewValue` | `Float` | 2895311715 | 2,958 | 26 |
| `OldValue` | `Float` | 190841973 | 2,956 | 26 |
| `UsingAltAnims` | `Bool` | 1985392790 | 2,856 | 13 |
| `DEPRECATED_CooldownSeconds` | `Double` | 948235221 | 2,790 | 6 |
| `Time to Expand` | `Double` | 1277509774 | 2,713 | 17 |
| `FlashTrap` | `ObjectNetGuid` | 108597674 | 2,269 | 11 |
| `OptionalID` | `Int32` | 1794649802 | 2,150 | 18 |
| `ChargePercent` | `Double` | 1228278361 | 1,379 | 17 |
| `Turret` | `ObjectNetGuid` | 3052165368 | 1,050 | 7 |

## Player identity

| Data | Source | Status |
|---|---|---|
| Account UUID (subject) | `manifest.players.subject` / `BombPlayerState.Subject` | ✅ |
| Character NetGUID | `manifest.players.character_net_guid` (the last body) and `character_net_guids` (every body, in write order) / `SpawnedCharacter` | ✅ joins movement 10/10 on 71 of 71 replays |
| Agent (characterId) | `manifest` game_specific_data.playerLoadouts | ✅ |
| Agent GUID, replicated | `BombPlayerState` / Swiftplay player state `A`, `B`, `C`, `D` (checksums 988169428, 943211507, 965590766, 1032080829) | ✅ four `UInt32` words of one FGuid, non-negative in `value_i64`, main and checkpoint. Formatted `%08x-%04x-%04x-%04x-%04x%08x` from (A, B>>16, B&0xffff, C>>16, C&0xffff, D), they equalled the header `characterId` on all 4,112 comparable sets in a 30-replay check (0 mismatches; the sampled 11.06-11.09 replay headers carry no loadouts). Names stay `A`..`D` on the wire; the byte-shaped `B` fields are separate properties |
| Two players on the same agent | disambiguated by `subject` (characterId alone can't) | ✅ |
| Display name / Riot ID | — | ❌ not established by the available evidence |
| `ProfileName` | PlayerState replicated FString | ✅ exact string decoded; its purpose is not established as a display name or Riot ID |
| `BombPlayerState.UniqueId`, `OwnerExclusivePlayerInfo.AllPlayersObfuscatedPlayerInformation[].SubjectUniqueId` | `FUniqueNetIdRepl` (checksum 1496955607 for `UniqueId`) | ✅ 408-bit window: one u8 prefix byte, then two FStrings (type and id); `value_str` compact JSON `{"prefix":248,"type":"Riot","id":"<uuid>"}`; decoded id equals `manifest.players.subject` (10/10 on a 13.11 export; 14,356 `UniqueId` rows across 28 builds main+checkpoint and 82,001 `SubjectUniqueId` rows across 19 builds). An account UUID, not a display name |

`SpawnedCharacter` is replicated again as 0 when a player disconnects, so the
rule is **last non-zero write wins** -- 0 is not a NetGUID. Last-write-wins lost
9 players across 5 replays with nothing looking wrong (64 of 69 replays joined
all ten, the worst 7); with the rule, 71 of 71 do.

**A reconnect gives a player a second pawn**, and `character_net_guids` keeps
both: on 39c2bb2c (13.05) PlayerState 256 writes `SpawnedCharacter` 1510, then
0, then 45530, and pawn 1510 carries 1,854 effect records. The analysis tools
take player bodies from that history through `tools/player_identity.py`. Over
the 1,018-export audit corpus, 10,426 `SpawnedCharacter` rows name 10,250 pawns,
each by exactly one PlayerState, and every named pawn's own `PlayerState` names
the PlayerState that spawned it. A pawn's `PlayerState` alone is not a body
criterion: 1,236 pawns carry a player's PlayerState without being a
`SpawnedCharacter` value, every one Astra's `Rift_TargetingForm_PC_C`.

## Economy

| Data | Source | Status |
|---|---|---|
| Current credits | `fields` `MoneyManagementComponent.Money` | ✅ Int32 |
| Start-of-round credits | `MoneyManagementComponent.StartOfRoundMoney` | ✅ Use the latest component write. `OwnerExclusivePlayerInfo.RoundInfos[*].StartOfRoundMoney` was populated on 11.06–12.03 and always zero on 12.04–13.11. |
| Total granted | `TotalMoneyGranted` | ✅ |
| Team loadout value | `BaseTeamState.LoadoutValue` / `AverageLoadoutValue` | ✅ |
| Per-round balance change | Compare `MoneyManagementComponent.Money` across the round, excluding the `switchTeams` reset | ◐ Grant, reward, refund and purchase writes must be distinguished to measure spend. `RoundInfos.EndOfRoundMoney` can include the reset. |
| K / D / A | `BasicCombatStatsComponent.Aggregate*` | ✅ Int32 cumulative counters |
| ACS (combat score) | `PlayerScoreComponent.Score / rounds` | ✅ Int32 cumulative score |

For `extract_economy.py`, a child-only `RoundInfos` window needs a unique,
canonical index and member. When the raw array is present too, it must
decode exactly and agree with every child. An unreadable raw-only update
is counted and skipped. `RoundInfos actors without a player` counts a
distinct actor once if any of its elements lacks a unique current owner.
Purchase fields may arrive in separate packets. Their component and
repeated values must agree, as must non-null registry paths for an item.
Missing packet IDs cannot establish an overtime reset.

## Purchase and inventory observations

| Data | Source | Status |
|---|---|---|
| Reported item | `PurchasedItemComponent.Purchaseable` → `net_guids.path` / `equippable_table.py` | ◐ replicated item state; repeated rows do not establish separate purchases |
| Who bought it | `PurchasedItemComponent.PurchasingPlayerState` → `manifest.players.subject` | ✅ |
| Observation time | `fields.time_ms` of the state update | ✅ replication time, not a guaranteed transaction timestamp |
| Which round | `time_ms` vs `events.roundStarted` | ◐ derivable |
| Cost | Temporally matched credit changes and item evidence | ◐ ambiguous grants/refunds and unmatched candidates must remain explicit |
| Source (buy/ability/etc.) | `PurchasableTransactionSource` | ◐ partial (some rows) |
| Inventory slot → item | `ItemSlot.Contents`, `AresInventory.ItemSlots` (`ObjectNetGuid` since 0.9.0) | ✅ single item. [Slot histories](INPUT_EVENTS.md#slots-and-item-references) also follow sparse multi-item writes outside Parquet |
| Charges purchasable this round | `EquipmentChargeComponent.TotalChargesAllowedToPurchaseThisRound` | ✅ |
| Inventory correction counters | `AresInventory.CorrectionIndex` / `LastSeenClientCorrectionIndex` | ✅ Int32; strictly increasing per inventory, `LastSeen` always below `Correction`. What they count is inferred from the names only |

Join `Purchaseable` to `net_guids`, `PurchasingPlayerState` to player identity,
and update time to the latest preceding round boundary. Fields arrive as
separate updates: assemble component state and distinguish initialization or
round-start re-emission from a new item transition. A complete purchase ledger
requires corroborating credit changes; state rows alone are not that ledger.
Not every credit decrease is a spend: the side switch at half time and in
overtime resets credits, and that reset replicates as an ordinary `Money`
write 7-10 ms after `switchTeams`, before any buy phase opens.
`extract_match_observations.py` keeps those decreases (5,616 in the 1,018-export
corpus) out of its purchase evidence.

## Combat — kills & deaths

| Data | Source | Status |
|---|---|---|
| K / D / A | `fields` CombatReport nested array | ✅ multiset-identical (on 13.01 -- see below) |
| Kill log (killer/killed NetGUID) | `events.characterDeath` word0/word1 + `MulticastNotifyKilledEnemy` RPC | ✅ 132/132 on 13.01; 9,677/9,677 over 71 replays on 13.02 by the same two-source join; Event structural overlay exact on 109,126/109,126 chunks across 527 replays |
| Multikill level | `MulticastNotifyKilledEnemy.MultikillLevel` | ✅ single/double/triple/quad |
| Kill timeline | `events.characterDeath` time_ms | ✅ |

Across all 1,073 exports on 29 builds, the payload reader checked
216,973 event chunks against their group, tag, enum, word count and
clock. Every row agreed. The totals were 147,945 character deaths,
31,016 ultimate events, 19,998 round starts, 1,243 team switches,
12,146 plants, 3,490 defuses and 1,135 explosions. A character-death
event alone does not establish a player kill. The
[event layout](USAGE.md#eventsparquet) and a matched fatal player-body
call provide separate evidence.

Deaths count every `bDied`. A player can die again after a revival.
Use [the life report](LIVES.md#identify-a-resurrection) to compare
the current body, the reset and resurrection calls, the combat report
and the caster's ultimate marker. The 2,789 matched revivals include
20 at report index 2. An index-1 report also occurred with a null
resurrector. A report index alone cannot identify a revival.

For a direct-body hit, follow `life.preceding_reset` in `damage.ndjson`.
Both life numbers matched the count of previous resets on that body on
all 595,626 hits. Temporary deaths have [their own evidence](LIVES.md#separate-temporary-deaths-from-kills).
Keep them separate from `characterDeath` records.

## Combat — damage

| Data | Source | Status |
|---|---|---|
| Damage dealt / received | CombatReport `DamageDealt` / `DamageReceived` | ✅ |
| Regional damage (head/body/leg) | `Interactions[].Regions[].Hits/Damage` | ✅ multiset-identical (on 13.01) |
| Wallbang | `bIsWallPen` | ✅ |
| Damage icon reference | CombatReport `DealtInteractions[].DamageIcon` / `ReceivedInteractions[].DamageIcon` | ✅ packed NetGUID on 13.10; 84,867 observed main/checkpoint values resolve to texture paths. The icon is not established as weapon identity or player credit |
| Damage source (weapon, location, bone) | `MulticastNotifyDamage` (EquippableUsed, ImpactLocation, ImpactBone) | ✅ |
| One row per damage invocation | `tools/extract_damage_events.py` -> `damage_events.parquet` | ✅ derived view |
| Finisher effect on a kill | `MulticastNotifyDamage_{Point,Base}.DeathMontageEffectOverride` → `net_guids.path` | ✅ ObjectNetGuid; 0 (the null reference) except on some kills, where it names an `FXC_*_C` finisher effect class |
| Death-montage context | `MulticastNotifyDamage_{Point,Base}.DeathMontageEffectOverrideContext` → `actors.parquet` (a dynamic actor: `net_guids` has no path for it) | ✅ ObjectNetGuid; 0 (the null reference) except on kills, where it is a player-character pawn open at the event. Not established as the killer or the victim |
| ADR | derived from CombatReport | ◐ +0.1–0.2 vs trackers (wire damage is fractional; not a bug) |
| Health / armour / overheal, absolute | `DamageableComponent` RPCs → `LifeChangeEvents[]` / `LifeChangeBySection[]` | ✅ typed section updates; actor/section timelines require joins, see below |
| Heal / overheal-decay source references | `MulticastNotifyHeal` `HealCauser`, `EventInstigator`, `EventInstigatorPawn`; `MulticastNotifyOverhealDecay` `DecayCauser`, `EventInstigator`, `EventInstigatorPawn` | ✅ `ObjectNetGuid` by exact group/name/checksum. `EventInstigator` is the instigator's PlayerController: it never joins to `actors.parquet` (join through the pawn's `Controller`/`Owner`), and that is expected, not a decode fault. `DecayCauser` = 0 means no causer. No heal credit is implied |

On global 13.10 and 13.11, `MulticastReceivePlayerTemporaryDeathEvent_Point`
also emits the four `LifeChangeEvents[]` members while retaining the raw
parent. On 13.10 the measured route has five calls in four replays, with
60 member leaves. On 13.11, 28 arrays in 11 replays yielded 336 checked values.
Base, Downed and other builds keep their previous raw-array behavior.
`DamageIconOverride` is a separate wire name, typed `Byte` since 0.9.0
([newly typed fields](#newly-typed-fields)).

**The "multiset-identical" figures compare against an independent parser on
build 13.01 or earlier.** A result from that fixture does not establish
agreement on a newer build.

### Health is absolute, not a subtraction

The `DamageableComponent` RPCs carry an array whose elements hold
`ChangedComponent` (which damage section), `LifeResult` (**the absolute value
after the change**), `DeltaLife`, and `bAliveAfterChange`. Nothing has to be
accumulated to read a reported section result. The parent array remains in
`raw_bits`, and its decoded members are emitted as typed child rows. The array
uses ordinary RepLayout dynamic-array framing; its inner handles come from
the corresponding parameter-group declaration.

`vrfkit export` emits one typed row per member beside the parent blob row,
named `<Function>.LifeChangeEvents[i].LifeResult` and so on. The amount
relation is route-dependent: damage compares the negative delta sum, healing
and decay the positive sum.

Two things to know before joining on them. The local handles differ per RPC --
the same four members sit at 10-13, 1-4 or 2-5 depending on which function
carries them -- and `MulticastNotifyHeal` and `MulticastNotifyOverhealDecay`
name their array `LifeChangeBySection`, not `LifeChangeEvents`. A filter on the
array's name alone silently drops more than half the calls.

Three tools build on these rows, each keeping raw evidence and unresolved
references visible ([SECTION_OBSERVATIONS.md](SECTION_OBSERVATIONS.md)):
`tools/extract_section_observations.py` (all five routes, parentless amounts
and checkpoint rows), `tools/extract_healing_observations.py` (serialized heal
amounts, not effective HP) and `tools/section_timeline.py` (exact
predecessors, time- and packet-ordered comparisons, ordering/lifetime gaps).
None establishes a game life, player credit or a continuous health timeline,
and the historical measurements below do not replace their raw validation.

Verified over 69 replays on build 13.02: 377,487 elements, zero parse errors,
zero residual bits, and every observed element carrying exactly four members
in that measurement. Corroborated against separate decode
paths -- the historical report recorded scalar agreement on 230,855 of 230,855
and alive-flag agreement on 61,045 of 61,045. The scalar relation requires the
damage sign correction above. It also requires an explicit accumulation rule:
f64 accumulation rounded once and iterative f32 addition can disagree. These
historical totals are not a fresh whole-corpus transition verification.

Three observations from that historical 69-replay comparison:

- **The alive flag needs separate death-event corroboration.** Deduplicated
  per `(victim, RespawnNumber)`, a false flag matched `events.characterDeath`
  9,362/9,362 across all 69 replays; a zero-value rule missed on two, because a
  character really can sit at exactly 0 health and be alive (65 cases, all
  KAY-O). The flag is also re-reported after death, hence the RespawnNumber
  dedup. This historical join does not authorize substituting RPC
  `RespawnNumber` for `VictimRespawnNumber`; the two differ in current data.
- **Armour is `AttachedDamageSection`, not `ShieldDamageSection`.** The latter
  is an empty shell -- 67,316 elements, every `LifeResult` 0. The real armour
  section's outer is a `HeavyArmorItem_C` / `LightArmorItem_C` /
  `PlasmaArmorItem_C`, and its maximum reads 50.00 / 25.00 / 25.00, which is the
  game's own numbers and an outside confirmation that the f32 decode is right.
  Armour absorbs 2:1 against health on 12,747 of 12,747 hits where it survived.
  The section's own replicated properties (`bAlive`, `LastKnownDamageOwner`,
  and `Life` in checkpoints) are exported under its Blueprint class
  `BasicArmorAttachedDamageSection_C` -- or, in replays that also carry
  Phoenix's `PreventDeathDamageSection`, under the native
  `AttachedDamageSectionComponent`; see "The armour section" below.
- **`MulticastNotifyOverhealDecay` sends `DeltaLife` positive while life goes
  down.** Its magnitude matches `DecayApplied` 33,181/33,181, and the running
  chain only closes if the sign is flipped. `life += DeltaLife` runs overheal
  backwards.

The historical round-start comparison found `LifeResult - DeltaLife == 100` on the first health
event of 10,981 of 10,996 lives. The 15 exceptions all read 200 and are all
Phoenix -- Run It Back, not a decode fault. On the reset broadcast
(`MulticastSectionLifeChange`) the `LifeResult` is trustworthy and the
`DeltaLife` is not an established edge delta. Preserve both reported values,
but do not use reset DeltaLife as an accumulated change or fill unknown starts
with 100.

## Abilities

| Data | Source | Status |
|---|---|---|
| Ultimate cast corroboration | `events.characterUltimateUsed` (word0 resolves to a character on 15,699/15,768 rows) | ◐ do not count Event rows as casts: they outnumber `UltimateActive` False→True transitions by 51.5%; use the transition as authority and Event only as a ±100 ms cross-check |
| Cooldown / start time | `Comp_Ability_CooldownComponent` | ✅ Double |
| Ability cast observations | `Comp_AbilityStatisticsReplicator.AbilityCastsThisRound[]` — `Player` (subject UUID), `Slot`, `Round`, `RoundPhase`, `CastTime`, `CastLocation` | ✅ cast records repeated in array snapshots; deduplicate by cast identity before counting. In the reference sample, `Player` matches a manifest subject 352/352. |
| Ability state stream | `AbilitiesAndBuffsComponent._cnc_h1` and `AresAbilitySystemComponent.__vrfkit_chained_cnc_h1__` | ◐ `extract_gameplay_effects.py` reads all [seven route and stream combinations](GAS_AND_PATCHVOLUME_INVESTIGATION.md#finding-the-right-window). The 4,733,600 windows include 4,106,844 changed items and 1,347,127 explicit deletions. See the report for the roles of whole payloads and tails |
| GAS owner / avatar / attribute sets | `AresAbilitySystemComponent` (OwnerActor, AvatarActor, SpawnedAttributes, CachedAttributeSet) | ◐ Component remap exposes these names. OwnerActor/AvatarActor are typed `ObjectNetGuid` since 0.9.0, but all 629,578 measured packed values equal the enclosing actor GUID, so they are not a separately established player owner; `SpawnedAttributes` is a measured array route ([0.9.0](#structured-array-routes)); `CachedAttributeSet` is typed `ObjectNetGuid` (455,121 rows, all 29 builds; [What's new in this branch](#whats-new-in-this-branch)). See [the reference audit](GAS_AND_PATCHVOLUME_INVESTIGATION.md). |
| Status effects on a player (nearsight / slow / detain / ...) | `EffectManagerComponent:MulticastPlayContinuousEffect` + `MulticastStopContinuousEffect`, on the **affected** player's actor | ✅ named, with start and end — see below |
| Active effects on a component | `EffectManagerComponent.ServerActiveEffects[i]` children (`FloatValues`, `ObjectValues`, `VectorValues`) | ✅ `FloatValues` / `ObjectValues` carry the effect decoder's JSON in `value_str`, raw bits kept; `extract_effect_states.py` reads the raw `VectorValues` within their parent, including the observed sparse checkpoint form |
| Active gameplay effects (GAS array) | `AresAbilitySystemComponent_ClassNetCache.ActiveGameplayEffects` | ◐ 34,430 named main-stream parents contain [FastArray bodies](GAS_AND_PATCHVOLUME_INVESTIGATION.md#body-grammar). Read the full parent for definition, start time, attribute and modifier values and effect context. Item IDs are local to the component |
| GAS attribute values | `AresAttributeSet.{BaseValue,CurrentValue}` per handle | ◐ **checkpoints only.** The live stream sends each attribute once when the channel opens and never updates it; `CurrentValue` does move (Reyna's ultimate puts handles at 1.1/0.9) but only checkpoint snapshots show it, and those are written at round transitions, so transient debuffs are gone by then |
| Persistent effect position (smoke/wall/molly/slow/trap) | `actors.parquet` class_path + spawn xyz | ✅ every spawned effect actor |
| Ground-area volume footprint (molotov, slow, net and wire patches; one circular `X` patch) | GroundVolumeComponent `FragmentInfo` cells, raw in `fields.parquet` (`PatchVolume` and the declared class) | ◐ [The ground reader](GROUND_VOLUMES.md) decodes 37,811 windows and 357,024 cell writes across 1,073 exports. [Patch geometry and effects](PATCH_GEOMETRY.md) resolve 80,093 prefix writes, same-delta replacements, point travel and direct damage or gameplay effect causers. A false cell bit does not rule out observed damage. |
| Thorne slow fields and early Pandemic circular patches | `NetMulticastUpdateNodeGrid` and `CallPlayerMovingInSlowField`, plus `MulticastPlayOneShotEffect` on recipients | [Cellular patches](CELLULAR_PATCHES.md) reads bounds, heights, quantized normals, distances and numeric states. It links slow-field footsteps to explicit patch and recipient NetGUIDs, including summoned pawns. |
| Persistent effect lifetime | `actors.time_ms` paired across `event` `open`/`close` (non-fuel; a `dormant` event does not end the instance); `CurrentFuelLevel`+`WallActivated` (Viper) | ✅ |
| Smoke live position | `ReplicatedMovement.location` (world units, [per-class level](#replicatedmovementlocation-is-world-units-at-a-per-class-level)) / `MulticastAddSmokeScreenPoint.Translation` | ✅ as a track: `extract_active_effects.py --tracks` |
| Raze ability items (owner, persistence, attachment, seed) | `Ability_Clay_{4,E,Q,X}_*`: `CreatedByCharacter`, `bInPersistentData`, `AttachComponent`, `RelativeScale3D`, `CosmeticRandomSeed` | ✅ exact group/name/checksum; `CreatedByCharacter` resolves to the `Clay_PC_C` actor on every non-null main row. `bInPersistentData` is now typed globally by checksum 4104327948 (`Bool`, 189 groups; see [What's new in this branch](#whats-new-in-this-branch)) |
| Hush (Paprika) ability owner and projectiles | `Ability_Paprika_*_C.CreatedByCharacter`; `ReplicatedMovement` on `Projectile_Paprika_{E_RedirectPull,Q_RedirectFlash,X_FullBendPop}_C`; `Selected Point` on the Flashbulb and Displacement projectiles, overhand and underhand | ✅ exact group/name/checksum, measured on one 13.09 replay: `CreatedByCharacter` resolves to the `Paprika_PC_C` actor on all 53 rows; movement in whole units with byte rotators ([per-class level](#replicatedmovementlocation-is-world-units-at-a-per-class-level)); `Selected Point` is VectorDouble (world units), at a median 75-560 units from its own projectile's path against 400-2,971 from the others'. What the point selects is not established. The [underhand projectiles and force proxy](#seven-more-replicatedmovement-classes) also decode. See the [levitation report](LEVITATION.md) for affected characters and pickups |
| Raze satchel attachment | `Projectile_Clay_Q_Satchel_Arming`: `AttachComponent`, `LocationOffset`, `RotationOffset`, `RelativeScale3D` | ✅ checksum and table overlays; offsets are relative to the attach component, which resolves to world geometry or a character capsule |
| Raze Boom Bot position | `Pawn_Clay_E_Boomba.ReplicatedMovement` (short rotation) / `bAIControlled` | ✅ location in centimetres, checked against spawn; `bAIControlled` is true on every observed row |
| Cypher trapwire armed, trap owner | `GameObject_Gumshoe_{E,4}_TripWire(_SecondWire)_C.Deployed`; `CreatedByCharacter` on the trapwire and cage ability items; the cage item's `RelativeScale3D` | ✅ on both sides of the 13.01 rename (`Ability_E` trapwire -> `Ability_4`, `Ability_4` cage -> `Ability_Q`; typed at the new paths). `Deployed` is sent once per wire, always true: false is the class default and is never replicated, so the row's `time_ms` is when that wire went live. `CreatedByCharacter` resolves to the `Gumshoe_PC_C` actor. The cage projectile's `HasStopped` has no 13.01 successor field |
| Sova (Hunter) bolt trail point | `Projectile_Hunter_{Q_RevealBolt,4_ExplosiveBolt}_C.TrailPosition`, and on 11.06-12.05 `Projectile_Hunter_4_ExplosiveBolt_PrototypeBalance_C.TrailPosition` | ✅ VectorDouble (world units), exact group/name/checksum. One to three values per bolt, the first in the packet that opens the bolt's channel; every value lies on that bolt's own path (its spawn point and `ReplicatedMovement` locations), 94-101 units away at most and 22-24 at the median, against a median 1,129-2,146 for another bolt's path. What the game draws from it is not established |
| Possession state (cameras, drones and other possessable pawns) | `PossessableActorComponent_C.IsPossessed` and `Rift_PossessableActorComponent_C.IsPossessed` (component rows, on the pawn's channel); Cypher's camera `Pawn_Gumshoe_E_PossessableCamera_C.Possessed` / `IsDeployed` (under `Ability_Q/Pawn_Gumshoe_Q_PossessableCamera_C` until 12.08) | ✅ Bool, exact identity. `IsPossessed` is carried by `Pawn_Gumshoe_E_PossessableCamera_C`, `Smonk_PostDeath_PC_C`, `Pawn_Hunter_E_Drone_C`, `Pawn_Guide_Q_PossessableScout_C`, `Pawn_Cashew_4_Spider_LockOn_C`, `Pawn_Gumshoe_Q_PossessableCamera_C`, `Pawn_Aggrobot_RollyPolly_C` and (the Rift component) `Rift_TargetingForm_PC_C`. The camera's `IsDeployed` is one row per camera, always true |
| Killjoy turret and alarmbot on the ability item | `Ability_Killjoy_{E_Turret,Q_Alarmbot}_C.DeployedActor` | ✅ ObjectNetGuid, exact identity: GUID 0 (null) or the `Pawn_Killjoy_E_Turret_C` / `Pawn_Killjoy_Q_StealthAlarmbot_C` actor of the same export, on every row |
| Charge of a charged ability | `Comp_Equippable_Charged_C.CurrentCharge` | ✅ Double 0.015..1.0, exact identity; carried by `Ability_Wraith_4_Smoke_C` and `Ability_Mage_E_WorldSmoke_C` channels. The unit is not established |
| Raze satchel, Paint Shells and rocket position | `ReplicatedMovement` on `Projectile_Clay_Q_Satchel_Arming_C`, `Projectile_Clay_4_*` (renamed at 13.01) and `Projectile_Clay_X_Rocket_C` | ✅ typed, whole units, main stream only ([per-class level](#replicatedmovementlocation-is-world-units-at-a-per-class-level)) |
| Guide (Gekko) E projectile flight | `Projectile_Guide_E_HawkFlash_C`: `ReplicatedMovement` (ByteComponents), `Banking` (Double), `PostControlVelocity` | ✅ typed, main stream only (11.06-13.06). `location` is world units (whole units, measured against spawn -- [per-class level](#replicatedmovementlocation-is-world-units-at-a-per-class-level)). Velocity is in world units; roll is never replicated and reads 0. `Banking` is an angle in degrees, -180..180; what it banks is not established |
| Interaction progress (plant/defuse/orb pickup) | `UsableComponent.HighestProgress` (Float 0..1) / `bIsActive` | ✅ |
| Who is using which interactable (start, completion, cancel) | `InteractableUserComponent` on the user's pawn: `CurrentUsingComponent` (→ a `Usable` under a `BombDestination_*`, `TimedBomb_C`, `UltPointOrb_C` or ability object; 0 when cleared), `Character` (the row's own actor), `CurrentUsingStartTime` (server-clock Float, -1.0 cleared), `ChangeId` (Int32, rises per update), `UseFinishType` (EnumByte: 0 using, 1 completed, 2 cancelled), `NetTimestamp` / `RespawnNumber` (per-life clock, -FLT_MAX / -1 cleared) | ✅ 60 exports, 11.06-13.10: a start by the planter 4.0 s before 573/573 `BombPlantedRPC`, by the defuser before 147/147 `BombDefusedRPC`; finish 1 at all of them, 2 at 76/76 plant cancels and 206/207 defuse stops. `CurrentUsingStartTime` equals the pawn's `ReplayLastTransformUpdateTimeStamp` on 2,060/2,137 starts; the other 77 are resumed defuses, 3.5 s earlier. Types: checksum sibling seeds (`test_compatible_checksum_facts.py`) |
| Ult orb pickup (who, which orb) | `BaseGameState_C:OrbPickedUpRPC.{Orb Gatherer, Collectable Orb}` on the Bomb and Swiftplay game states (ObjectNetGuid) | ✅ 1,976 calls on a 76-replay sample (11.06-13.06): `Collectable Orb` is an `UltPointOrb_C` actor on every one; the gatherer's `NumUltimatePoints` rises by one within 1 s on 1,944, the other 32 at 7 or 8 points already |

### `CastTime` is not measured from `roundStarted`

Its zero is the barrier drop: the round's `ClientBuyPhaseEnd` (`MulticastSetPhase`
4), which `tools/extract_rounds.py` writes as `buy_end_ms`. `events.roundStarted`
fires at the buy phase's start instead. The absolute time is

    buy_end_ms + CastTime

On 13.01 the residual `(cast row's time_ms - buy_end_ms) / 1000 - CastTime` has
median -0.000 s over 420 first sends (13.05: -0.002 s over 106; 13.06: 0.000 s
over 406), with `buy_end_ms` and the raw `ClientBuyPhaseEnd` rows picking the
same epoch for every cast row. Against `roundStarted` the same casts read
29.89 s, and 10,460 casts over 20 replays read 44.99 s on the first round of
each half and 29.88-29.91 s otherwise: the 45/30 s buy phases. Do not hardcode
them; the public fixtures' buy phases last 0.1-15.5 s.

Use the median of first sends, not the mean. `AbilityCastsThisRound` is a
replicated array that accumulates over the round, so a cast is re-sent on every
later replication and its `time_ms` drifts upward (median 0.066 s over all 579
cast rows on 13.01; 299 of the 420 first sends land within 0.5 s).

### Status effects, and where they actually live

For an executable view of these observations, use
`tools/extract_player_effects.py` (see [USAGE.md](USAGE.md#analysis-helpers)).
Effect replication can also target cameras, drones and decoys. The tool keeps
those observations but admits a player target only through a
`SpawnedCharacter` value -- the manifest's, or an earlier one the manifest
dropped when the player reconnected (see [Player identity](#player-identity));
possession alone is not a player body.

A debuff shows up as a continuous effect played **on the affected player's own
actor**, not on the caster's. `EffectManagerComponent`'s
`MulticastPlayContinuousEffect` carries an `EffectContainer` NetGUID that
resolves through `net_guids.parquet` to a named effect, and
`MulticastStopContinuousEffect` closes it by `EffectID`.

On the reference replay every one of the 55 nearsight applications has a
matching stop, so start, end and victim are all recovered, and an AoE applies
to several victims in the same tick, each as its own row ("who was affected" is
per player, not per cast). The names say what the effect is and the durations
match the game:

Durations over 71 demo replays' Play/Stop pairs (**durations only**: the pass
paired by `EffectID` to measure length and did not account for every unpaired
Play, so it says nothing about the termination rate):

| effect container | n | median |
|---|---|---|
| `FXC_Vampire_4_NearsightAOE_Nearsight_C` (Leer) | 823 | 0.43 s |
| `FXC_Wushu_4_SmokeNearsight_C` | 645 | 0.84 s |
| `FXC_Grenadier_Player_Suppressed_C` (suppress) | 369 | 8.00 s |
| `FXC_Deadeye_4_Trap_Slowed_C` (trap slow) | 299 | 2.23 s |
| `FXC_Global_ConcussedWavy_Prototype_C` | 273 | 2.60 s |
| `FXC_Wraith_Q_NearsightMissile_Nearsight_C` (Paranoia) | 216 | 2.32 s |
| `FXC_Thorne_4_PlayerMovingInSlowField_Production_C` | 170 | 4.89 s |

Suppress lands on 8.00 s, which is the figure the 215-replay pass below reached
by a different route -- two independent measurements agreeing is what makes the
rest of the column trustworthy.

**Exclude the caster-side containers.** `_Equip_C` and `_Cast_C` play on the
*caster's* actor and are the cast animation, not an application: counting them
inflates Leer by 1,365 and Paranoia by 390 over these replays, and would make a
one-sided cast look like a debuff on the caster. The three seen are
`FXC_Vampire_4_NearsightAOE_Equip_C`, `FXC_Wraith_Q_NearsightMissile_Equip_C`
and `FXC_Sequoia_Q_FragileMissile_Cast_C`. The `_Equip_C`/`_Cast_C` suffix is
the observed convention on those three, not a guarantee -- like the container
names above it is cosmetic-asset naming, so a caster-side effect under some
other suffix would not be caught by a suffix filter alone. Confirm against the
actor the effect plays on when it matters.

Two caveats. The container names are cosmetic-effect assets, so the same
gameplay state can arrive under more than one name and a pure-audio variant sits
beside the real one (`..._DetainDebuff_Audio_C`). And this is a *visual* effect
channel: strong evidence the state was applied, but not an authoritative flag --
no component carries an `IsVulnerable`-style boolean anywhere. A status is
always reconstructed as an interval from a start/stop pair.

Measured across all 215 replays:

| status | signal | coverage |
|---|---|---|
| suppressed | `FXC_Grenadier_Player_Suppressed_C` | 1,021 windows over 83 replays, zero unterminated; median 8.0 s |
| vulnerable | `..._Fragile*` effects (the internal name is **Fragile**, not Vulnerable) | 4.0 s duration; 82 of 215 replays show it by one signal or another |

**Vulnerable doubles damage, exactly.** `DamageDealt / FalloffMultiplier`
recovers each weapon's base damage, and over 123,008 gun and melee hits that
ratio is 1.0 on 122,284 and exactly 2.0 on 171. Inside a Fragile window the 2x
rate is 99/99; outside it is 72 in 122,356. A separate pass over the 71 demo
replays -- a different corpus, so a different denominator -- put the in-window
rate at 34 of 61 against 21 of 41,378 outside, a gap of the same three orders
of magnitude. Read the direction as settled and the in-window share as
depending on how completely the Fragile windows were paired.

The multiplier sits outside falloff,
so a Vandal headshot reads 320 = 40 x 4 x 2. Use `DamageDealt`, not
`DamageTaken` -- the latter is clamped to remaining life.

### Callout regions: the export names the actor, not the callout

`CalloutRegionTrackingComponent.CurrentRegion` resolves through `net_guids` to
the region actor a player stands in. What the export carries is correct: the
actor's object name (`CalloutRegion_A_Short`, outer chain ending at the map's
callout level, e.g. `/Game/Maps/Triad/Triad_Callout_Volumes`). That name is a
level designer's label, not the callout: the game's name is the actor's
`RegionName`, a string-table text stored in that level, which the replay does
not carry and nothing in this repository reads.

Actor names come in two forms, measured over 64 demo replays covering 12 maps
and confirmed for all 13 maps by the 13.06 game files (160 region actors on the
first seven maps, 140 on the other six): *lettered* (Ascent, Bonsai/Split,
Duality/Bind, Infinity/Abyss, Port/Icebox, Rook/Corrode, Triad/Haven) and
*numbered* (Canyon/Fracture, Foxtrot/Breeze, Jam/Lotus, Juliett/Sunset,
Pitt/Pearl, Plummet/Summit). A numbered name (`BP_CalloutRegion10`) has nothing
behind it, and a lettered one is not a label either: on 9 of the 160 lettered
actors the game's `RegionName` is another word.

| map | actor | `RegionName` |
|---|---|---|
| Ascent | `CalloutRegion_A_Link` | Tree |
| Split | `BP_CalloutRegion_B_Main` | Garage |
| Haven | `CalloutRegion_A_Short` | Sewer |
| Icebox | `BP_Callout_B_Angled_Container` | Yellow |
| Bind | `CalloutRegion_B_Lobby` | Fountain |

Take names from `RegionName` on every map; valorant-api.com lists the same
names (matching on all 300 regions of 13 maps in 13.06) keyed by a point
location, not by the actor. Method: the callout levels of the installed 13.06
game were read statically and each actor's `RegionName` resolved through the
map's string table; no game file is in this repository. The region id is stable
within a map, and its extent can be recovered by pooling player positions.

Spike sites have the same trap: a `BombDestination` actor's name does not give
its site (Icebox's `BombDestination_A_0` has `BombSite` B). Use
`TimedBomb.PlantedAtSite`, which agreed with the game's plant volumes on all 50
plants of nine 13.06 replays, or `extract_rounds.py`'s `plant_site`.

### Slows are visible in the movement data itself

Independently of the effect channel above, a slow is legible from speed alone,
because VALORANT's horizontal speeds sit on a multiplicative lattice off
675 cm/s:

```
675.00 run   607.50 (0.90)   573.75 (0.85)   540.00 (0.80, rifle ADS)
513.00 (0.76)   506.25 (0.75)   405.00 (0.60)   324.00 walk
```

Inside a slow zone every one of those values appears **halved** -- 337.50,
303.75, 286.88, 270.00, 256.50, 253.13, 161.90. Measured across 70 replays and
128,324,174 movement rows, the multiplier is 0.500 to within 0.04%. It is a
multiplier and not a cap: values already below 337.5 are halved too.

Matching a speed against the halved lattice to within ~1% classifies a slow with
under 1% false positives on four negative-control zones (smokes, cages, molly,
heal pool). A plain threshold does not work -- walking is 324 and slowed running
is 337.5, 13.5 cm/s apart.

Effective radius is roughly 500-600 cm and the estimate is genuinely unstable
below that, so treat it as a range. The slow lingers about 0.3-0.5 s after
leaving. Sage's orb and Chamber's trap slow; Fade's Seize and Terra's time-slow
grenade showed no movement-speed effect at their actor's position.

**Crouch is not in `movement_state`.** That column is 0 on all
1,034,035,170 exported movement rows of a 527-replay 13.01-13.04 corpus. Crouch
is `bCrouchHeld` on the character actor, or a ~19 cm drop in `pos_z`, and
crouch speed is ~190 cm/s.

## Movement & position

| Data | Source | Status |
|---|---|---|
| Position (cm) | `movement.parquet` pos_x/y/z | ✅ ≤0.0005 against an independent parser (on 13.01) |
| Rotation (yaw/pitch) | movement | ✅ exact |
| Velocity | movement vel_x/y/z | ✅ exact |
| Time (128 Hz tick, resets per round) / global | movement `timestamp` / `time_ms` | ✅ — `timestamp` is a **tick counter**, not milliseconds |
| Posture (crouch) | `fields.bCrouchHeld` (not movement_state) | ✅ |
| Extra per-move fields | [`MovementWire` and the movement input report](MOVEMENT_INPUTS.md) | Opt in to keep the three input words, header bytes, optional byte and flags. Match by physical movement row ordinal |
| Trajectory | movement time series per character | ✅ |
| Force modules on a character (tagging, knockback, movement modifiers) | `ForceModuleManagerComponent` RPCs: `NetMulticastApplyForceModule` -- `Module` (→ `net_guids`, a `ForceModule_*` class), `ModuleType`, `Character` (equals the row's actor), `RespawnNumber`, `NetTimestamp`, `HandleNumber`, `SourceLocation`, `Source`, `Duration`; `NetMulticastRemoveForceModule` -- `HandleNumber`, `ModuleType` | ✅ typed: `Source` and `Duration` by exact group/name/checksum, Remove's `ModuleType` through Apply's checksum, the rest by name. `ModuleType` names are unknown: 0 is most modules and 2 the six displacement ones on Apply; Remove's 1 has no established meaning. `NetTimestamp` is a per-actor/per-life clock, not replay time |
| Ability projectile, smoke, deployable, pawn (turret, bot, decoy) and dropped-weapon position | `fields.ReplicatedMovement` `location` / `linear_velocity` (JSON in `value_str`) | ✅ world units on the 98 measured classes (28 in the table, 70 scoped) -- [see below](#replicatedmovementlocation-is-world-units-at-a-per-class-level) |

### The tick is 128 Hz by a 3:13 pattern, not by alternating

Consecutive per-character steps are 7 ms on 18.72% and 8 ms on 81.28% -- that is
3:13, or 3/16 and 13/16. The mean is 7.8128 ms, **127.995 Hz**. It is not a 1:1
alternation, so do not assume 7,8,7,8 when reconstructing a clock; count ticks
and multiply by 125/16. Measured over 37,775,664 steps on 20 replays.

3x7 + 13x8 = 125 ms is arithmetic on that ratio, not a measurement, and the two
part company at the tail: of 7,836,799 sixteen-tick windows, 95.93% come to
exactly 125 ms, and 0.45% of single-tick steps are neither 7 nor 8 ms (up to
234 ms). Use 125/16 as the nominal rate; do not assume any given window hits
it.

`timestamp` increments by 1 per tick (Δ=1 on 37,938,231 steps, against 34 steps
of 3 or 4) and resets each round, which is why the round cut is found at the
point it drops rather than from a timer.

`time_ms` is the global scrub axis and is non-decreasing on all 71 replays --
though not strictly increasing, since many rows share a `time_ms`.
`duration_ms - max(time_ms)` lands within -1..8 ms.

### Minimap projection

`tools/minimap.py` holds the projection and checks it against an export. The
constants are not in the replay: valorant-api.com publishes `xMultiplier`,
`yMultiplier`, `xScalarToAdd` and `yScalarToAdd` per map, keyed by `mapUrl` =
`manifest.level_names_and_times[0].name`, and the user supplies that file.
**The axes cross:**

    u = pos_y * xMultiplier + xScalarToAdd
    v = pos_x * yMultiplier + yScalarToAdd

Over 12 maps on 69 replays (121,672,885 live rows, build 13.02) this puts
100.0000% of live positions inside [0,1]² on eleven maps, with bounding boxes
filling roughly [0.01, 0.99] (containment alone proves nothing: a small enough
scale contains everything); feeding `pos_x` to `u` collapses to 0.9% on Haven
and 3.1% on Fracture. Abyss's symmetric constants cannot tell the two orders
apart. Hidden actors park at `pos_x ≈ -50000, pos_z ≈ -49900`; filter on both
x and z, since a fall passes through that z.

**Abyss reads 99.68-99.84%, and that is not a decode fault.** Of its
out-of-range rows about six in seven are already below z = -3000, and 99-100%
of the rest have negative `vel_z` (median about -1,600 cm/s, against 0 in
range): the map has no floor, so players leave the minimap while falling. Clamp
or drop by `vel_z`.

### `ReplicatedMovement.location` is world units, at a per-class level

Non-player actors -- ability projectiles, smokes, walls, pawns, dropped weapons --
report their position in `fields.parquet` rows named `ReplicatedMovement`, whose
`value_str` is a JSON object. Its `location` is in the same world units as
`actors.spawn_x/y/z` and `movement.pos_*`; `linear_velocity` is units per
second.

The wire packs `round(world * scale)` and one bit saying "scaled", never the
scale, and bit consumption does not depend on it, so a wrong divisor decodes
cleanly.

The scale is Unreal's `LocationQuantizationLevel`, a per-class choice the wire
does not carry, so every `RepMovement` entry states it beside the rotator width
(`FieldType::RepMovement { rotation, location }`).

**Method.** Over the 1,018 audited replays (24 builds; the one-replay 12.10,
12.11 and 13.00 fixtures carry no `ReplicatedMovement` rows). An independent Python reader of the raw bits,
which agrees with the Rust decoder on all 8,250,603 typed rows, supplies the
packed integers. Two checks per class:

- *Spawn join.* Each `open` row in `actors.parquet`, joined to the same actor's
  first `ReplicatedMovement` row at the same `time_ms` on the same channel and
  class, with a spawn position at least 50 units from the origin. When the
  actor table carries packet IDs, the packets must also agree. A duplicate
  open or conflicting class or packet fails the check. A damaged first row
  prevents any later row from taking its place. The ratio `|packed integer| / |spawn xyz|` is
  the scale. Its median on every class and every build lands within 0.01% of 1
  or of 100, and the 1st-99th percentiles within 0.03%. Read at its level, the
  location is within 0.5 units of the spawn on every axis of every join (0.0502
  on SeekerNade) -- the rounding its level allows.
- *Speed.* Consecutive rows of one actor with `0 < dt <= 0.2 s` and
  `|velocity| >= 200`: `(|location step| / dt) / |velocity|` with the location at
  its measured scale. Near 1 means the velocity is whole units too.

`tools/check_rep_movement_levels.py` runs both checks, and the rotator width by
exact consumption, over any directory of exports.

| Class | Rotator | Location | Spawn joins | Builds | Ratio p1-p99 | Speed check (median, pairs) |
|---|---|---|---:|---:|---|---|
| `Pawn_Aggrobot_SeekerNade_C` | Short | **two decimals** | 932 | 15 | 99.9984-100.0014 | no moving rows |
| `EquippablePickupProjectile_C` | Byte | whole units | 288,644 | 21 | 0.9997-1.0002 | 1.01 (1,950,150) |
| `GameObject_Smonk_NewSmoke_C` | Byte* | whole units | 27,667 | 21 | 0.9999-1.0001 | no moving rows |
| `Projectile_Wraith_4_Smoke_C` | Byte | whole units | 14,935 | 17 | 0.9998-1.0002 | 1.00 (144,774) |
| `Zone_Wraith_4_Smoke_C` | Byte* | whole units | 14,902 | 17 | 0.9999-1.0001 | no moving rows |
| `Projectile_Vampire_4_NearsightAoE_C` | Byte | whole units | 13,892 | 21 | 0.9998-1.0002 | 0.97 (67,202) |
| `Projectile_Hunter_Q_RevealBolt_C` | Byte | whole units | 12,032 | 14 | 0.9998-1.0002 | 1.00 (170,773) |
| `Projectile_Wushu_4_Smoke_C` | Byte | whole units | 11,976 | 20 | 0.9999-1.0002 | 0.98 (530,104) |
| `Projectile_Guide_E_HawkFlash_C` | Byte | whole units | 8,265 | 15 | 0.9998-1.0001 | 0.99 (1,013,091) |
| `Projectile_E_BountyHunter_Divebomb_C` | Byte | whole units | 5,715 | 14 | 0.9999-1.0001 | 0.99 (120,908) |
| `Projectile_Hunter_4_ExplosiveBolt_C` | Byte | whole units | 5,280 | 5 | 0.9999-1.0001 | 1.00 (55,390) |
| `Projectile_Wraith_Q_NearsightMissile_C` | Byte | whole units | 4,062 | 17 | 0.9998-1.0001 | 1.00 (53,124) |
| `Projectile_Smonk_DecayNade_C` | Byte | whole units | 3,505 | 21 | 0.9999-1.0001 | 1.00 (46,775) |
| `GameObject_Smonk_Q_DecayExplosion_C` | Byte* | whole units | 3,490 | 21 | 0.9999-1.0001 | no moving rows |
| `GameObject_Smonk_NewSmoke_PDS_C` | Byte* | whole units | 3,320 | 21 | 0.9998-1.0002 | no moving rows |
| `Projectile_Neon_C_Tunnel_C` | Byte | whole units | 3,269 | 12 | 0.9998-1.0001 | 0.98 (54,749) |
| `Projectile_Phoenix_Q_FlameWall_ThroughWall_C` | Byte | whole units | 2,765 | 18 | 0.9999-1.0001 | 0.98 (179,899) |
| `Projectile_E_Aggrobot_DiscTurret_PowerWave_C` | Byte | whole units | 1,819 | 15 | 0.9998-1.0002 | 1.00 (30,501) |
| `Projectile_E_Aggrobot_OrbSpawner_C` | Byte | whole units | 1,812 | 15 | 0.9999-1.0002 | 1.06 (13,139) |
| `GameObject_Mage_E_WorldSmoke_C` | Byte* | whole units | 1,046 | 5 | 0.9999-1.0001 | no moving rows |
| `Projectile_Terra_C_TimeSlowGrenade_C` | Byte | whole units | 1,033 | 11 | 0.9999-1.0002 | 1.00 (10,280) |
| `GameObject_Terra_C_TimeSlowGrenade_Explosion_C` | Byte | whole units | 1,029 | 11 | 0.9998-1.0001 | no moving rows |
| `Projectile_Aggrobot_Zamboni_Rocket_C` | Byte | whole units | 1,007 | 15 | 0.9998-1.0002 | 1.00 (1,112) |
| `Projectile_Pandemic_E_SmokeScreen_NoCollision_C` | Byte | whole units | 703 | 8 | 0.9998-1.0001 | 1.00 (8,930) |
| `Projectile_Aggrobot_C_ExplodeyPatch_C` | Byte | whole units | 647 | 15 | 0.9999-1.0001 | 1.00 (9,052) |
| `Projectile_Mage_Q_Wall_C` | Byte | whole units | 596 | 5 | 0.9998-1.0002 | 0.98 (131,617) |

\* The five `Byte*` classes never replicate a rotation, so the wire cannot
tell byte from short components and the width is a prior, not a measurement:
the 13.06 game's class data, by which every observable native `AGameObject`
decodes as byte. The evidence, and the byte-identical re-export of all 903
replays that declare their movement, are at `GAME_OBJECT_BYTE_ROTATOR_GROUPS`
in `tools/apply_type_corrections.py`. A rotator flag, if one ever appears,
decides by exact consumption.

The table and scoped overlays together cover 98 observed classes.
The 28 table entries include both Cypher cage projectiles
(`Projectile_Gumshoe_4_CageTrap_C` and its 13.01 successor
`Projectile_Gumshoe_Q_CageTrap_C`). Their 266 and 5,704 spawn joins
on seven builds agree with whole units, and the speed ratios are
1.00 on 1,553 pairs and 1.01 on 27,025 pairs.

Of the 70 exact scoped identities in
`tools/fixtures/scoped_type_evidence.json`, ten `Pawn_*` or `AIPawn_*`
classes pack two decimals with short rotators. They include
`Pawn_Killjoy_E_Turret_C` and `Pawn_Killjoy_Q_StealthAlarmbot_C`. Their
ratios range from 99.998 to 100.003, with every join within 0.0504 of
spawn. Fifty-six classes pack whole units with byte rotators, including
Raze's satchel, Paint Shells and rocket. The Paprika proxy uses short
rotators and whole units. Three classes use the stationary form.
See the [seven additional measurements](#seven-more-replicatedmovement-classes)
for the separate snapshot comparison and the limits of the angle tests.

All 932 SeekerNade velocities in the original comparison were zero.
The format cannot establish a velocity divisor from those samples. The
reader uses whole units for velocity. The initial 1,018-replay sample
also lacked checkpoint `ReplicatedMovement`. The expanded corpus
contains 132 such rows for the Paprika proxy.

**New entries.** Every `RepMovement` entry in `table.rs` is whole units --
Unreal's own `FRepMovement` default -- except SeekerNade, which
`apply_type_corrections.py` pins to two decimals. A default is a prior, not a
measurement, so `tests::overlay` lists every group given a `RepMovement` type
-- by the table or by `scoped_types.rs` -- with its measured level and fails
on a group it does not list, and `check_rep_movement_levels.py` exits 1 when
a typed class measures another level. A `RepMovement` literal written without
a `location:` does not compile.

### RPC transforms: `249` is a rotation quaternion, not a rotator

Several RPCs and transition contexts replicate an `FTransform`, and the wire
flattens it into three members: `Translation` and `Scale3D` by name, and the
rotation under the hardcoded name index 249 (`Rotation`), which the export
spells `249`. All three are 192-bit `VectorDouble`s, rendered `(x,y,z)` in
`value_str`.

`Translation` is a location and `Scale3D` a scale. **`249` is neither an Euler
rotator nor a direction: it is the transform's `FQuat`, and the three numbers
are its X, Y and Z.** The checksum says so -- 747197698 reproduces as the member
`Rotation: FQuat` of `Transform: FTransform`, and not as `FRotator` or `FVector`
(`tools/tests/test_compatible_checksum_facts.py`); the 13.06 executable's
reflection has `Transform.Rotation` as a quaternion. W is not sent. Unreal's
`FQuat::NetSerialize` normalizes the quaternion, flips all four signs when W is
negative and writes only X, Y and Z, so a reader rebuilds
`W = sqrt(max(0, 1 - (x*x + y*y + z*z)))`. That convention is the public engine
source's; it was not verified in this binary. The data fit it: over all 1,018
replays (24 builds, main and checkpoint rows), the 12,698,371 rows under
747197698 are all 192 bits with `|xyz| <= 1` (the largest is exactly 1, none
exceeds `1 + 1e-6`), and 12,594,391 of them hold a negative zero -- what the
sign flip leaves on a zero component. No `W` column is exported; compute it
when you need the full quaternion.

| Carries it | `249` checksum | Parent | Rows (1,018 replays) |
|---|---|---|---|
| `EffectManagerComponent:MulticastPlay{Continuous,OneShot}Effect`, the weapons' `AresEquippable:MulticastPlay{Continuous,OneShot}EffectFromClient` | 747197698 | parameter `Transform` | in the 12,698,371 |
| `TransformTransitionContext`, `TransitionContext_Sequoia_X_TeleportInfo_C`, `StateContext_ActorTrailTargetingResult_C` (typed through the checksum table) | 747197698 | property `Transform` | in the 12,698,371 |
| `AresGameStateBase:MulticastResetForRespawn` | 1874998526 | parameter `SpawnTransform` | 183,577, `\|xyz\| <= 1` |
| Viper's and Phoenix's `MulticastAddSmokeScreenPoint`, Astra's `MulticastAddAnchor` | 177696787 | parameter `ValveSetTransform` | 58,598, `\|xyz\| <= 1`; left raw |

A different `249` travels on the effect-placement RPCs
(`ClientPlayOneShotEffectAtLocation`, `ReplayPlay*EffectAtLocation`,
`ReplayRecord*Effect`): checksum 2526428638, which reproduces as a top-level
`Rotation: FRotator`. That one is a rotator, typed `RotationShort` and rendered
in degrees. Same name, different property -- the checksum is what tells them
apart.

## Weapons & loadout

| Data | Source | Status |
|---|---|---|
| Weapon instance class | `actors.parquet` class_path + `tools/equippable_table.py` (display name) | ✅ |
| Shot events (ammo, projectiles, vectors, seed, fire mode) | effect blobs | ✅ typed JSON |
| Magazine ammo over time | `AmmoComponent.AuthResourceAmount` (Int32) | ✅ via the `MagazineAmmo` remap; reads 0..100 |
| Reserve ammo over time | `AmmoComponent.AuthResourceAmount` (Int32) | ✅ via the `ReserveAmmo` remap -- same native component, second instance; reads 0..200, plus a 999 sentinel (below) |
| Equipped weapon (per player, over time) | `AresInventory.CurrentEquippable` / `NewCurrentEquippable` -> actor class | ✅ via InventoryComponent->AresInventory remap (resolve the NetGUID to its equippable actor) |
| Equipped weapon (on damage) | `MulticastNotifyDamage.EquippableUsed` | ✅ |
| Holder of a weapon effect | `AresEquippable:MulticastPlay{Continuous,OneShot}EffectFromClient.EffectManagerComponent` → `net_guids` (`EffectManager`, whose outer is the holding pawn) | ✅ ObjectNetGuid; a just-dropped weapon can still name its previous holder |
| Weapon readying speed | `ReadyingStateComponent.AuthEquipSpeed` | ✅ EnumByte, {0, 1, 2} in the main stream (same values as `AutoEquipSpeed`); member names unknown. Always 0 in checkpoints, so not readying state there |
| Zoom (scope) level and FOV | `ZoomMultiplierComponent.{Source,Target}ZoomLevel` (Int32) beside `{Source,Target}Fov` (Float), on the weapon's channel | ✅ -1 is no zoom, 0 the first zoom level, 1 the second; the checksum reproduces only as int32 (sibling seed). Over 60 exports (11.06-13.10) all 64,273 main rows are 32 bits in {-1, 0, 1}, and on every same-packet pair -1 comes with Fov 103.0, 1 with 20.6. A transition's state, not an aim trace |
| Buyer team recorded on an equippable | `AresEquippableDataTracker.OriginalBuyerTeam` | ✅ FName as sent, `Red` or `Blue`; nothing maps it to attacker/defender or to a player |
| Skin / spray / charm | `manifest` playerLoadouts (per subject) | ✅ |

**999 means infinite reserve, not infinite ammo.** It appears on 53 rows over
71 replays, always on `ReserveAmmo` and never on `MagazineAmmo`, and it belongs
to `Gun_Sprinter_X_HeavyLightningGun_Production_C` -- Neon's ultimate. The
correspondence is exact: 22 replays carry a 999 and 22 replays carry that gun,
with no replay on either side of the pair alone. It is written once per gun
instance and never moves, while the same gun's magazine counts down and reloads
normally. Treat it as a sentinel, not a count -- a max() over the column
otherwise reports a 999-round reserve.

## Rounds & score

| Data | Source | Status |
|---|---|---|
| One row per played round (phases, `buy_end_ms`, result, plant site and location, planter, defuser, ceremony, ultimates) | `tools/extract_rounds.py` -> `rounds.parquet` | ✅ derived view; a surrender pads `RoundResults` with awarded rounds nobody played (12 on each public fixture), which make no row |
| Round result (winning team) | `RoundResults` struct blob | ✅ name-based (survives handle shifts) |
| Per-team round results (13.09) | `RoundResults[round].TeamResults[index].{TeamName,TeamNumber,TeamRole,TeamOutcome}` | ✅ additive, sparse and declaration-driven; the enum outcome is kept numeric, and the raw parent blob is preserved |
| Team score | derived / `BaseTeamState.Wins`/`Points` | ✅ (R1–R5 invariants verified) |
| Round number | `events.roundStarted` word0 / `RoundNumber` | ✅ |
| Round penalty lists | `RoundParticipantsInfos[].{RoundNumber,PenalizedPlayers[]}` on the Bomb or Swiftplay game state | `extract_round_participants.py` checks sparse updates against the event payload and manifest player states. A penalty alone supplies no evidence of its cause |
| Half / side swap / overtime | `events.switchTeams` | ✅ |
| Per-round team economy | `TeamEconomy` (13.01) / `BaseTeamState` (13.02) | ✅ |
| Round-loss streak | `BombGameState_C.CurrentLossStreak` / `LossStreakTeam` (Swiftplay's game state carries `LossStreakTeam` too) | ✅ exact identity: Int32, 0..2 on every observed row; ObjectNetGuid, GUID 0 or the `RedTeam` / `BlueTeam` object in `net_guids` |
| Match-timer override flag | `BombGameState_C.ShouldOverrideMatchTimer` (and Swiftplay's) | ✅ Bool, exact identity. Always sent in the same packet as `OverrideMatchTimerText`: true with its formatted-number form, false with its empty form, on every observed row |
| Round-end ceremony and its subject | `{Default,Ace,Clutch,Closer,Flawless,Thrifty,TeamAce}Ceremony_C.bShouldDisplayCeremony`; `ClutchCeremony_C.ClutchPlayer`, `CloserCeremony_C.CloserPlayer`; `FlawlessCeremony_C.FlawlessTeam`, `ThriftyCeremony_C.SalvagingTeam`, `TeamAceCeremony_C.TeamAcingTeam`; `ThriftyCeremony_C.{Blue,Red}TeamStartingAvgInventoryValue` | ✅ exact identity: Bool; ObjectNetGuid (GUID 0, or a `BombPlayerState_C` / Swiftplay player-state actor, or the `RedTeam` / `BlueTeam` object in `net_guids`); Int32. In every packet that carries both, the flag is true exactly when the ceremony's player or team is non-null. The ceremony actor chosen for a round is `ChosenCeremonyForRound` |
| Match-timer override text | `BombGameState_C.OverrideMatchTimerText` (and Swiftplay's) | ✅ `FTextTree`, exact identity: the FText history tree as JSON in `value_str` -- the empty history 255 (`{"flags":0,"history":255,"kind":"empty"}`) or history 4, a number the game formats itself (`kind: "as_number"`, a `source.double`, the `format` options -- always two integral and two fractional digits here -- and a `culture`). Observed source values 0.01..36.95. What the number counts down is not established. See [below](#history-4-a-formatted-number) |

### Round participation evidence

`RoundParticipantsInfos` is a replicated array with parent checksum
`200612341`. For a measured parent handle `h`, the number at `h+1`
(`2135048269`) is a 32-bit integer equal to the zero-based index. Its first
main write is within 1 ms of the matching `roundStarted` payload. A later
write can carry just `PenalizedPlayers` at `h+2` (`2079537864`). That array
has its own length, element indices and packed PlayerState references at
`h+3` (`955739231`). The reader checks both terminators at both levels,
minimal packed widths, the entire parent and the actual declarations.
The checkpoint comparison uses the pair of round and PlayerState across
the export. It never adds a checkpoint penalty to the main stream.

Across 1,073 exports and 29 builds, the 19,998 main round numbers matched
19,998 round events. The 676 main penalty lists contained 742 different
round and PlayerState pairs in 153 exports. Each of 5,682 snapshot
references corresponded to a main pair, including 585 seen in the snapshot
before the main write. The parent descriptor reproduces as `TArray` and
its element as `FRoundParticipantsInfo` (parent seed `2938334510`).
The child checksums reproduce as `int32`, `TArray` and
`AShooterPlayerState*` under the respective parents.

### Checkpoint character counters

[`extract_respawn_counts.py`](LIVES.md#compare-the-character-counter-at-a-checkpoint)
reads `NumResetsForRespawn` on 30 observed direct character classes.
The checksum `1094152307` reproduces as `int32`. The measured handles were
58 on 11.06 through 11.11, 60 on 12.00 through 12.03 and 51 on all later
registered builds. Each of 177,624 checkpoint values equalled the count of
strictly earlier main reset calls for the same body. The separately
replicated inventory lagged by one in two snapshots.

### Tactical engagements

[Run the match report](USAGE.md#tactical-engagements-and-match-reports) for
the player and round views or `extract_engagements.py` for just the evidence
streams. The two commands share the following definitions.

- **Contact** includes each decoded damage call on a reciprocal player body.
  `damage_taken` and `damage_dealt` are distinct RPC values. The credited
  killer uses the explicit kill-credit parameter when present, otherwise
  the RPC damager. A controlled pawn can send a notification. Its owner
  receives no automatic credit. `origin_to_impact` is Euclidean distance
  across all three axes in the coordinates of the two RPC vectors. It is
  null without an impact. It gives no path length or visibility test.
- **Live round** includes both the buy-end and post-round millisecond. Both
  phases must be present. For a kill, both the damage and the unique death
  event must be in this interval. Match a death by victim body, with the
  damage call 0 through 50 ms later. A shared event or multiple candidates
  leave the death time null. The result retains all candidate ordinals.
  Consecutive rounds cannot overlap. A linked live death with a damage
  call after post-round increments `late_damage_for_live_death` and leaves
  a gap in the live sequence, even though the event itself is linked.
- **First contact** uses the earliest positive enemy `DamageTaken` by
  damage time. **Opening kill** uses the earliest live enemy kill by death
  event time. Equal-time candidates share a list. A tie or unresolved
  earlier team leaves individual credit null. Unlinked live deaths also
  suppress opening credit, trades and last-player windows for that round.
- **First pair** compares the first positive enemy hit's damager and
  victim with the opening kill's credited killer and victim, in either
  order. `first_contact_pair_opened` is null unless both pairs are unique.
  `first_contact_damager_opened` is defined only for the same two players.
  It says which of them got the kill, without implying a duel, mutual fire
  or uninterrupted contact. `first_contact_ms` is a damage clock and
  `opening_death_ms` is an event clock. Their difference can be negative.
- **Trade** means a different teammate kills the same credited killer's
  body 1 through 5,000 ms after the unique latest enemy kill in the same
  round. Both sides must agree across the pair. A later possible enemy
  kill with an unknown team prevents credit to the earlier one. A tie
  leaves the reply ambiguous. An intervening death of that body, reset,
  resurrection or temporary death breaks the link. A single reply can
  answer only one death. The rule measures timing and team affiliation,
  with no line-of-sight or intent claim. `opening_trade_player` and
  `opening_trade_delay_ms` require a reply to that exact opening row.
- **Assist** records retain the ordered RPC entries. A confirmed assist
  needs one same-time report interaction with the same participants and
  assist type. The player metrics count confirmed entries on live enemy
  kills. `Assist.Blind` and `Assist.Smoke` are literal tags. Neither gives
  the victim's view at impact. A wall kill requires an explicit true
  `bIsWallPenetration`. A post-plant kill uses a death strictly after the
  plant event. Equal times leave the relation unknown.
- **Last-player windows** start when deaths leave just one observed body on
  one team against at least one opponent. The window lists opponents at
  entry and ends at a change to that condition or post-round. Deaths in
  the same millisecond are applied together. A reset and a later ordered
  resurrection of the same body in that millisecond can restore a player.
  Conflicting team bytes, changed assignments or changed roster membership
  invalidate the lineup, including changes reversed before the next death.
  Missing lineups, conflicting bodies, unpaired life changes and temporary
  deaths make the interval analysis unavailable for the whole round.
  These are observed body counts. They do not establish connectivity,
  ability to act or a game's official clutch result.
- **Plant lineup** lists the PlayerStates of observed bodies by side at
  the plant event. It starts from the buy-end lineup and uses the same
  sequence of deaths and revivals as last-player windows. The round result
  supplies the attacking team. A contrary role, an event outside the live
  round, a death or revival at the plant millisecond, or a gap anywhere
  in the sequence leaves both lists null. A round with no live body damage
  also lacks coverage. An empty list means zero remaining observed bodies
  on that side. It does not identify the planter or establish elimination.
- **Clutch award** separately requires the chosen clutch ceremony and
  unique nonzero `ClutchPlayer` and true `bShouldDisplayCeremony` writes
  from that actor, together in one packet at the choice time. Of 1,313
  choices, 1,214 have that evidence. Among the rest, 84 lack the flag in
  the tick and 15 lack both writes. Neither case borrows a prior winner.

#### Ultimate activity

The 1,073 exports contain 31,016 `characterUltimateUsed` events. Each
`ultimate_events.ndjson` row preserves the event ordinal, time and
`word0`. The event count in `extract_rounds.py` (`ultimates_used`)
and the player flag in `extract_player_profiles.py` (`activations`)
measure different populations. The latter counts runs of true values in
the readable `bUltimateActive` writes, including an initial true.

The tactical readers checked 40,940 one-bit writes on PlayerState actors
in 1,058 exports. The `bool` checksum is `451234599`. The observed handles
are 212 on 11.06 through 11.10, 197 on 11.11 through 12.05, and 200 on
the remaining builds with writes. None occurred in the 12.10, 12.11 or
13.00 samples. Of 20,629 true runs, 9,323 begin a PlayerState history
and 11,306 follow a false write. The report retains the previous value
and row even across a round boundary.

For a live run start, compare the body at the write with the event's
`word0`. The body requires reciprocal earlier `SpawnedCharacter` and
`PlayerState` links. Both clocks must fall in the same live round and
differ by at most 100 ms, including either endpoint. This is a matching
window for review. It gives no cast duration or official use count.
Keep all candidate ordinals. A link requires one candidate in both
directions. A missing body, no event or a tie leaves the link null.
`live_ultimate_true_runs` counts observed starts, `live_ultimate_rises`
the subset with a previous false, and `live_ultimate_matches` the subset
with unique event links. The two subsets can overlap.

#### Additional round and combat evidence

Across 1,073 exports and 29 builds, 147,945 `SoundTheAlarm` calls identified
a calling character. The 119,381 transmitted arrays contained 134,847
sightings. Each sighting checks the nested character reference and 192-bit
position against the expanded child rows. Omitted and empty arrays remain
distinct. `MulticastNotifyKilledEnemy` supplied 147,943 calls, including
10 from controlled pawns. Both signals join on the victim body and exact
damage millisecond. A listed killer is evidence of the transmitted list
only. The comparison cannot establish what a client rendered.

`MulticastEndRound.NewRoundNumber` identifies the **next** round. Join it
by round number and reset time. Retain `Type` as an optional three-bit
code. `TeamsOnMatchPoint` (checksum `3749552011`) carried 734 lists, with
840 signed 32-bit elements at handle 3 (checksum `3383395063`). All indices,
declared widths and terminators are checked. Only four builds also supplied
`TeamResults` number and name pairs. They showed 1 for Blue and 2 for Red.
The output keeps the numeric codes. They differ from the player team byte.

All 370,263 main `PlayerScoreComponent.Score` writes followed a binding to
the owning player. A binding must precede the score in field order and
cannot be later in time or packet number. The derived score per round
excludes unplayed awards.
The report keeps the last scoreboard writes separate from the live damage
ledger. On 12.10, 12.11 and 13.00 the sample supplies no main combat calls.
A zero event count on those builds cannot establish a player's performance.

## Spike & objective

| Data | Source | Status |
|---|---|---|
| Plant / defuse / detonation | `events.spikePlanted` / `spikeDefused` / `spikeExploded` | ✅ |
| Spike carrier (who holds it, over time) | `BombEquippable_C.Owner` on the spike's own channel → `tools/extract_spike_carrier.py` | ✅ resolved to manifest `subject`; covers backpack, not just in-hand |
| Spike in hand (vs carried) | `AresInventory.CurrentEquippable` / `NewCurrentEquippable` == bomb GUID | ✅ the `in_hand` flag of the same view |
| Defuser | `TimedBomb.CurrentDefuser` (ObjectNetGuid); `Comp_BombEvents_C:BombDefusedRPC.DefusingCharacter` (ObjectNetGuid) at the defuse | ✅ the RPC's character equals the latest non-null `CurrentDefuser` on 224/224 defuses (76-replay sample, 11.06-13.06) |
| Planter | `Comp_BombEvents_C:BombPlantedRPC.BombPlanter` (ObjectNetGuid); also the carrier at the `spikePlanted` timestamp (`extract_spike_carrier.py`) | ✅ the RPC's planter equals the spike's `BombEquippable_C.Owner` at the RPC on 873/873 plants (76-replay sample), Gekko's Wingman (`Pawn_Aggrobot_SeekerNade_C`) when it plants; the event payload itself carries no planter |
| Spike timer | `TimedBomb.TimeRemainingToExplode` / `DefuseProgress` | ✅ Double |
| Plant site (A/B) | `TimedBomb.PlantedAtSite` (EnumByte) + position derivation; `BombPlantedRPC.PlantSite` (EnumByte, 2 bits) and `PlantLocation` | ✅ absent handle = default site (UE default-value skip); 100% via spawn position. The RPC's `PlantSite` equals `PlantedAtSite` of the `TimedBomb` opened at the same `time_ms` on 873/873, and both are absent together |
| Detonation source | `events.spikeExploded` is canonical (always emitted) | ✅ `RoundResults` under-counts: it logs win-reason, not detonation |

The gap between 776 plants, 248 defuses and 59 detonations looks like loss and
is not. Checked against independent RPCs over 71 replays, `spikeExploded`
matches `ClientBombExplode` 59 to 59 and `spikeDefused` matches
`BombHasBeenDefused` 248 to 248, with no replay disagreeing;
`TimeRemainingToExplode` agrees too, reaching 0.00 exactly on the detonations
and stopping mid-count otherwise. The remaining 469 are rounds that ended in a
team wipe after the plant, so the fuse never ran out. `BombEquippable` actors
open 1,317 times against 1,317 `roundStarted` events -- one bomb per round,
exactly.

The earlier 1,018-export audit resolved all plants using the full
`SpawnedCharacter` history. The current `extract_spike_carrier.py` also
splits proxy custody on actor-level `Instigator` changes, clears and closes.
Spike custody, defuse attempts and persistent effects order each actor's
boundaries by timestamp and packet before resolving dormancy. A wake
can move channels and keeps the proxy's last instigator. Reopening
after a close clears it. Contradictory clocks, changed classes during
a wake or closes on a different channel invalidate the timeline. A typed custody reference must agree with any available raw
window. A second populated typed column, a spike owning itself, or one
inventory component on multiple actors invalidates the join. An actor
can still name itself as `Instigator`. As in the gunfight and economy
views, a time-based round lookup uses the greatest decoded round number
among tied `roundStarted` events.
The `in_hand` flag requires an inventory write in the custody
interval, or the last inventory selection in its opening frame. At a
handoff the packet and physical row determine which interval owns a
write. A pickup can be referenced before its channel opens in the same
frame. Its class can identify a loose spike without identifying a player.
A later write cannot assign an earlier plant to a player. Ambiguous boundary
ties report `NO UNAMBIGUOUS CARRIER`. See `carrier_identity_provenance` for
an interval owned through an earlier pawn.

### Spike attempts and round outcomes

Pair plant RPCs within the same played round, actor and component. Join a
destination effect only when both the planted location and the matching
effect are unique at that time. The defuse state, defuser, timer and
checkpoint history belong to one bomb lifetime. Waking from dormancy
continues that history. A fresh open starts a new one even if the GUID
has appeared before. A checkpoint number requires a unique overlapping
attempt and a confirmed matching defuser. One `CurrentDefuser` write can
identify only one attempt. A same-frame stop and start require a usable
progress write on that bomb before they can split an attempt. Unreadable
timer or section updates clear the corresponding snapshot. If more than
one bomb or plant could own a site write, an omitted RPC site remains
unknown in the interactions report.

In 1,073 exports every one of the 3,490 `spikeDefused` events had a single
completion write. `BombDefuseState` 2 followed its event by 7 to 9 ms.
`CurrentDefuser` 0 clears the reference. A cleared reference gives the
round no defuser until another nonzero write names one. These are separate
clocks, so an event and its corresponding state write can differ in time.

## Actor / GUID / structure

| Data | Source | Status |
|---|---|---|
| Every actor spawn/despawn + class/archetype/spawn location and velocity | `actors.parquet` -- `event` is `open`/`close`/`dormant`; only `close` is a despawn; velocity in world units per second | ✅ |
| GUID → object path | `net_guids.parquet` | ✅ |
| Containment chain (subobject → parent) | `net_guids.outer_net_guid` | ✅ |
| Full declared schema (475 groups, handle→name) | `manifest.net_field_export_groups` | ✅ |

## Structured-array children

A measured array route expands one exact (group, parent, checksum) identity
into additive child rows emitted before the retained raw parent. A route
runs only on the builds `ArrayRoutePlan::for_branch`
(`crates/vrfkit/src/sink/measured_routes.rs`) admits. There are 18 measured routes.
All 18 run on 13.01--13.06, 13.09--13.11 and china-13.11, 17 on 13.08 (no
projectile path) and a subset on 11.06--13.00. The three property arrays of
[0.9.0](#structured-array-routes), the
[`SoundTheAlarm` / `EffectLocations`](#whats-new-after-090) routes and the
[`AttachChildren` / `AttachmentDataAssets`](#round-2-data-typing) routes have
their own tables
([route table](LEGACY_BUILD_SUPPORT.md#measured-array-routes)).

| Array | Members | Column | Meaning |
|---|---|---|---|
| `SelectedV2` | `EquippableDataAsset`, `EquippableSkinDataAsset`, `EquippableSkinLevelDataAsset`, `EquippableSkinChromaDataAsset`, `EquippableCharmDataAsset`, `EquippableCharmLevelDataAsset` | `value_i64` | Object references into the GUID table |
| `SelectedV2[i].EquippableAttachments[j]` | `SocketAsset`, `AttachmentAsset` | `value_i64` | Object references into the GUID table |
| `KillData` | `Victim` | `value_i64` | A dynamic actor ID (`actors.parquet`), never in the static GUID table |
| `KillData` | `KillingEquippableClass`, `DamageType` | `value_i64` | Object references into the GUID table |
| `KillData[i].AssistingPlayers[j]` | `AssistingPlayers` | `value_i64` | Actor references |
| `KillData` | `DamageTaken`, `GameTimeElapsed`, `RoundTimestamp` | `value_f64` | f32 widened; units and attribution unverified |
| `KillData` | `RoundNumber` | `value_i64` | Signed 32-bit, observed 0-35 |
| `KillData` | `bDidKillTriggerFinisher` | `value_bool` | One bit; `false` is decoded, not absent |
| `KillData` | `DamageRegion` | `value_i64` | Unsigned byte, observed 0, 1, 2, 5; labels unverified |
| `KillData` | `WeaponTheme` | `value_str` | A true prefix, then a terminated FString (not an FName) |
| `ServerActiveEffects` | `EffectID` | `value_i64` | Signed 64-bit effect ID, handle 3 or 4 depending on the declaration |
| `ServerActiveEffects` | `SourceID`, `Socket` | `value_str` | FName spelling or decimal hardcoded name index. Source and effect IDs trade handles. |
| `ServerActiveEffects` | `249` | `value_str` | Three doubles on the wire, rendered as a tuple. No rotation conversion. |
| `RequestedIgnoreActors` | its child | `value_i64` | Packed NetGUID |
| `TrackedRewards` | `LocalizedRewardName` | `value_str` | The FText history tree as JSON, below |
| `FocusProjectiles` (every character PC group and `Pawn_Gumshoe_E_PossessableCamera_C`; admitted builds [above](#whats-new-in-this-branch)) | `FocusProjectiles` | `value_i64` | IntPacked NetGUID; on the public fixture these matched actor opens of projectile archetypes, but the final GUID path map does not resolve them. Requires both declarations: parent/member handles 45/46 (12.04+) or 47/48 (11.06-12.03), name `FocusProjectiles`, checksums 957945936 and 831657485; a mismatch stays raw and moves `focus_projectiles_declaration_refusals`. One trailing zero byte on an empty delta is spared and counted. References are not resolved to paths and imply no gameplay credit. See [the route](archive/PHASE_C_FOCUS_PROJECTILES.md) |
| `ActorListTransitionContext.Actors` (admitted builds [above](#whats-new-in-this-branch)) | `Actors` | `value_i64` | IntPacked `AActor*` NetGUID; declarations at 0/1 (11.06) or 1/2 (11.07+), checksums 898531397 and 4246115841; one trailing zero byte on an empty delta is spared and counted (`actor_list_actors_empty_trailers`) |
| `PlayspaceComponent.AuthPlayspaces` (all 29 builds) | `AuthPlayspaces` | `value_i64` | IntPacked playspace NetGUID; declarations at 2/3, checksums 3019321445 and 2423962200; empty-delta trailers spared and counted (`playspace_auth_playspaces_empty_trailers`) |

The three 0.9.0 property arrays are tabled under
[Structured-array routes](#structured-array-routes).

A reference of 0 is a null reference; a null `value_i64` means nothing was
decoded. Checkpoint rows also join on `checkpoint_index`. A malformed array
keeps its raw parent. Framing and preflight failures increment the array error
counter (`array.errors`). A measured handle that fails the declared name,
checksum, width or overlay guard increments `array_leaf_refusals`. An
unmeasured handle can remain raw without a refusal. If the route requires
every member to match, the whole refused walk also increments
`array_leaf_decode_errors`. This latter counter includes corrupt typed payloads
and duplicates in an otherwise clean structured walk. A repeated index in a
single-object preflight counts as an array error. `TransitionContext`
(`EquippableStateMachineComponent`) is a packed NetGUID in `value_i64` too, and
all its checkpoint observations are 0.

### TrackedRewards: Rewards is derived, not typed

`OwnerExclusivePlayerInfo.TrackedRewards[i].Rewards` is nine 32-bit windows
(handles 19-27; 22-30 on 11.06) that the overlay leaves raw.
`tools/extract_round_rewards.py` reads them from the parent array window, so
11.06 is covered too, although it emits no child rows. Each window is read as
a little-endian int32. Measured on 60 exports (11.06-13.10, 600 info actors):

| index | meaning | check | pass / total | control |
|---|---|---|---|---|
| 1 | credits | round-end Money, below | 8,624 / 8,624 classified, 0 unexplained | index 2: 8,129 unexplained; big-endian: 8,270 |
| 1 | credits (plant bonus, paid at once) | `TotalMoneyGranted` and `Money` step by the same amount within 1.5 s | 2,768 / 2,800 | +30 s shift: 0 / 2,800 |
| 4 | kills (only on `Kill` with Source 1) | per round, vs `AggregateKills` steps before the round result | 2,814 / 2,938 | `AggregateDeaths` 1,213 / 5,778; `AggregateAssists` 290 / 2,963 |
| 5 | ultimate points (Kill, Death, plant, defuse) | `NumUltimatePoints` rises within 1 s when below the match max | 10,148 / 10,880 | rewards with index 5 = 0: 1,491 / 9,680 |
| 0, 2, 3, 6, 7, 8 | unknown | zero on every element | 8,526 / 8,526 rounds | -- |

The round-end check: at each `EndOfRoundBeforeRewardsMoney` write E, the next
`Money` of the player (joined by the shared `Owner` value: 600 / 600) is
min(9000, E + credits of elements with `RewardGrantStrategy` 1):

| category | round ends |
|---|---:|
| equal | 7,090 |
| equal, a round-start grant (strategy 0, written with E: RoundNumStart, PistolWinBonus, MissingPlayer(s)) added after E | 969 |
| equal, that grant already in E (LoseSaveRound*) | 30 |
| equal, reset to the GameStart / OvertimeStart credits | 489 |
| balance already the expected value, so no Money row at round end (290 of the equal are capped at 9000) | 21 |
| player `ConnectionStatus` 1 or `bIsAfk` on some viewer's slot | 25 |
| unexplained | 0 |
| no Money after E | 1 |

The figures above describe the original audit. The current check orders
writes by replay time, packet and physical row. At the timestamp of E it
prefers the first `Money` write after E, then the last one before E. The
latter has its own counter since the two actors can serialize in either
order across packets. If neither exists, it checks the next write and the
prior balance. A reset overrides the ordinary payout calculation.

An overtime reset can arrive with a `MissingPlayer(s)` grant. The combined
case requires both immediate grants to start in the packet of E, no credits
paid at round end, E equal to the reset, and a `Money` write at the same
timestamp matching the exact sum within the credit cap. A matching later
purchase balance alone cannot establish this case.

Missing windows and unobserved slots are counted separately. An element
whose name or grant strategy has yet to arrive also leaves its slot
unobserved for this check.
Truncating an unseen slot emits no reward life. Connection state expires when
its viewer slot changes or disappears. A malformed account window increments
`SubjectUniqueId leaves not read` and cannot establish a disconnect.

A reward life uses one identity across the replay. Every nonzero controller
on its info actor must identify the same PlayerState, and another info actor
cannot claim that PlayerState. An untyped info owner leaves the join unknown.
An explicit zero clears the controller without changing the identity of
rewards already earned. This permits a disconnect before payment.

The reader checks actor scope, clocks, declaration handles, member widths
and canonical array framing. Each consulted child must agree with one leaf
on the same actor and channel in that packet. Duplicate children and a typed
balance or owner that contradicts its raw bits stop publication. Legacy
exports may omit the channel column or omit children altogether.
When a save grant and a missing-player grant straddle the balance write,
the separate split-grant category requires both observed balance steps.

Under the same controls the connection category stays at 20-38, so it does
not absorb a wrong reading.

**Why it is not typed.** The width and sign are not established: all 288,134
windows are 32 bits and no value is negative or above 65,535, so int32,
uint32 and a 16-bit read give the same numbers. The checksum does not settle
it either: the element seed recovered from `InstancesOfReward` (int32)
reproduces `RewardName` (FName) and `LocalizedRewardName` (FText), and all
nine `Rewards` checksums imply one type state at static indices 0-8, but no
type spelling reproduces it -- not `int32`, `uint32`, `float`, `int`,
`uint8`, `int64`, `double`, no string of 1-5 characters at all, and no
dictionary spelling of up to three words (124.7M tried), nor `int32` /
`uint32` / `float` inside a one-word nested struct. The type string stays
open.

### FText history trees

`LocalizedRewardName` (and the timer text below) keeps its raw bytes and adds
the whole text-history tree as JSON. History 11 is a string-table entry:

```json
{"flags":0,"history":11,"kind":"string_table","table":{"name":"/Game/GameModes/Bomb/BombMode_Strings.BombMode_Strings","number":0},"key":"Kill"}
```

History 3 is `kind: "format"` with a nested `source` tree and an ordered
`arguments` array; each argument keeps its name and wire tag, tag 0 as
`{"bits_u64":"1"}` (all 64 bits as a decimal string), tag 4 as a nested tree.
History 255 is `{"flags":0,"history":255,"kind":"empty"}` with a zero wire
length. Any other history or argument tag fails visibly and stays raw. The
reader bounds strings at 64 KiB, arguments at 128, depth below 16 and nodes at
256, and requires full bit consumption. No localized label is rendered.

### History 4: a formatted number

`FieldType::FTextTree` applies the same reader to a whole property:
`BombGameState_C.OverrideMatchTimerText` (and Swiftplay's copy), by exact
identity. It sends the empty form or a 376-bit history 4:

```json
{"flags":1,"history":4,"kind":"as_number","source":{"tag":3,"double":15.614009857177734},"format":{"always_sign":false,"use_grouping":true,"rounding_mode":0,"minimum_integral_digits":2,"maximum_integral_digits":2,"minimum_fractional_digits":2,"maximum_fractional_digits":2},"culture":""}
```

After the flags and history byte: the source type byte (only 3, a double, is
read; any other is refused), the double, an archive bool for whether
`FNumberFormattingOptions` follow, those options (two bools, the rounding-mode
byte, four i32 digit limits), and the culture FString. A non-finite double is
refused. On all 1,018 replays, 7,099 rows were history 4 and 14,005 empty, and
an independent reader (`validate_type_evidence.py`, `FTextTree`) agreed on
every row.

## Replay metadata

| Data | Source |
|---|---|
| Build / branch / version / changelist | `manifest` |
| Duration, timestamp (FDateTime), encryption/compression flags | `manifest` |
| Platform, build config, network checksum/GUID | `manifest` |
| Network and header versions, custom-version counts, header extension | `manifest` (`header_network_version`, `engine_network_protocol_version`, `custom_version_count`, `info_custom_version_count`, `valorant_header_extension`; every entry via `vrfkit inspect --json`) |
| Stats (packets / bunches / blocks / fields / RPCs / malformed / skipped) | `manifest` |
| playerLoadouts (subject → agent/skin/spray), matchID | `manifest` game_specific_data |

## Other

| Data | Source | Status |
|---|---|---|
| Ping / latency (ms) | `BombPlayerState.Ping` (16-bit, ms) | ✅ typed (SerializedInt{65536}) |
| Connection status | `ConnectionStatus` | ✅ |
| Movement-prediction reset on possession | `ShooterCharacter:ClientResetRemoteMovementPrediction.isPossess` (every character and pawn cache) | ✅ Bool; true on every one of 291,346 observed rows |
| Game mode (Bomb / Swiftplay) | group_path (`GROUP_ALIASES` maps Swiftplay) | ✅ parser-side |
| Other Blueprint properties typed by exact identity | `OnKillEffect_Base_C.Victim FXC` / `VictimFXC_Planted` (a `FXC_Finisher_*` class in `net_guids`); `FloatTransitionContext_C.Float`; `EquipRequestTransitionContext_C.TargetEquippable`; `ActivatableActorComponent_C.IsActivated` and `ActivatableActor_Selectable_Component_C.IsActivated`; the patches' `Has Succesfully Hit`; the removable objects' and reveal darts' `Target` (with the pre-13.01 net-toss and tracking-dart paths); `Ability_{Wraith_Q_NearsightMissile,Sequoia_Q_FragileMissilePrototypeEquipped}_C.Projectile` / `WarningActor`; the Cashew missile's `EndingStrikeLocation`, `RocketIndex`, `IsCurrentlyDoingInitialFlyOut` and its markers' `Seeking Missile Actor`; `Pawn_Killjoy_Q_StealthAlarmbot_C.IsArmed` / `IsBurrowed`; Breach's `Charge`, `ChargeDistance` and fissure `CharacterLocation`; `DefaultToTargetViewModeTargeting`; `Ability_Iris_Thumper_C.Is State Concuss`; `GameObject_Thorne_E_Wall_Segment_Fortifying_C.IsAlive_0`; `Actor_Sequoia_X_StandardArena_C.AssignedPlayspace`; `Switch_BlackMarket_2_C` lever state and times; `BP_Breakable_Simple_*_C.Destroyed`; the finisher effect objects' fields; `ActiveSlowTimeEffects` | ✅ each typed only at its exact group, name and checksum; the evidence per identity -- game-file property class, recomputed checksum, corpus decode and value checks -- is in `tools/fixtures/scoped_type_evidence.json`. Types say what the bits are, not what the game means by them |

---

## Limitations (replay-format, not parser bugs)

- **Display names** — the replay carries no player names, only account UUIDs.
- **Bare component groups** — a component such as `InventoryComponent`
  replicates under its instance name while the replay declares its layout under
  the native class (`AresInventory`). `KNOWN_SUBOBJECT_CLASS_PATHS` connects
  them (pinned in `crates/vrfkit/src/sink/paths.rs`). The map comes from the
  game's class hierarchy, not from names; a bare group on a new build needs
  "Reading component classes out of the game" below.
- **AbilitiesAndBuffsComponent** uses several physical routes. Read
  the [complete FastArray](GAS_AND_PATCHVOLUME_INVESTIGATION.md) with
  the measured 37-slot cache declaration. The bare handle-1 child and
  its preserved parent contain the same body. A named
  `ActiveGameplayEffects` parent has the whole array even where an RPC
  parameter walk stopped early. Count only the parent there. Keep
  histories component-local and leave an unobserved expiry open.
- **FName instance numbers are part of the name.** Number 0 means no suffix
  and N the suffix N-1, and the readers (`scalar::read_fname`) render it, so
  `MyEquippable` on `EquippableGroundPickup_C` and `MyEquippable_0` on
  `EquippablePickupProjectile_C` are distinct fields (as are `IsAlive` /
  `IsAlive_0` on Thorne's wall segments). `table.rs` spells the projectile's
  field `MyEquippable`, so that name entry never matches and the field
  resolves through `compatible_checksum` (`checksum_table.rs`, `ObjectNetGuid`).
- **spikeExploded** — not a limitation: `events.spikeExploded` is the canonical
  detonation signal and is always emitted. `RoundResults` records the round
  *win reason* (elimination/detonate/defuse), not whether the spike detonated,
  so it under-counts detonations and is not a reliable proxy.

---

## What's next (where to start)

Remaining work is [`FOLLOWUP.md`](FOLLOWUP.md). Start by bucketing the untyped
rows on `compatible_checksum` ([recipe](USAGE.md#fieldsparquet)). A new bare
handle is one sorted `OVERLAY_HANDLE_TABLE` line in
`crates/vrf-decode/src/table.rs`, pinned in `crates/vrf-decode/src/tests/overlay.rs`.

### Reading component classes out of the game

The bare group names -- `ZoomStateMachine`, `ReserveAmmo`, `CalloutRegionTracker`
and many others -- are component *instance* names, not classes, so nothing in a
replay says what they are. The installed game does say, and it does not need
decryption: VALORANT's IoStore containers are `Compressed+Signed+Indexed` with a
zero encryption GUID, so the `Encrypted` flag is simply off.

`tools/extract_component_classes` reads it (build and flags:
[USAGE.md](USAGE.md#reading-the-installed-game)). Given the `Paks` directory it
prints one row per component template -- the instance name the replay sends, the
package that owns it, and the class. The chain it follows:

1. `.utoc` -> chunk ids, compression blocks and the directory index. Only TOC
   version 5 is accepted, the one the 13.06 containers use.
2. Each `ExportBundleData` chunk starts with the package header -- name map and
   export map. Only the blocks the header spans are decompressed, with the same
   `oozextract` vrf-container uses for replay chunks, which keeps a full scan of
   the 30 GB of `.ucas` to seconds.
3. A component shows up in one of two export shapes. A Blueprint-added component
   is a `<Name>_GEN_VARIABLE` export; a component the C++ class creates is a
   subobject of the class default object (`Default__<Class>`) under its instance
   name. The first shape alone cannot reproduce the table: in 13.06,
   `InventoryComponent`, `AbilitiesAndBuffsComponent`, `CalloutRegionTracker`,
   `VisionComponent` and `DamageHandlerComponent` exist only in the second.
4. The export's `ClassIndex` is an `FPackageObjectIndex`. A `ScriptImport` is a
   hash, which `global.ucas`'s script object map -- a name batch followed by
   `FScriptObjectEntry` records -- turns into `/Script/<Module>.<Class>` by
   walking the outer chain. A `PackageImport` names a public export of another
   package; the tool follows it to that package's Blueprint class and on up the
   super chain to the first native class.

The game checks the result, which is what makes it more than a parse. On the
13.06 containers (17 containers, 379,670 TOC entries, 289,267 packages; the
tool prints each container's id, size and modification time, so a run can be
matched to the files it read):

- every one of the 80,800 script object paths the tool rebuilds hashes back to
  the index the game stores for it -- CityHash64 of the lowercased UTF-16 path,
  which is how the engine forms that index, so a wrong name or outer link
  cannot pass. The separators are not proved: the hash folds `.` and `:` alike
  into `/`, and the tool writes `/Script/<Module>.<Class>:<Sub>` and joins
  anything deeper with `.`, as the engine's `GetPathName` does;
- every package name hashes back to its chunk id, and agrees with the directory
  index's file name;
- every TOC file is consumed to its last byte, and 0 packages fail.

Anything the tool cannot resolve prints as `?`. UTF-16 names in a name batch
are **not** aligned to two bytes (aligning them misreads 26 packages).

What it does not read: the 17 legacy `.pak` files beside the containers. Their
indexes are encrypted, so a package stored only there would be invisible. Nothing
so far points at one -- every pair below came from the IoStore containers.

**The existing table reproduces** on 13.06: every pair a cooked asset can hold
came back with the class it already had, none contradicted, and
`AresAttributeSet_2` is in no package, as expected of a runtime subobject.
`MagazineAmmo` and `ReserveAmmo` are both `AmmoComponent`, whose handle 2 the
replay declares as `AuthResourceAmount`, so the hand-written `AmmoCount` handle
row was in the right place with the wrong word.

#### Pairs added from 13.06

Every bare group of at least 9,000 rows in the 1,018-replay corpus inventory
(builds 11.06-13.06) was looked up in the tool's output. A pair went in only
when all of these held,
measured over every replay's main-stream rows and, separately, every
checkpoint's rows:

- **one class.** The instance name has exactly one class across every package
  and both export shapes;
- **declared.** The replay declares that class's group wherever the bare group
  carries RepLayout rows -- rows whose `field_name` is null or carries no
  `_cnc_h` / unresolved-payload marker;
- **handles fit.** The handles those rows use are a subset of the handles the
  target declares in the same replay, and checkpoint rows of the handles their
  own checkpoint declares;
- **widths agree** wherever the target group also has rows of its own in the
  same replay, handle for handle.

The table records the original RepLayout measurements. The armour section
now also has a separate ClassNetCache mapping, described below.

| leaves | class | RepLayout rows, main | checkpoint | ClassNetCache rows left bare |
|---|---|---:|---:|---:|
| `Resume_StateMachine`, `Sprint_StateMachine`, `Slide_StateMachine`, `ProjectileStateMachine`, `EquipStateMachine`, `PrimaryTriggerActionStateMachine`, `EquippableStateMachine_Activate`, `LaserStateMachine`, `SelfResStateMachine`, `Ability State Machine (EquippableStateMachine)`, `TimerStateMachine`, `CloakStateMachine`, `SpontaneousEquip_StateMachine`, `EquippableStateMachine_Dart`, `EquippableStateMachine_Attack`, `EquippableStateMachine_PickUpOnCooldown`, `SwapCameras_StateMachine` | `EquippableStateMachineComponent` | 1,786,888 | 259,401 | 107,750 |
| `ShieldDamageSection`, `OverhealDamageSection` | `ChildDamageSectionComponent` | 45,157 | 246,317 | 0 |
| `PreventDeathDamageSection` | `AttachedDamageSectionComponent` | 572 | 10,087 | 10,115 |
| `PMAimToolingTarget` | `/Script/InputTooling.AimToolingSkeletalTargetComponent` | 34,662 | 543,324 | 0 |
| `Usable_PickUp` | `UsableComponent` | 18,512 | 0 | 0 |
| `StealthComp` | `SimpleVisualTimelineStealthComp` | 23,400 | 0 | 0 |
| `StealthV1AddedForAISight` | `StealthComponent` | 11,564 | 0 | 0 |
| `Collision Static Mesh` | `/Script/Engine.StaticMeshComponent` | 10,924 | 1,698 | 0 |
| `Comp_Ability_CooldownComponent1` | Blueprint `Comp_Ability_CooldownComponent_C` | 35,381 | 21,945 | 0 |
| `DamageSection_Vampire_Q_BloodArmor` | Blueprint `DamageSection_Vampire_Q_Heal_BloodArmor_C` | 13,055 | 19,396 | 20,967 |
| `ChooseTeleportSpot_StateComponent` | Blueprint `ChooseMapLocationOnNavMesh_StateComponent_C` | 14,866 | 1,939 | 3,505 |
| `AresAttributeSet_1` | `AresAttributeSet` (wire evidence, below) | 131,014 | 2,550,032 | 0 |
| `AttachedDamageSection` | Blueprint `BasicArmorAttachedDamageSection_C` (its own review, [below](#the-armour-section-attacheddamagesection)) | 212,885 | 34,124 | 607,676 |

Classes without a module are `/Script/ShooterGame`; the four Blueprint classes
are declared by the replay under their full `/Game/..._C` paths, which is what
the pairs name. In all, the 29 pairs of the first pass move 2,125,995
main-stream and 3,654,139 checkpoint RepLayout rows of the corpus inventory
from a bare group into a declared one; the armour pair, added after its own
review, moves 212,885 and 34,124 more.

`AresAttributeSet_1` is not a component, so it is held to `AresAttributeSet_2`'s
standard instead of the tool's: over all 536 replays that carry it, every
main-stream handle it uses (116 per replay) is declared by the native group in
that replay, every checkpoint's by that checkpoint (10,455 checkpoints), and all
2,681,046 rows are 32 bits wide, the width the named instance has on each handle
(124,280 per-replay comparisons, none different). The only pair whose widths
differ from its target's own rows is `PMAimToolingTarget`, on handle 2:
`AttachParent` is a packed object reference, so 16 bits against 24 is the size
of the NetGUID it carries. For four pairs of the first pass the target has no
rows of its own in any replay, so the width condition says nothing about them
and the other three carry them alone: `StealthComp`, `Collision Static Mesh`,
`DamageSection_Vampire_Q_BloodArmor` and `ChooseTeleportSpot_StateComponent`.
The armour pair is in the same position and was held to the declared property
types instead (below).

Re-exported on 92 replays against the parent commit, every row keeps its
identity in both field tables, only the remapped groups' rows change (all
named), every other file is byte-identical, and `check_component_remaps.py`
reads the new pairs `ok` or `absent` where it read the parent's exports
`broken`. The newly named rows without an overlay type (`CursorWorldLocation`,
`RelativeLocation`, `TargetID`) stay untyped until they are seen to decode;
`bStealthIsActive` and a section's `Life` have been typed since.

Not added, and why:

| group | rows | why not |
|---|---:|---|
| `PatchVolume` | 113,654 | Class `/Script/DynamicVolume.GroundVolumeComponent`, declared in 955 replays -- but in 915 of them its RepLayout rows include handle 0 (the preserved tails, 2,166 to 36,538 bits), which the target never declares, and handles 20-22 change meaning between builds. A [separate reader](PATCH_GEOMETRY.md#reading-the-component) resolves prefix handles against that replay's declarations and separates the [item grammar](GROUND_VOLUMES.md#wire-grammar) from these rows. |
| `MapTargetingState` | 1,086,282 | Two classes share the instance name: the Blueprint `StateComponent_RangeLimited_MultiMapTargeting_C` and the native `MapTargetingStateComponent`. A remap changes no row on any of 1,068 replays (661,474 stay bare on 627) and would read `broken` in `check_component_remaps.py` (see [Component remap](#component-remap)). |
| `DefenderAnnouncer`, `AttackerAnnouncer` | 52,239 / 41,964 | Blueprint `AnnouncerVOComponent_C`, declared in none of 1,018 replays; every row is ClassNetCache. |
| `BeforePostRoundTransitionSyncTimer` | 36,376 | `SyncedTimerComponent`, declared in 2 of 1,018 replays; every main-stream row is ClassNetCache. |
| `WaitForInitialKillOrAssistState` | 15,993 | Blueprint `StateComponent_WaitForKillOrAssist_Smonk_Child_C`, declared in none; ClassNetCache only. |
| `Comp_Equippable_Subequippable` | 36,702 | No export by that name in 13.06; the group is absent from 13.05 and 13.06 replays too. |
| `Switch_BlackMarket_5`, `RespawningPlummetShootable3_UAID_*` (two), `B_Site_Door_Switch_0`, `RespawningWallPlate2_2`, `RespawningWallPlate2_7`, `Drawbridge6` | 9,607-31,254 | Actors placed in a map, not components: no component export carries these names. |

**This is the one thing here that a game patch can silently invalidate.** A
renamed component stops matching and its handles go quiet again, and the replay
never named it either, so no unit test can see it.

`tools/check_component_remaps.py` is what watches for that. It needs only an
export -- not the game, not a baseline -- so it works on a replay from a new
build, which is exactly when the question comes up. For each RepLayout pair it
counts the RepLayout rows still bare under the leaf, and any at all is `broken`:
across the 92 re-exported replays not one of the 48 RepLayout pairs left a
single row bare, so healthy is exactly zero. ClassNetCache rows are excluded,
because the RepLayout-only remaps leave their RPC stream bare by design.

Each ClassNetCache pair is judged on the rows it routes against the
`<class>_ClassNetCache` group. Any bare ClassNetCache row is
`broken`; RepLayout rows under a ClassNetCache-only leaf are a printed count,
not a failure.

What the checker cannot see is a rename itself: the old leaf simply vanishes.
The renamed component arrives under its new name, which is why the checker
prints the bare groups no pair claims on every run. When that list or a
`broken` verdict points at a component, re-read its class from the new build's
game with `tools/extract_component_classes` rather than guessing a name.

#### The armour section, `AttachedDamageSection`

The bare leaf is Blueprint `BasicArmorAttachedDamageSection_C` (native
ancestor `AttachedDamageSectionComponent`), the only class four armour-item
packages give that name. Its rows sit on objects under `PlasmaArmorItem_C`,
`HeavyArmorItem_C` and `LightArmorItem_C` actors. The replay declares handle 2
`bAlive` (checksum 622178691) and handle 5 `LastKnownDamageOwner` (205313645),
and checkpoints handle 3 `Life` (962760191) as well; every row uses a declared
handle. `bAlive` is 1 bit on every row and is typed `Bool` through the checksum
table (every damage-section class declares that checksum).
`LastKnownDamageOwner` is a packed NetGUID that consumes its window exactly --
0, or the `DamageHandlerComponent` whose outer is the armour item's
`Instigator` -- and is typed `ObjectNetGuid`. `Life` is now typed `Float`
through its checksum 962760191 (224,044 rows on five groups and 26 builds,
finite 0.0..99999.0).

RPCs bind to the declared `BasicArmorAttachedDamageSection_C_ClassNetCache`.
Until that cache is available, the reader preserves the entire call. The
native parent's slot count cannot establish the Blueprint's handle width.
Clear-owner calls have a zero-bit marker. Set-owner calls expose
`MulticastSetNewDamageOwner.NewDamageOwner` as a packed object GUID.
The life RPC exposes `NewLife` when present, followed by `bNewAlive`.
A missing amount remains absent. Each parameter keeps its own raw window.

The RepLayout remap does not reach every armour block. In the 486 replays that also declare the
native `/Script/ShooterGame.AttachedDamageSectionComponent` group (exactly those
with Phoenix's `PreventDeathDamageSection` rows), `unique_leaf_match` resolves
the armour blocks to the native parent first, which declares `bAlive` only, so
handles 5 and 3 stay unnamed there. A consumer that wants the section's
properties reads both paths; moving those rows is a resolution-order change,
not a table entry.

### Closed: what the three mechanisms cannot reach

Some windows need a route and a build before their bits have an
interpretation. In particular, `ClientReplayReceiveInputEventProcessingCapture.InputEventData`
is a **tagged union**. The first byte is an IntPacked body length `n`.
The first four body bits hold a tag. The next bit has a tag-dependent
role. Zero padding rounds the body up to a whole byte, followed by a
separate trailer byte. The six tags and seven lengths were checked in
58,595,804 calls (117,191,608 paired parameter rows) across the
1,073-replay corpus. Every measured call framed and decoded completely.

| n | total width | windows | | n | total width | windows |
|---|---|---|---|---|---|---|
| 41 | 64 | 21,822,372 | | 12 | 32 | 4,155,935 |
| 15 | 32 | 18,943,664 | | 20 | 40 | 2,892,407 |
| 6 | 24 | 6,627,093 | | 28 | 48 | 3,398,445 |
| | | | | 13 | 32 | 755,888 |

The [input report](INPUT_EVENTS.md) separates timed button codes
(tag 0), slot selections (1), jump edges (3), equip and ownership
observations (4 and 8), and interaction edges (10). Tag 0 splits the
older framing tool's `sequence` into a four-bit code and a binary32
movement clock. Compare each edge with equipment, controller and movement
evidence. One held input can yield several shots. Many releases occur in
contiguous batches. Neither is a reliable count of deliberate actions.
The [item sequence report](INPUT_EVENTS.md#item-sequences) distinguishes
566,595 runs of tag-4 calls with trailer 1. Only 20,264 of 3,997,995
null references in those runs agreed with the preceding inventory write.
Keep a null capture separate from an observed inventory clear.

Two time fields are `Float`, in `value_f64` with their raw payloads kept:

- `ReplayLastTransformUpdateTimeStamp` tracks server time in seconds with a
  file-specific offset from replay time: near 10 s in 672 of 714 files,
  10.8--110.1 s in the rest, so never hardcode subtracting 10. Continuity
  across checkpoint restoration is unverified.
- `ServerMovementTime` (FiniteSpeed, Spline, FloatCurve and Precalculated
  movement groups) is an actor-relative movement clock in seconds;
  channel-open time only approximates its zero.

### Closed: RPC signature aliasing

Aliasing an undeclared RPC group to a declared sibling (the `GROUP_ALIASES`
shape) is **not worth doing**: of the 165,374 rows the 17 workable pairs would
type, 139,222 are reachable by checksum already and the rest rest on a shared
parameter name alone. It is also unsafe: `resolve_entry` retries the whole
order against the alias, handle fallback included, and parameter handles do not
correspond between signatures -- aliasing `MulticastNotifyHeal` to
`MulticastNotifyDamage_Base` reads `LifeChangeBySection` as `DamageDealt:
Float` on 1,918 rows, each leaving 145 residual bits.

Bit-width agreement is not evidence here. Every candidate pair consumed its bits
exactly, including the wrong one above; a 1-bit `Bool` read as `EnumByte` also
passes. Width is a necessary condition and nothing more.

### Closed: more name-resolved properties

Only the four `AActor` object references in `ENGINE_OBJECT_REFS` resolve by
name, and no other property should. `Owner` is safe because its *encoding* is
fixed, not because its name is standard: `ReplicatedMovement` is as standard a
name and is declared with two rotator widths and two location levels, so a name
rule would desync blocks or read a value 100x off without an error -- the
failure the
[per-class level](#replicatedmovementlocation-is-world-units-at-a-per-class-level)
prevents. `RelativeScale3D` and `CosmeticRandomSeed` split the same way.

**RPC parameters are categorically excluded from a *name* rule.** A parameter
name is scoped to one function signature: 38 of the 211 parameter names in this
replay carry more than one `compatible_checksum`, which is exactly the same
statement the checksum makes. Typing them by name would merge signatures that
the schema itself distinguishes.

`AllianceFilter` is not a counterexample: every group declares it under
checksum 2270825073 as 3 bits, and `apply_type_corrections.py` declares its
third donor `EnumByte` so the checksum learner keeps it.

A type change to the table goes through `apply_type_corrections.py`, as
[CONTRIBUTING.md](../CONTRIBUTING.md#generated-files--never-hand-edit) describes.
