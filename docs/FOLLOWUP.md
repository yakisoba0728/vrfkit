# Follow-up

The open work, the decisions deliberately not taken, and the one record the
reference export lacks.

## Resolved records

Point-in-time records live in [`archive/`](archive/): the
[2026-10-16 code review](archive/CODE_REVIEW.md) (fourteen findings F01--F14;
its [resolution ledger](archive/CODE_REVIEW.md#resolution-ledger) records every
fix, the failing-before regressions and the remaining Windows and
private-corpus limits) and the
[`FocusProjectiles` route evidence](archive/PHASE_C_FOCUS_PROJECTILES.md).

`BombPlayerState.UniqueId` and
`OwnerExclusivePlayerInfo.AllPlayersObfuscatedPlayerInformation[].SubjectUniqueId`
are typed `FUniqueNetIdRepl` (408 bits: one u8 prefix byte then two FStrings;
`value_str` compact JSON `{"prefix":248,"type":"Riot","id":"<uuid>"}`). The
full scan of 1,073 replays yielded 210,507 `UniqueId` rows on 29 builds
and 2,037,181 `SubjectUniqueId` rows on 19 builds. All 96,657 rows in a
29-build sample matched a manifest subject. The full scan also identified
[34 observer records](DATA.md#checking-playerstate-account-identity)
outside the player roster. `tools/extract_unique_ids.py` compares typed
values and subjects. `tools/check_unique_ids.py` checks the PlayerState
and observer identities and reports counts only.
The [connection comparison](CONNECTIONS.md) also verifies subjects in
all six array routes, including the extra player and observer slots.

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

## Considered and not done

- **The `BitReader::with_bit_len` failure arm after `take_completed`**
  (`crates/vrf-net/src/pipeline/mod.rs`). The accumulator sizes the buffer to
  the bit count it returns, so no input reaches it; preserving its payload
  would need a new `PartialPayloadReason` for a path nothing reaches.
- **Deleting the packet reader's partial tracker** (`track_partial_bunch`,
  `crates/vrf-net/src/packet.rs`). Nothing in the workspace reads it, but
  `RawPacketReader::read_packet` and `PacketReadResult::partial_error_count`
  are published API; deleting it would leave a field that is always 0.
- **Retiring a live actor whose channel a refused or discarded partial
  fragment reopened.** Every other arm that stops an open before it is read
  retires the displaced actor (`retire_after_failed_open`); this one needs a
  rule per discard mode inside a path the verdict leaves unscored.
- **Counting the bits after a cleanly read package-map export list.**
  `process_complete_payload` returns after the exports, so what follows is
  never read. No replay carries such a bunch to check reading on or a bit
  counter against, so the bunch fails `validate` and `verify_build_corpus.py`.
- **A team roster.** `Rounds[].Reports[].Interactions[].{ParticipantSubject,ParticipantTeamName}`
  gives one: in the 1,015 corpus replays that carry it (Bomb and Swiftplay; the
  public fixtures carry none), 364,312 pairs name `Red` or `Blue`, 0 subjects
  under both and 5 manifest players under neither, and the spike carrier's team
  is `extract_rounds.py`'s `attacker_team` on all 36,277 held custody intervals.
  valplay derives teams itself, and a second file would repeat account UUIDs.
- **Committing raw bits cut from private replays** so CI's real-bytes type
  check covers more fields: it would put private replay content in this
  public repository. The machine-local corpus sweeps cover them.

The reopen and package-map items have no input: over the 1,018 exports of the common audit,
`package_map_exports`, `must_be_mapped_guids`, `bunch_header_failures`,
`channel_state_limit_failures`, `channel_reopens_while_open` and
`partial_errors` are 0 on 563,030,549 main and 4,346,884 checkpoint bunches;
`vrfkit diag` on the same replays agrees, `rep_layout_export_bunches` included.

## The damage record only vrfkit emits

On `02d4d478` vrfkit exports one `MulticastNotifyDamage_Point` the reference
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
