# Interpretation limits and open questions

Use [the data catalogue](DATA.md) for current typing and
[the build audit](BUILD_VERIFICATION.md) for measured scope.
The items below describe evidence still missing from those results.

## Remaining work

- Seek independent labels for the four [connection codes](CONNECTIONS.md).
  The per-player history agrees on all 162 base slots that differed
  after aligning roster indices. The five [open disagreements](CONNECTIONS.md#reconstruct-changes-without-checkpoints)
  started in the last 1,702 ms. A matching owner view explicitly
  wrote code 4 on all 10,858 [nonzero assignments](CONNECTIONS.md#compare-controller-assignments).
  Test the clear with code 3 before interpreting code 1 as a disconnect.
  Keep omitted and null owner references distinct.
- Investigate the exceptions in the [item sequence comparison](INPUT_EVENTS.md#item-sequences).
  Of 330,090 non-null runs followed by the same item with trailer 0,
  324,247 have a matching intervening write. Test the remaining runs
  before assigning an engine name to the trailer. Timed code 3 has
  several associations and the release-only codes still have no
  independent press evidence.
- Test [effect contexts](GAS_AND_PATCHVOLUME_INVESTIGATION.md) that have no
  unique cast match. Keep conflicting owner, avatar, causer and damage
  references distinct. An effect can stay open after the last observation.
- Find independent evidence for the `StopEffectType` labels. All 4,509,232
  transmitted values are the two-bit value 1. Keep omitted arguments
  separate. Investigate the one [target registration group](REPLAY_EVIDENCE.md#follow-a-reusable-id)
  that disagrees with circular allocation on 13.11. Reordering equal-time
  registrations accounts for the other 34 individual misses.
- Check each new build against the [preserved window inventory](RECOVERED_RPCS.md).
  The measured routes account for the 5,872,420 main markers and 1,682
  checkpoint tails. Verify the declaration, component and body in each
  stream before admitting another route.
- Do not claim effective HP or healing totals from the section views: the
  packet-eligible arithmetic disagreements and scalar warnings are wire
  clamping/accumulation semantics, and the full-corpus recheck is recorded in
  [section observations](SECTION_OBSERVATIONS.md).
- Investigate unresolved [heal prefixes and cast clocks](REPLAY_EVIDENCE.md)
  and the [mixed life snapshots](LIVES.md). Keep the original amounts,
  timestamps and body counters on disagreement.
- Check new `ReplicatedMovement` layouts against independent positions.
  The [seven additional classes](DATA.md#seven-more-replicatedmovement-classes)
  include stationary actors that have never transmitted a rotation. A
  nonzero rotation on that route still needs width evidence.
- Extend the measured [slot modifier layouts](INPUT_EVENTS.md#slot-modifiers-across-three-layouts)
  and [account forms](DATA.md#checking-playerstate-account-identity) only
  when observed. Keep unknown forms available as raw bits.
- The property-array routes are off where a build never carried them
  (`AuthUsingCharacters` on 12.10, 12.11 and 13.00; `VisibleCharacterOverrides`
  on 11.09, 12.06, 12.09, 12.10, 12.11 and 13.00; `SoundTheAlarm` and
  `EffectLocations` on 12.10, 12.11 and 13.00); admit one only after a replay
  with the array and every counter at zero.

## Boundaries to preserve

- The [Rust roster](GAMEPLAY_API.md#roster-and-reconnects) and
  [Python match report](USAGE.md#tactical-engagements-and-match-reports)
  use team evidence from combat reports. A player can lack an assignment.
  Keep player subjects out of shared summaries.
- In the 1,018-replay audit through 13.06, no package-map export bunch
  exercised a trailing payload. Do not infer support from zero errors on
  that population. Check new observations against both streams.
- Keep raw private payloads outside the repository. Use synthetic edge
  cases and record aggregate results with their denominators.

## The damage record only vrfkit emits

On the 13.01 reference replay vrfkit exports one `MulticastNotifyDamage_Point` the reference
export `compare_rpc_params.py` reads lacks: packet 391880, actor 27232,
subobject 27244, channel 194, a killing blow of 29.45 dealt / 20 taken on
Gekko's Dizzy (`Projectile_E_Aggrobot_DiscTurret_PowerWave_C`). The record is
on the wire. Subobject 27244 is stably named `Damageable`, so its block header
carries no class NetGUID; vrfkit binds the class through
`resolve_cnc_for_instance_name` (`crates/vrf-schema/src/resolve.rs`), whose
`Component_ClassNetCache` suffix finds the only matching declared group.
Streams not derived from the record agree with it:

- The shooter, pawn 1466 (`Hunter_PC_C`), has `PlayerState` 268 (the record's
  `DamagerPlayerState` and `KillCreditPlayerState`) and `CurrentEquippable`
  26796 (the record's `EquippableUsed`).
- `DamageOrigin` is 1466's `movement.parquet` position raised 76.0 units, its
  view matches `DamageDirection`, and that direction is within 0.31 degrees of
  the vector to `DamageImpactLocation`.
- The victim is the projectile: its damage section goes from 20 to 0, and two
  packets later the actor's `Destroyed Logic` RPC arrives and its channel
  closes as `Destroyed`.

`compare_rpc_params.py` lists this record as its one expected difference, keyed
by the replay's SHA-256 (from the reference `manifest.json`), packet, actor,
subobject, channel, function and the four compared values. Anything else on
this replay -- the reference gaining it, vrfkit losing it, other values, a
second record -- is reported STALE and exits 1; without the manifest a run
that otherwise matches exits 2. The same shape covers every RPC on a
subobject named `Damageable`: 1,989 invocations in 391 of the 1,018 replays,
on six projectile classes; only this one was checked against the reference.
