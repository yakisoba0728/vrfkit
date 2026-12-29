# Optional gameplay observations

Use `vrfkit gameplay` for a main-stream match summary or
`vrfkit::gameplay::read_path` for the corresponding Rust values. Both read
the replay directly. Neither requires an export directory, Python, Arrow or
Parquet. Ordinary Reader and export calls skip gameplay analysis.

| To inspect | Start here |
|---|---|
| The match JSON format and coverage | [CLI output](#cli-output) and [public examples](#public-example-results) |
| Individual declarations and replicated fields | [Event helpers](#contract), [phases](#phase-observations-and-existing-python-tools) and [typed records](#typed-record-projections) |
| Bodies, reconnects and movement | [Whole-match roster](#roster-and-reconnects) or [packet-scoped timeline](#packet-scoped-body-identity-and-movement) |
| Spike ownership, deaths or rewards | [Custody](#spike-custody), [death ledger](#native-deaths-and-killdata) and [reward lifetimes](#reward-lifetimes) |
| Player state and purchases | [Connections](#connection-history), [inputs and inventory](#controller-inputs-and-inventory) and [credits](#credit-histories-and-purchases) |
| Effects and health changes | [Effect histories](#gameplay-effect-histories), [damage and health](#damage-and-health-histories), [casts and healing](#cast-statistics-and-healing) and [effect contexts](#cast-locations-and-effect-contexts) |
| Reused aim-tooling IDs | [Target registrations](#target-registrations) |

## Read a match

Use a [source build](ADOPTION.md) in the repository root. The `v0.9.0`
release binary predates this subcommand. Use a local replay and keep the
report private.

```bash
./target/release/vrfkit gameplay match.vrf
./target/release/vrfkit gameplay --json match.vrf > match.json
```

```rust
use vrfkit::gameplay::{self, KillMatch};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let (game, replay) = gameplay::read_path("match.vrf")?;
    println!("ReplayData blocks {:?}", replay.block_verdict());
    for player in game.roster.players() {
        let team = player.team().map_or("unknown", |t| t.as_str());
        println!("PlayerState {}  {team}  ({} reports)",
                 player.player_state_net_guid, player.team_reports.len());
    }
    for round in &game.rounds.played {
        if let Some(t) = round.spike.plant_ms {
            let holder = game.custody.carrier_at(t).and_then(|r| r.holder.carrier());
            println!("Plant at {t} ms, carrier {:?}", holder.map(|p| p.player_state_net_guid));
        }
    }
    for death in &game.ledger.deaths {
        if let KillMatch::Matched { observation_index, replication_lag_ms } = death.corroboration {
            let update = &game.ledger.observations[observation_index];
            println!("Event {} and field {} agree ({} ms)",
                     death.event_row_ordinal, update.parent_row_ordinal, replication_lag_ms);
        }
    }
    Ok(())
}
```

For an existing Reader pass, make a fresh `MatchBuilder::default()`. Use
`ReadOptions::default().with_wire_routes(MatchBuilder::WIRE_ROUTES)` to
include reward history and explicit eliminated-team evidence.
`gameplay::read_path` requests both `Route::TrackedRewards` and
`Route::RoundResults`. It counts movement without retaining sample
rows. To collect all other wire observations and their counts in the same
pass, use `with_wire_values(true)` with a Reader and match builder. Feed
every callback to `builder.observe(&event)`, including metadata. After the
Reader returns `Ok(replay)`, call `builder.finish(&replay)`. It verifies the
branch and the physical counts of actors, fields and native Events. Use the
summary from the same pass even when two files have matching counts. A
refusal invalidates the builder. `read_path` returns a gameplay refusal as
`ReadError::Consumer(MatchError)`. Successful completion can still include
network loss, skipped frames and fields beyond the measured routes. Inspect
`ReplaySummary` for those limits.

The builder keeps selected observations, actor lifetimes and player writes.
Memory grows with that evidence. Checkpoint callbacks never contribute to
the match. All source ordinals and vector indices below start at zero. File
order, packet order and the two clocks serve different purposes.

### Roster and reconnects

`game.roster.players()` yields PlayerStates with a validated BombPlayerState
`Subject`, in ascending GUID order. Its typed string must agree with the
entire FString. The account subject is sensitive. The Rust value redacts
its debug representation and exposes the string through `Subject::as_str`.
The CLI omits subjects, player names, native Event IDs and weapon themes.

`Roster::states()` also includes states with body writes and no subject.
`Roster::state(guid)` looks up a PlayerState. `Player::history` includes
every `SpawnedCharacter` write, including zero clears. The distinct nonzero
bodies are ordered by their last write. `character_net_guid()` returns the
last nonzero body even after a clear. `Roster::body(guid)` distinguishes
`Earlier`, `LastNonzero`, `MissingSubject`, `Conflict`, `Unknown` and `Null`.
Multiple PlayerStates claiming the same nonzero body leave it in
`conflicts()`. A conflicting subject on one state is an error.

A `RosterBuilder` alone needs only `observe(&event)` and `finish()`. Use
the whole-replay roster for reconnects. Use `MainIdentityTimeline` for
queries that must exclude future writes.

### Team evidence

`Player::team()` returns `Some(Team::Blue)` or `Some(Team::Red)` only if
at least one combat interaction names the subject and every such pair
agrees. Empty or conflicting evidence gives `None`. Use `reports_for(team)`
to inspect the counts. Role changes, scores, opposing players and the
reporter's own identity never determine the participant's team.

Each `TeamReport` in `player.team_reports` keeps the reporting actor,
component, packet and time in `source`, along with all three array indices,
the physical subject row and the parent row. The team occupies the row
immediately after the subject. The checked reader verifies the live
declarations and unique nested paths before projecting the children.
The roster requires the exact same
`Rounds[i].Reports[j].Interactions[k]` prefix, a valid
`OwnerExclusivePlayerInfo` actor and channel, and matching typed and raw
values for `ParticipantSubject` and `ParticipantTeamName`. Sparse writes
from separate updates never form a pair. These indices describe wire
positions. Use the [round table](#played-rounds-and-spike-evidence) for
played intervals.

`roster.team_coverage` counts all pairs, those without a matching roster
subject and individual fields without an adjacent partner. A repeated
subject on two PlayerStates shares the same reports. Counts in the coverage
object include each pair once. The `supported` flag requires a measured
interaction layout. The 12.10, 12.11 and 13.00 fixtures carried only initial
round reports. Unknown branches also have no enabled team projection.

### Played rounds and spike evidence

`game.rounds.played` follows replication order. `RoundTable::at(ms)` uses
half-open intervals from one reset to the next. The first observed phase
can open the first interval when a recording begins without a reset. A
trailing reset with no start still closes the previous round. Openings must
increase strictly. The first occurrence of each known phase supplies its
time. The named RPCs in the [phase table](#phase-observations-and-existing-python-tools)
must agree in order and time, after coalescing repeated confirmations.

`starts` retains native `roundStarted` declarations, sorted by Event time
with file order breaking ties. A unique declaration in an interval supplies
the round number. The measured reset-free opening also accepts a declaration
exactly 1 ms before its start phase. Missing or repeated declarations leave
the number unset. `RoundWin` counts agreeing retransmissions once. Its
`source` is the last corroborated update and `previous_sources` retains
earlier updates in physical order. Conflicting winners, roles, outcomes,
modes or eliminated-team lists cause `MatchError::Result`. In a nested
team entry, the winner must have the winning role and the opponent the
other role. Round ordinals never provide a missing wire number.

A surrender award can share the final start's index. Unjoined surrender
awards appear separately in `awarded`. Other unjoined results are an error.
Use `RoundTable::completed()` for joined non-surrender results.
`surrender_awards()` includes awards joined to a start, while `results()`
and `wins(team)` include awards as well as completed results.

Spike plant, defuse and explosion times come from strict native Events.
Replicated site, location, planter and defuser evidence is independent.

- Site codes 0, 1 and 2 mean A, B and C. `SiteSource` records
  `TimedBomb`, `PlantRpc`, `Both` or `OmittedDefault`. The default A
  requires adjacent location and nonzero planter rows from the same
  packet, time, channel, actor and component, with no site override or
  truncated plant call. A native timestamp alone cannot establish A.
  Actor instance names play no role.
- The two site sources and the two location sources must agree when both
  are present. Repeated single-valued evidence is counted and left unset.
  Locations preserve the three finite world coordinates.
- Attempts count distinct plant-start packet/time pairs. Tap counts include
  state writes of 1 and a same-component start/stop pair at a timestamp
  with exactly one start and no such write. A nonzero defuse section
  records reaching the half. Use the last `CurrentDefuser` write from
  the plant (or interval opening) through 100 ms after the defuse declaration,
  inclusive. A zero clears the estimate. At a tied clock the last physical
  write wins. `plant_start_calls` and `defuse_evidence` expose the underlying
  observations separately from the v1 estimates.
- `plant_attempts` needs a start observation somewhere in the replay.
  `defuse_taps` and `defuse_reached_half` require a plant time or site
  in this interval plus the corresponding source in the replay. Zero
  means that source was available but no qualifying occurrence was
  found. `RoundCounts` records unknown phases, repetitions, unplaced
  evidence, truncated calls and recovered taps.
- Strict ultimate-use and side-switch Events contribute timestamps only.
  `ultimates_used` is absent if the recording contains no ultimate-use
  Event. `switch_events` counts observed switches, including zero.

### Spike custody

`game.custody.intervals` includes every measured `BombEquippable_C.Owner`
write, even if the same owner was just observed. Each Spike needs one
actor open and may have a close. Ownership writes must be within this
lifetime. A conflicting class, reused Spike actor, invalid declaration
or inconsistent packed reference is a `MatchError::Custody`.
The projection is available with ordinary Reader options.

Intervals start in `(time_ms, packet_id, physical field row)` order for
each Spike and end at the next change or the Spike's close. The last
interval stays open when the actor has no recorded close. The combined
list is ordered by start time then Spike GUID. `round_number` uses the
latest native `roundStarted` at or before the start, with file order
breaking ties. This is independent of the played phase interval.

| `SpikeHolder` | Evidence |
| --- | --- |
| `Player` | The owner is a uniquely identified body in the whole-replay roster. `earlier_body` distinguishes an earlier body from the last nonzero body. |
| `Proxy` | The measured `Pawn_Aggrobot_SeekerNade_C` actor has an earlier actor-level `Instigator` identifying a roster body. The interval retains the exact instigator field row. |
| `Loose` | The owner has the measured ground-pickup or pickup-projectile class. |
| `Unknown` | The owner or proxy lacks sufficient evidence. No carrier is assigned. |

A changed proxy carrier splits the interval, including a clear. Actor
opens reset the proxy before their packet's fields. Closes reset it after
them. `owner_field_row` always locates the original ownership write.
`source` locates the change in fields or actors. The Rust value also
retains the observed owner class path. `in_hand` requires an explicit
`CurrentEquippable` or `NewCurrentEquippable` write on the owner naming
that Spike within the inclusive interval. Absence of a write gives
`false` and leaves the actual equipped item undetermined.

Use `game.custody.carrier_at(time_ms)` for a native Event. Event timestamps
can coincide with transitions and have no comparable packet key. Every
covering interval, including both sides of a tie, must identify the same
Spike, owner and carrier. A terminal close at this millisecond is
unresolved. Tied writes to the same owner return the last interval.
Custody at a plant and the replicated `planter_guid` are independent
observations.

### Native deaths and KillData

`game.ledger.deaths` preserves every validated `characterDeath` in Event
order. Each names two pawns. For each pawn the ledger examines the latest
strictly prior actor boundary and the latest matching top-level
`PlayerState` within that character lifetime. Mapping order is
`(time_ms, packet_id)`. Equal-coordinate writes must agree. Dormant wakes
with the same class preserve the opening. Changed classes, overlapping
opens and regressing lifecycles remain unresolved. An Event at a boundary
cannot establish which side it belongs to. `DeathIdentity` exposes the
status, actor class and source rows. The death round uses a unique strictly
prior native start, independently of the replication interval.

`observations` holds updates in physical parent and element order. A
complete observation establishes a component and index. A later
finisher-only change points back through `revises`. Duplicate bases,
unexpanded assist arrays, orphan revisions and changed owners are errors.
Check both `kill_data_supported` and `kill_data_parents`. Even a supported
branch can have no declared component.

A match requires identical resolved killer, victim and round, and an
update 0 through 50 ms after the death. Each side must have exactly one
candidate. `KillMatch` records the observation index and lag, no candidate,
or ambiguity. Each update has a candidate count and optional reverse index
into `deaths`. `DeathLedger::unmatched()` yields complete, unpaired updates.
`different_killers(update)` scans the native stream for a different
resolved killer in the same victim, round and delay window. It supplies
context only. The ledger never substitutes one killer for another.

### Reward lifetimes

`game.rewards` is `None` unless `Route::TrackedRewards` was selected. When
enabled, `RewardLedger` uses the complete
[`TrackedRewards` windows](RUST_API.md#declaration-checked-wire-values).
It groups the main stream by info actor in order of first appearance,
then applies each actor's writes in time, packet and physical row order.
It checks the number of windows against the Reader summary. A refused
window stops the projection so later changes cannot fill a gap silently.

Each `RewardLife` keeps the first and last writes and the final observed
values for one slot. A different name ends the old life and starts a new
one at the same index. Unwritten members survive a rename. A shorter array
removes slots in descending order. Reusing a removed slot starts with no
prior values. `RewardEnd` records the rename or truncation position, or
`Open` for slots still present at the end of the recording. An unobserved
slot removed by a resize only increments `unobserved_slots_truncated`.

An info actor links to a PlayerState when exactly one state shares any of
its nonzero `Owner` references over the whole replay. Both fields must
have the measured declaration and agree with their packed raw reference.
Use `game.roster.state(guid)` for the linked player's subject. This relation
does not establish body ownership at any particular time.

The nine `values.words` remain optional four-byte values. The wire cannot
settle their signedness. A write alone does not prove that a player's
balance changed. No credit total or payment time is inferred.

### CLI output

The default report numbers played intervals from one for display.
`Players with team` counts players with a resolved team. The JSON
`counts.team_pairs` counts observed report pairs, including repeats.
Use JSON for programmatic reads. The JSON report uses `schema_version` 1 and the following top-level values.

| Key | Contents |
| --- | --- |
| `replay_build`, `coverage` | Replay branch, block verdict, skipped checkpoints, partial and decode counts, unknown Events, `team_reports_supported`, KillData route and parent count |
| `counts` | Player, `team_pairs`, `unmatched_team_pairs`, `unpaired_team_fields`, played, awarded, death, match and unmatched totals, actor wakes, round diagnostics, `spike_owner_writes`, `spike_inventory_writes`, `custody_intervals`, `unknown_holders`, reward windows, lives, actor links and unseen truncations, including zeroes |
| `players`, `conflicting_bodies` | Replay-local PlayerState and body GUIDs, optional `team`, `blue_reports` and `red_reports` counts, plus contested bodies |
| `rounds`, `awarded` | Played intervals with both clocks, winner, spike and ceremony evidence, then separate surrender awards. A non-null `plant_custody_index` points into `custody`. |
| `custody` | Intervals with replay-local GUIDs, time bounds, `holder_kind`, inventory evidence, owner and instigator rows, and a `source_row` in fields for `owner` or `instigator` and in actors for `proxy_open` or `proxy_close` |
| `deaths`, `kill_data` | Physical Event and parent ordinals, identities, status, candidate counts, mutually unique indices, update members and revision links |
| `rewards` | One row per life with info and player references, slot, first and last times, physical parent rows, end reason, reward name, instances, codes and nine optional `word_bits` rendered as unsigned little-endian bit patterns |

A missing optional value is JSON `null`. References are local to the replay.
The CLI prepares the report after the read and joins finish. A successful
command means the report was produced. Check `coverage.block_verdict`
separately for `passed`, `failed` or `no_content_blocks`. Review the loss
and support counters before interpreting an empty array. Treat
replay-controlled text and local identifiers as sensitive when sharing.

## Credit histories and purchases

Use `vrfkit::gameplay::economy` to read individual credit writes, round
snapshots and purchase components. This projection runs independently of
the match summary. For a combined read, feed `economy::Builder` the same
callbacks as `MatchBuilder` and finish both with the same successful
`ReplaySummary`. Economy needs no wire routes or movement capture.

```rust
use vrfkit::gameplay::economy;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let (history, replay) = economy::read_path("match.vrf")?;
    println!("{} snapshots, {} purchases, {} unmatched snapshots",
        history.snapshots().len(), history.purchases().len(),
        history.coverage.snapshots_without_player);
    for row in history.snapshots() {
        let (Some(player), Some(start)) = (row.player_state_net_guid, row.round) else {
            continue;
        };
        let at_start = history.balance_at(player, start.time_ms).map(|w| w.value);
        let reported = row.start_money.map(|w| w.value);
        println!("round {} observed {:?} reported {:?}",
            start.round_number, at_start, reported);
    }
    println!("{} field rows examined", replay.field_rows);
    Ok(())
}
```

| Query | Evidence |
|---|---|
| `money(player)` | All three component properties, including pre-round writes, ordered by time, packet and zero-based field ordinal |
| `balance_at(player, time_ms)` | Last explicit `Money` through this millisecond, including resets. An initial grant alone leaves the balance unknown. |
| `before_rewards(info)` | Independent `EndOfRoundBeforeRewardsMoney` writes keyed by the owner info actor |
| `writes()` | Component histories then before-rewards histories, each ordered by actor and then time, including unlinked actors |
| `snapshots()` | One row per owner info actor and `RoundInfos` array index, ordered by that pair |
| `purchases()` | One record per equippable with a selected purchased-item property, ordered by first component time and then actor GUID |

### Reading a credit snapshot

The reader checks the group's exact declarations, the whole raw parent
and every expanded child. It preserves signed values and sparse changes.
`info.index` is independent of `info.round_number`. The latter must match
exactly one native `roundStarted` to supply a round window. At each update
the info actor and a subject-bearing PlayerState must uniquely share the
same current controller. Clears, conflicting writes at the same time and
packet, missing evidence or a change of player can leave the element
unlinked. Its array values and independent before-rewards evidence remain
available. Owner links use all writes through that packet and timestamp.

Both array start fields were zero from 12.04 in the measured
replays. Check `coverage.nonzero_start_money` and
`coverage.nonzero_start_loadout_values` separately before interpreting
them. Rust keeps the transmitted zeroes. The reported `start_money` comes
only from the money component, whose declarations on 11.x lacked that
field. No component-based starting loadout value is inferred.

A round includes its start and ends just before the next start. Unchanged
properties carry forward, with the original field ordinal. `money_low`
uses the reported starting credit, the carried balance and the in-round
balances outside reset boundaries. The reset interval starts at
`switchTeams` and ends at the next strictly later round start. A second
observed pattern has zero starting credit and a 5,000 grant at one
(time, packet), followed by a first start write of 5,000 in the next
window. `Reset::PairedGrant` identifies that pattern only outside a
side switch. Excluded writes remain in the history and can supply the
following window, except that a reset zero cannot supply starting credit.

`last_money` is the final in-round balance write, even if it was a reset.
Of 9,330 [public snapshots](#public-example-results) with this write and
`info.end_of_round_money`, 174 had different values. Keep both, and keep
`end_money_before_rewards` and `total_money_granted` separate. The
[reward ledger](#reward-lifetimes) tracks another source. None of these
observations alone establishes how much was spent.

### Reading a purchase

`Purchase::source` identifies the first purchased-item field in physical
order. Each property keeps its last explicit write. A missing reference
is `None`, a clear is `Some(0)`. The transaction source is an optional
five-bit code. `purchaseable` resolves the transmitted `Purchaseable` GUID
through the final registry. The class path is the equippable's first actor
record. The API adds no display name, price, payment or delivery claim.

A purchase uses the last round start at or before the first write. Equal
times choose the greatest declared number. The buyer comes directly from
`PurchasingPlayerState`. The first equippable `Owner` can identify a
different player through an unambiguous whole-replay body claim, including
a body before a reconnect. `purchased_for_other` compares known account
subjects and remains absent when either identity is unknown. The roster
contains sensitive account evidence. Avoid publishing it.

A malformed selected value, unsupported branch or skipped batch can fail
the builder. Check the accompanying transport and decoding counters even
on success. These histories use the main stream only.

Across 1,073 replays on 29 measured builds, 189,045 snapshots and
755,605 purchase records matched the Python economy fields after applying
its two all-zero display masks and joining its owner subjects back to their
unique player states. The check also compared source rows for 1,522,741
component writes and 180,867 before-rewards writes. Of the snapshots,
581 had no unique current player and 6,192 ended with an explicit array
balance different from the last component balance. The Rust API retains
both observations in those cases.

## Controller inputs and inventory

Use `InputTimeline` to ask which item a slot button could select at the
instant of the recorded input. This example prints aggregate coverage and
keeps player IDs, item references and raw windows private.

```bash
cargo +1.86.0 run --locked --release -p vrfkit --no-default-features --example gameplay_inputs -- match.vrf
```

The tracker consumes each Reader notification once in file order. Use
`ReadOptions::default().with_wire_routes(InputTimeline::WIRE_ROUTES)`.
The tracker requires both `InputCapture` and `MultiContents`, even on
replays with no writes. To feed both the tracker and a match builder in
one pass, call `with_wire_routes(MatchBuilder::WIRE_ROUTES)` followed by
`with_additional_wire_routes(InputTimeline::WIRE_ROUTES)`, or enable all
routes with `with_wire_values(true)`. A second `with_wire_routes` call
replaces the first selection. Each call to `observe(&event)` returns
a slice of `RecordedInput` for that callback. Non-record callbacks, including
all checkpoints, return an empty slice. Copy the records you need. Publish
only after the Reader succeeds and `finish(&replay)` verifies the branch,
field count, controller calls and multi-item updates. A refused call,
invalid state or inventory write, or missing base for a sparse update
invalidates the tracker. The replay's transport counters still matter.

| Evidence | Interpretation |
|---|---|
| `source`, `player_row_ordinal` | Controller coordinates and zero-based physical main field ordinal of PlayerID. InputEventData follows immediately in the same RPC. |
| `capture.player_id`, `capture.event` | A signed replay-local ID and one of the six measured [input variants](INPUT_EVENTS.md). A call can be repeated, ignored or released. |
| `association` | Look up the last preceding PlayerId on each Bomb or Swiftplay PlayerState. An unknown or contested ID stays unresolved. A unique state retains its source row and any preceding SpawnedCharacter write, including zero. |
| `slot` | On a slot button with a nonzero body reference and an observed ItemSlots binding, the inventory object, slot object, binding ordinal and selected contents. |
| `SlotContents` | `Unknown` means no contents write. `IndexUnavailable` retains the last list update. `Item` gives the exact write for this index. A zero item records an explicit empty slot. |

Earlier writes in the same packet count even at identical timestamps. A
later write never changes a saved `RecordedInput`. A player ID alone does
not establish a PlayerState or character NetGUID. The association describes
preceding fields. For opens, closes and lifetime conflicts at a packet
boundary, use [MainIdentityTimeline](#packet-scoped-body-identity-and-movement).

`timeline.inventory()?` gives the bindings after the most recent callback.
`InputSummary::inventory` retains the final bindings, including on older
measured branches with no controller layout (`supported == false`). Compare
`slot_writes + single_writes + multi_writes` with the [Python action
receipt](INPUT_EVENTS.md) only on supported builds.

Iterate `slots()` in actor and slot order or call `lookup(actor, slot, item_index)`.
An unknown binding returns `None`. Each contents lookup uses the slot object
on that same actor. A sparse update preserves untouched indices and their
write ordinals. Shrinking a list drops the removed entries. Neither a slot
selection nor a tag-4 equip request establishes what the character equipped.

## Connection history

Use `gameplay::connections` for the main-stream player changes and
controller writes described in [Connection evidence](CONNECTIONS.md).
This opt-in library projection also works with default features disabled.

```rust
use vrfkit::gameplay::connections::{self, State};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let (history, replay) = connections::read_path("match.vrf")?;
    println!("ReplayData blocks {:?}", replay.block_verdict());
    for row in history.changes() {
        if row.state == State::Conflict {
            let player = row.player_state_net_guid;
            let votes = history.votes_at(player, row.time_ms);
            println!("{} views disagree at {} ms", votes.len(), row.time_ms);
        }
    }
    Ok(())
}
```

To combine this with another analysis, pass every Reader notification to
`connections::Builder::observe` on a fresh default builder. On successful
completion, call `finish(&replay)` with that read's summary. The builder
uses field and actor rows, with no extra wire routes required. It skips
checkpoint observations. It holds selected array rows privately until
the identities and controller links for the whole main stream are known.
It refuses inconsistent sources. Inspect the replay summary separately
for missing data or decode failures.

* `players()` gives local PlayerState GUIDs and the independently checked
  one-byte BombTeam component codes. These codes check that one view
  contains players of a single team. They do not fill in a missing
  combat report. Observer slots have no player result.
* `controllers()` preserves every PlayerState.Owner write in physical order
  with its raw bytes and previous write. `view_owners()` gives the separate
  OwnerExclusivePlayerInfo.Owner writes grouped by view. `owner_at(view, t)`
  distinguishes an absent write from an explicit zero.
* `times()` lists the distinct owner-view update times. `votes_at(player, t)`
  includes every view with a nonzero owner and a slot for this player at
  the end of millisecond `t`. A later physical write at `t` counts. A write
  at `t + 1` does not. Each vote retains separate field ordinals for the
  controller, latest array and last explicit subject, AFK and status writes.
  All ordinals start at zero in the main fields table.
* `changes()` reports when the distinct set of `(afk, status)` pairs changes.
  One pair gives `Consensus`, even with only one witness. No pairs gives
  `Missing`. Multiple pairs give `Conflict`, including transitions between
  different conflicts. `next_consensus(player, t)` intentionally looks ahead
  to the first strictly later consensus change.
* `coverage` counts original parent arrays, bits, changed slots, leaves and
  expanded children. A base array and its owner-view copies are checked
  independently. Only owner views vote. No child counts as a second update.

The measured status range is 1 through 4. These numbers carry no asserted
engine labels. A clear of a controller reference does not establish why it
cleared. The result excludes account strings. Treat local actor histories
and AFK observations as sensitive.

## Gameplay effect histories

`gameplay::effects::read_path` follows `ActiveGameplayEffects` updates on
each component. The same item can arrive through several physical
[wire sources](RUST_API.md#declaration-checked-wire-values). The history
preserves the source of each first and last change and explicit deletion.

```rust
use vrfkit::gameplay::effects::{self, End};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let (history, replay) = effects::read_path("match.vrf")?;
    println!("{} refused windows, blocks {:?}", history.refusals().len(),
             replay.block_verdict());
    for item in history.lifetimes() {
        if let End::Deleted(at) = item.end {
            println!("{} updates, last at row {}, deleted at row {}",
                     item.observations, item.last.row_ordinal, at.row_ordinal);
        }
    }
    Ok(())
}
```

* `lifetimes()` follows the first physical write to each item, with ties
  in wire order. The key includes actor, component and signed replication
  ID. A repeated ID on another component has an independent history.
* A changed start clock increments `start_time_changes`. The last server
  world time is distinct from the replay millisecond. Keep the transmitted
  duration and stack count even on a repeated update. No duration or gap
  supplies a deletion clock.
* Each component starts at base key zero. An unexpected base interrupts
  that component before any deletes or changes in the new window.
  A different definition for the same active ID interrupts just that ID.
  An orphan deletion is counted. A later change can reuse a deleted ID.
* `End::RejectedWindow(index)` points into `refusals()`. A refused window
  invalidates open items on its own component and clears that key. A
  history still open at the end retains `End::StreamEnd`. Interruption and
  end of stream make no claim about removal.
* `coverage` includes main route counters and the separate changes,
  deletions, interruptions and repeated updates. Check the accompanying
  replay summary for transport losses. Definition paths must agree with
  the final main registry. The history is local to one replay.

For a combined read, include `effects::Builder::WIRE_ROUTES` in the
selected routes. Pass every reader event to `observe(&event)` and call
`finish(&summary)` after the read succeeds. This builder ignores checkpoint
snapshots. To inspect the original changed items, context or either nested
array, read `wire::Value::GameplayEffects` in the same callback. Snapshot
observations use their own registry. These updates do not establish an
ability cast or identify a player to credit.

## Damage and health histories

Use `gameplay::health::read_path` for the main-stream calls and the earlier
observations that support each comparison. The [wire reader](RUST_API.md#damage-and-health-calls)
also exposes individual calls while their original rows are still available.

```rust
use vrfkit::gameplay::health::{self, TOLERANCE, Update};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let (history, replay) = health::read_path("match.vrf")?;
    for link in history.links() {
        let call = &history.calls()[link.call];
        if let Ok(value) = &call.result {
            if let Update::Heal(heal) = &value.update {
                let recipient = link.recipient.map(|b| b.player_state_net_guid);
                println!("{} ms, recipient {:?}, heal {}",
                         call.source.time_ms, recipient, heal.heal_taken);
            }
        }
    }
    for section in history.balances() {
        if let Some(diff) = section.residual.filter(|d| d.abs() > TOLERANCE) {
            let call = &history.calls()[section.call];
            println!("row {}, section {}, difference {diff}",
                     call.fields.start, section.section.component_net_guid);
        }
    }
    println!("{} rejected calls, transport {:?}",
             history.coverage.rejected_calls, replay.block_verdict());
    Ok(())
}
```

For an existing pass, select `health::Builder::WIRE_ROUTES` or a superset.
Pass every callback to a fresh `health::Builder::default()` with
`builder.observe(&event)`, then call `builder.finish(&summary)` after a
successful read. Completion verifies the branch, main actor and field
totals, actor continuity and all five route counts. A failed callback
invalidates that builder. A malformed call stays in `calls()` with its
error and range and interrupts the affected actor's section comparisons.
Checkpoint callbacks never enter the history.

| History | Interpretation |
|---|---|
| `calls()` | Physical main field ranges, the route and typed result. `amount_residual` compares damage taken plus signed deltas or the restoration amount minus its delta. It is absent for omitted lists and independent section broadcasts. |
| `balances()` | One entry per transmitted section in wire order. `previous` and `prior_to_previous` index the same slice. A missing registry path leaves the reference intact. A null or repeated reference never starts a comparison. |
| `sweeps()` | Consecutive section broadcasts in the same millisecond with the same handler, respawn number and distinct section set. Each has a different leading section and the next event index. A complete sweep has every section in the lead once. `changed_sections` lists any balance differences within it. |
| `assists()` | One entry per assist. Use `call` and `element_index` to find the original values. PlayerState and dynamic equipment openings are actor ordinals. A class reference has a declared class and package and no actor opening. |
| `evidence()` | Relevant body, owner, instigator and transform writes. An invalid later reference shadows an earlier assignment. A zero reference stays explicit. |
| `links()` | One record per decoded heal, decay or section broadcast. Each recipient or sender requires reciprocal earlier PlayerState and SpawnedCharacter references in live actors. A controller needs both matching Owner writes. An ability origin carries the full measured owner chain and independent instigator writes. |
| `intervals()` | Two adjacent observations of the same leading section and source. Each interval keeps the balance difference and comparison change separately. Rates divide that change by a strictly positive elapsed clock only. |

A section comparison requires the same actor, handler and channel, earlier
physical rows, and nondecreasing packet numbers and replay times. The
comparison adds the signed delta for damage and healing, and subtracts it
for decay and independent section broadcasts. `opposite_residual` checks
the other sign. `prior_to_previous_residual` checks an older observation.
`TOLERANCE` is 0.00002 and affects counts only. All three comparisons keep
the reported result, even when none of them balance.

Transform times belong to an actor and replay millisecond. A single
matching-channel write can corroborate several calls. Two or three writes
require as many heal or decay calls of one kind, alternating strictly in
both packet and field order with increasing transform times. If that
check fails, `clock.rows` retains the candidates and `clock.reading` is
absent. Network time comes from the section broadcast. Replay time
comes from the packet. Each rate uses only its own clock.

Memory grows with actor lifetimes, relevant writes and calls, including
candidate clock rows retained until matching. To process just the original
calls with packet-local storage, select `vrfkit::wire::health::ROUTES` and
consume `Value::Health` in the Reader callback. The existing match CLI and
`gameplay::damage_events` projection keep their original scope.

## Cast statistics and healing

Use `gameplay::abilities::read_path` to follow `AbilityCastsThisRound`
across main-stream updates and compare healing counters with independent
calls. Each `Write<T>` retains its last explicit field ordinal, including
writes of zero. Account comparisons stay in memory. Neither the cast
history nor the saved positions contain subjects, hashes of subjects or
the enclosing array bytes.

```rust
use vrfkit::gameplay::abilities::{self, Prefix};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let (h, _) = abilities::read_path("match.vrf")?;
    for change in h.changes() {
        let frame = &h.frames()[change.frame];
        let effect = &frame.values.effects[usize::from(change.effect)];
        for target in &change.targets {
            if let Some(Prefix::Unique(proof)) = &target.healing {
                let value = &effect.targets[usize::from(target.index)];
                println!("cast {}, state {}, value {}, {} calls, lag {} ms",
                         frame.cast, value.player_state.value, value.value.value,
                         proof.calls.len(), proof.lag_ms);
                for &index in &proof.calls {
                    if let Some((call, _)) = h.heal_evidence(index) {
                        println!("  heal starts at field {}", call.fields.start);
                    }
                }
            }
        }
    }
    println!("{:?}", h.coverage);
    Ok(())
}
```

| Accessor | Evidence |
|---|---|
| `updates()` | Every component update, including clears. `fields` is a half-open physical range ending just after the parent. `widths` records the exact handle and bit count of each row. `shapes` records nested paths, capacities, transmitted positions and any extra terminator. |
| `frames()` | The contents of each position after applying an update, including unchanged positions. `values.player` requires one earlier matching PlayerState account. `source` also requires independent reciprocal body references. A controlled form needs its own state, instigator and a common owner for the form, body and state. |
| `casts()` and `cast_frames(i)` | First and last frame indices and every intervening observation of the same cast. Within a component, match the resolved player state, round, slot, cast time and location against the preceding array. Equal keys are ranked from the end. A missing identity starts a separate observation. |
| `changes()` | New or changed effects with the current targets. Match effects by statistic and string table plus key, then targets by player state. Only a unique predecessor supplies a difference. Disappearing records have no implied negative value. |
| `heals()` and `health()` | All original heal calls, including unresolved origins, missing inventory and calls unused by a comparison. `Heal.counter` indexes `changes()` and its target list. `heal_evidence(i)` returns the call and its supporting links. |

An update truncates the previous array to its announced capacity and
must supply every new position. A complete scalar replacement at a cast
position clears its former child arrays first. The reader checks each
projected child against the exact parent bits and the packet's declaration.
The measured maximum capacities are 16 casts, five locations, three
effects per cast and five targets per effect. `coverage.parent_bits` counts
each outer array once. `projected_bits` includes all retained child widths.

Only statistic 9 with the combat report table and the `HealingDone` key
receives the counter comparison. A call needs a confirmed origin, sender,
controller, recipient, unambiguous round and one prior inventory selection.
The comparison groups calls by character, sending state, round, slot and
recipient state. It checks consecutive unconsumed calls preceding the
explicit target write, rounding each addition to `f32`. The starting value
is the previous observation, or zero for an initial comparison. That
choice is recorded in `Proof.comparison.from_zero`.

`Prefix::Unique` means exactly one prefix agreed arithmetically. The call
has no direct cast reference. Counts with one fewer or one more call and
times shifted by 100 ms are controls only. An unchanged value consumes no
call. An ambiguous or unmatched comparison leaves the group unresolved
for subsequent comparisons. Use `h.unresolved(reason)` to count each reason.

For an existing pass, select `abilities::Builder::WIRE_ROUTES` or a
superset. Pass every callback to a fresh builder and call `finish` with the
successful summary. The builder checks the [health history](#damage-and-health-histories),
multi-item inventory and physical counts. Cast comparisons require at least
one round start, consecutive round numbers beginning at zero and strictly
increasing start times. A partial sequence can still be useful in the
[match summary](#read-a-match). Checkpoint callbacks are independent.

### Saved cast positions

Use [direct checkpoint reads](RUST_API.md#direct-checkpoint-reads) to
inspect a single snapshot without replaying earlier casts.

```rust
use vrfkit::{CheckpointReader, gameplay::abilities};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut file = CheckpointReader::open("match.vrf")?;
    if let Some(cp) = file.at_or_before(150_000) {
        let (saved, _) = abilities::read_checkpoint(&mut file, cp.checkpoint_index)?;
        for update in saved.updates() {
            for f in &saved.frames()[update.observed.frames.clone()] {
                println!("position {}, slot {}, player {:?}",
                         f.position, f.values.slot.value, f.player);
            }
        }
    }
    Ok(())
}
```

Each call starts field and actor ordinals at zero, with a new registry and
empty arrays. `SavedUpdate.observed.body` and `SavedFrame.values.player`
can use only earlier writes. In a checkpoint the matching PlayerState can
arrive several packets later at the same timestamp. `SavedUpdate.body`
and `SavedFrame.player` use the completed snapshot. `SavedFrame.source`
requires both to agree. Ambiguous assignments stay absent. Duplicate
component arrays, repeated writes to the same supporting property, mixed
times and sparse initial positions are errors. A snapshot supplies no
main-stream cast ID, inferred call sequence or cross-snapshot identity.

### Cast locations and effect contexts

Use `gameplay::abilities::contexts` to test whether an effect causer
opened at an observed effect location. A single pass keeps both complete
histories in `abilities()` and `effects()`. For a shared read select
`contexts::Builder::WIRE_ROUTES` and pass every event to the builder.

```rust
use vrfkit::gameplay::abilities::contexts::{self, Reason, View};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let (h, _) = contexts::read_path("match.vrf")?;
    let single_position = h.groups().iter().filter(|g| {
        g.direct.result(View::Final).is_ok_and(|link| link.active_by_packet)
            && g.direct.candidates(View::Final).count() == 1
    }).count();
    println!("{single_position} final links with one position and an active causer");
    for g in h.groups() {
        if let Ok(link) = g.direct.result(View::All) {
            let cast = &h.abilities().casts()[link.cast];
            println!("{} changes, first frame {}, observed earlier {}",
                     g.changes.len(), cast.first, link.observed_before());
        }
        if let Some(owner) = g.controlled_owner() {
            for report in [&owner.source, &owner.form] {
                println!("reporter {}, {:?}", report.reporter_net_guid,
                         report.result(View::All).map(|link| link.cast));
            }
        }
    }
    println!("{} conflicting groups",
             h.unresolved(View::All, Reason::MultipleCasts));
    Ok(())
}
```

Group the changes by three distinct nonzero dynamic references and the
optional context word. Absence and a written zero stay separate. The
word never selects a cast. The causer's first opening must include a
complete, finite spawn point with at least one nonzero coordinate. Each
location axis rounds to tenths, half away from zero, before conversion to
the actor's `f32` format. All three coordinates must agree exactly. The
first cast observation can precede or follow the opening by up to 20 seconds.

| View | Positions compared |
|---|---|
| `View::Final` | Last frame of each cast, including locations carried forward from earlier writes. |
| `View::All` | Every frame. An overwritten position can explain a previously unmatched opening or supply a competing cast. |

Inspect `g.direct.candidates(view)` even when a comparison fails. Every position
keeps the frame and field ordinal of each matching write, including
explicit rewrites. Several matching positions can agree on a single cast.
The reader checks them all and leaves the position ambiguous. The coverage
counters separate these groups from single-position matches.

To compare with [Python's cast report](GAS_AND_PATCHVOLUME_INVESTIGATION.md#compare-the-word-with-independent-cast-evidence),
start with the `single_position` filter above. Python requires one location
and a causer active in both packet and time order. A Rust direct link can
retain several locations from one cast, and reports packet order separately
in `active_by_packet`. Use `observed_before()` for the additional question
of whether the cast and a matching location had already appeared.

The actor interval must cover every change by time. The opening, cast and
changes must agree on the round. For `g.direct` the last preceding item
owner must be the source. The named slot must contain the item exactly once at the first
change. `Link::observed_before` additionally checks the causer's packet
interval and whether the cast and a matching location in this view had
already been observed. A carried row can predate its first appearance on
the cast. Both views are retrospective comparisons. They establish
neither the cause of the effect nor player credit.

Sometimes the item owner is a controlled form. `g.controlled_owner()`
requires an earlier instigator naming the source, a common PlayerState
with a reciprocal body reference, three matching controller references
and one occurrence of the item in the form's inventory. This evidence can
exist even when no location matches. `owner.source` checks casts reported
by the original body against the form's item. `owner.form` checks the
form's own casts. Each cast must name the observed slot and retain the
same reciprocal body on every frame. A form's reports must also retain
its controller. A shared point can match both reporters, each with its
own cast index. The coverage counters include their intersection.
`g.direct` and `h.unresolved` always use the original ownership check.

## Target registrations

The aim-tooling `TargetID` is a reusable byte. Look it up in the main
stream by packet number. A byte alone cannot identify one actor over
the whole replay.

```rust
use vrfkit::gameplay::targets;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let (history, replay) = targets::read_path("match.vrf", true)?;
    println!("{} reuses in {} packets", history.reuse_count(), replay.packets);
    for row in history.uses(0) {
        let first = row.source.packet_id;
        assert_eq!(history.at_packet(0, first), Some(row));
        println!("Target 0 opens on actor {} in packet {first}", row.source.actor_net_guid);
    }
    for snapshot in history.snapshots() {
        let main = &history.registrations()[snapshot.main_index];
        assert_eq!(snapshot.registration.target_id, main.target_id);
    }
    Ok(())
}
```

Pass `false` for main-only reading. To share a read, forward all callbacks
to a fresh `targets::Builder::default()` with `observe(&event)`. After the
read succeeds, call `finish(&replay)` with its summary. Ordinary actor and
field rows suffice. Inspect the replay summary for transport losses.

* `registrations()` preserves physical order, including byte zero. Each
  registration checks the actor open, channel, live declarations, enclosing
  actor of every component, attachment flag and original byte. A points
  attachment also checks its projected reference against the complete
  one-element array. The main-only Seeker component has its own layout.
* `at_packet(id, packet)` includes both opening and closing packets. It
  establishes no order within a packet. A missing close leaves a registration
  open through the last recorded packet. A reused ID needs a strictly
  earlier close packet. Unknown IDs, gaps and out-of-range packets return
  `None`. The reader never predicts a skipped ID.
* With checkpoints enabled, `snapshots()` preserves each independent
  registration and its main index. Matching requires the actor, class,
  target component, attachment, lifetime and byte to agree. Checkpoints
  use their own packet numbers, channels and GUID registries. The checkpoint
  index distinguishes repeated checkpoint names.
* `history.main` and `history.checkpoints` report shape counts, field rows,
  source bits and actor closes. A projected child counts as a row. Its bits
  count once in the original parent. Field ranges and actor ordinals start
  at zero in the corresponding main or checkpoint table.

See [the target ID comparison](REPLAY_EVIDENCE.md#follow-a-reusable-id)
for the limits of sequence predictions. This analysis does not establish
whether a player aimed at a specific actor.

## Observe individual Events

```rust
use vrfkit::{ReplayEvent, ReplayReader};
use vrfkit::gameplay::{GameplayError, GameplayKind, native_event};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut deaths = 0_u64;
    let summary = ReplayReader::new().read_path("match.vrf", |event| {
        if let ReplayEvent::ContainerEvent(raw) = event {
            if let Some(observed) = native_event(&raw)? {
                if let GameplayKind::CharacterDeath { killer, victim } = observed.kind {
                    deaths += 1;
                    // These are actor GUIDs. status() says Null or Unresolved;
                    // no account, PlayerState or movement join was guessed.
                    let _ = (killer.status(), victim.status(), observed.time_ms());
                }
            }
        }
        Ok::<(), GameplayError>(())
    })?;
    println!("{deaths} native death declarations; {:?}", summary.block_verdict());
    Ok(())
}
```

Run the complete aggregate-only example, including phase observations:

```bash
cargo +1.86.0 run --locked --release -p vrfkit --no-default-features \
  --example gameplay_events -- match.vrf
```

It prints no player identifiers. Recognized but invalid observations stop this
example through `ReadError::Consumer(GameplayError)`; a different consumer may
instead record the projection error and retain the raw observation.

## Contract

| Item | Meaning and limits |
| --- | --- |
| `native_event(&EventChunk)` | `Ok(Some(event))` for a supported validated declaration; `Ok(None)` for an unprojected group; `Err` for a supported group that fails validation. |
| `round_phase_event(&FieldRecord)` | Only use with main-stream `ReplayEvent::Records` fields. Other field names return `None`. A recognized phase field with unproven identity, absent/conflicting overlay or raw mismatch returns an error. |
| `GameplaySource::NativeContainer` | Native outer Event source with id, group, metadata, both header times, validated inner seconds and borrowed raw payload. There is no invented packet ID. |
| `GameplaySource::MainField` | Exact original field, including packet/channel, actor/subobject, schema identity, typed values and raw bits. It is a derived observation, not a native Event. |
| `GameplayEvidence` | `ValidatedNativePayload` or `ValidatedReplicationValue` describes exactly what was checked. It is not a probability or a claim of independent game-level confirmation. |
| `ActorReference::status()` | Zero is `Null`; every nonzero GUID remains `Unresolved`. No future GUID snapshot is treated as earlier identity evidence. |
| Time | Milliseconds come from the source. Zero remains a valid wire time. Native inner seconds must be finite and agree with `time1` within the shared measured 1.001 ms quantization bound. `time2` stays explicit and is not assumed equal to `time1`. |
| Publication | All callback observations are provisional until Reader completion. A later read error cannot roll back data saved by a consumer. Stage external output when all-or-nothing publication is required. |

The native projection calls `vrf_container::validate_known_event` in
`Strict` mode. It checks the payload layout, known group, time relation,
declared payload length, absence of unexplained trailing bytes and NUL
termination of UTF-8 or UTF-16 enum names. Export uses `Layout` mode,
which checks the group, layout and time relation. The individual helper
returns `Ok(None)` for ultimate-use and side-switch Events. The match
builder validates these and uses their timestamps.

## Phase observations and existing Python tools

The helper accepts only the observed
`/Game/GameModes/Bomb/BombGameState.BombGameState_C_ClassNetCache` actor field
`MulticastSetPhase.NewPhase`, checksum `3954716686`, and its canonical Swiftplay
alias `Swiftplay_EoRCredits_GameState.Swiftplay_EoRCredits_GameState_C_ClassNetCache`
with the same field and checksum. Its sole typed overlay must be a byte-valued
integer and equal the exact eight-bit raw window.

| Wire value | Rust observation | Existing Python relation |
| --- | --- | --- |
| 2 | `Reset` | `reset_ms`, corroborated by `ClientResetRound` in the full round extractor |
| 3 | `RoundStart` | `start_ms`, corroborated by `ClientRoundStart` |
| 4 | `BuyPhaseEnd` | `buy_end_ms`, corroborated by `ClientBuyPhaseEnd` |
| 5 | `UnnamedPostRound` | `post_round_ms`; no RPC provides a semantic name |
| 6 | `SideSwitch` | `side_switch_ms`, corroborated by `Multicast Side Switch Event` |
| Other byte | `Unknown(value)` | Preserved without a game meaning |

The individual helper returns repeated observations in arrival order.
It keeps no previous state. The match builder performs the interval joins.
Checkpoint fields must not be passed as main fields. The default Reader calls
skip checkpoint snapshots and report their count separately; optional
checkpoint delivery remains a distinct source and state scope.

For corresponding Python tables from an export, use the round and damage
extractors.

```bash
python tools/extract_rounds.py --export out/match --out out/rounds.parquet
python tools/extract_damage_events.py --export out/match --out out/damage.parquet
```

## Packet-scoped body identity and movement

`spawned_character_observation(&FieldRecord)` projects only the measured
BombPlayerState `SpawnedCharacter` identity and its canonical Swiftplay alias,
checksum `1413303948`, on the actor itself. The sole integer overlay must be a
u32 and equal a completely consumed, minimally packed NetGUID. Zero remains
an explicit null declaration. An unknown group, checksum, nested object,
conflicting overlay, truncated or overlong GUID or extra raw tail is an error.
Other field names return `None`. The exact borrowed row is available as `source`.

The body criterion comes from `tools/player_identity.py` and the existing
typed overlay. A pawn's `PlayerState`, `Owner` or `PossessedCharacter` is not
accepted as independent proof that it is a player's body. The timeline records observations before
an explicit packet boundary. No final `net_guids`
snapshot, manifest account, coordinate proximity or future write is used.

```rust
use vrfkit::{ReplayEvent, ReplayReader};
use vrfkit::gameplay::{IdentityError, IdentityResolution, MainIdentityTimeline};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut identities = MainIdentityTimeline::new();
    let mut resolved_moves = 0_u64;
    let summary = ReplayReader::new().read_path("match.vrf", |event| {
        if let ReplayEvent::Records(batch) = event {
            identities.observe_records(&batch)?;
            for index in 0..batch.movement.len() {
                let association = identities.movement_identity(&batch, index)?;
                if let IdentityResolution::Resolved(body) = association.identity {
                    resolved_moves += 1;
                    // This link identifies a PlayerState and body within this replay.
                    let _ = (body.player_state_net_guid, body.declaration.packet_id);
                }
            }
        }
        Ok::<(), IdentityError>(())
    })?;
    // Publish only after the read succeeds.
    println!("{resolved_moves} associated moves; {:?}", summary.block_verdict());
    Ok(())
}
```

Use a fresh timeline per replay and feed every main `Records` callback once,
in callback order. Checkpoint callbacks remain independent and must not be
fed to this main timeline. `observe_packet` is the equivalent entry point for
owned main actor/field rows; it requires the complete packet vectors in their
original per-vector order. It does not infer ordering between those vectors.
Partial-only final flushes do not add evidence. An invalid observation or
non-increasing packet invalidates the timeline, preventing an ignored error
from silently leaving an older relation active.

| Result | Exact meaning |
| --- | --- |
| `Null` | The queried character GUID is zero. |
| `Unresolved(reason)` | No current preceding declaration, unobserved packet boundary, missing/ended/conflicting actor lifecycle, prior-lifetime declaration, indeterminate same-packet order, or invalid timeline. |
| `Ambiguous { declarations }` | Multiple non-retired PlayerState declarations name this character, including declarations whose same-packet lifetime boundary is indeterminate. All source declarations remain available in PlayerState GUID order. |
| `Resolved(BodyIdentity)` | One current declaration names this character and both actor lifetimes are observed and compatible. The result borrows the complete declaration and both original actor opens. It is not account resolution or kill attribution. |

`resolve_before_packet(reference, packet)` considers only writes and lifecycle
events in packets strictly smaller than `packet`. Timestamps, including zero
and regressions, remain evidence but do not define ordering. The query can
reach at most the boundary immediately after the latest observed packet;
it cannot predict a later unseen stream. A later write cannot backfill an
earlier query. A null write or new body retires the current relation while
historical queries still see the previous relation. This differs intentionally
from the Python whole-export history, which keeps earlier reconnect bodies.

Only an actor `close` or replacement on an active channel ends its observed
lifetime. `dormant` releases the channel without destroying the actor, and a
later reopen preserves that lifetime. A different known class on wake or an
open while the GUID is still active on a channel makes the lifetime conflicting
from that packet onward. Earlier queries retain the original evidence.
After close/reuse a fresh body declaration is required; a declaration in the
same packet as a close cannot be assigned to one side of that close.
A declaration strictly before the new lifetime's prior end is retired from
current candidate selection, so it cannot make a fresh relation ambiguous.
A declaration in the same packet as that end remains a potential conflict;
discarding it would invent order between the lifecycle and field vectors.
Historical queries retain the original declarations and their earlier results.

`movement_identity(&batch, index)` uses the exact same-index movement row and
`MovementProvenance`. Its transport completion packet must equal the movement
packet, the initial packet cannot be later, and the complete batch must already
have been observed. The source's actor may be the replay controller: identity
uses the movement row's wire character GUID and does not equate those actors.
The returned structure borrows both original records unchanged.
The relation describes the observed transport window; it is not backdated
to the decoded move's server tick or a native Event timestamp.

The association requires a body relation established before the initial
fragment packet and no relevant reference write or lifetime change through
the completion packet, inclusive. A change in that interval stays
`Unresolved(ConcurrentChange)`, including an otherwise valid same-packet
write. The Reader's separate row vectors cannot establish its order with the
movement RPC. An identity that was already unresolved before the interval keeps
its own reason, such as `NoReference`. This deliberate loss of coverage prevents a plausible but
unproven association. Native death chunks have no main packet identity;
this layer provides no timestamp-based death/player join.

The timeline retains identity declarations and actor lifecycle evidence.
Memory grows with that history. The caller can drop it at any time.
Ordinary Reader calls and CLI exports skip this projection.

An aggregate-only example prints all four identity counts, including zeros,
without player identifiers:

```bash
cargo +1.86.0 run --locked --release -p vrfkit --no-default-features \
  --example gameplay_identity -- match.vrf
```

## Typed record projections

Five pure functions read the typed field rows a `ReplayEvent::Records` batch
already carries and return a `Projection<T>` (`items` and a `refused` tally).
The match builder uses round results and kill records. No row is changed.

| Function | Item | Source rows |
| --- | --- | --- |
| `damage_events(&[FieldRecord])` | `DamageEvent` (kind `Point` or `Base`, damage taken and dealt, the instigator, damager, kill-credit, causer and equippable references, `killed_target`, `alive_after_damage`, bone, wall penetration, and each `LifeChange`) | `DamageableComponent_ClassNetCache` `MulticastNotifyDamage_{Point,Base}` |
| `round_result_events(&[FieldRecord])` | `RoundResultEvent` (round number, result, winning team, role and mode, and each `TeamResult`) | `BombGameState_C` (including its Swiftplay canonical alias) `RoundResults` |
| `team_economy_events(&[FieldRecord])` | `TeamEconomyEvent` (index, replication id, loadout value, average loadout value) | the legacy `BombGameState_C` (including its Swiftplay canonical alias) `TeamEconomy[]`, which 13.02 and later no longer replicate |
| `kill_events(&[FieldRecord])` | `KillEvent` (victim, killing equippable, damage type, region, damage taken, timestamps, round, weapon theme, finisher flag, assisting players) | `PlayerMatchStatsComponent` `KillData[]` |
| `round_info_events(&[FieldRecord])` | `RoundInfoEvent` (round number, start and end money, start and end loadout value) | `OwnerExclusivePlayerInfo` `RoundInfos[]` |

A frame is the run of rows of one canonical group and name prefix that share
packet, channel, actor and subobject. The frame ends
where any of those changes, where an unrelated row of the same group appears,
where a member repeats, or after a parent row that follows its child rows. A
repeated member is the only sign of a second invocation in one packet, because
rows carry no invocation ordinal: a member the first invocation omitted and the
second sends before its first repeated one joins the first. Swiftplay's
canonical bomb game state alias is read as `BombGameState`, and unknown nested
members create no array element.

A member the wire did not send is `None`, never zero. A frame or element that
carries a member this module reads with the wrong value type is refused whole
and counted in `refused`. The reader follows partially walked damage parameters
with a raw row named after the function (same packet, channel, actor,
subobject and handle). The projection refuses those parameters together.
A zero-bit call, an empty parameter list or a call cut before its first complete
parameter cannot invalidate an earlier hit. If a caller supplies a nonempty
raw row without its bytes, the projection conservatively keeps the refusal.
`refused` counts only rows that matched. For array projections,
`parents_without_elements` counts matched parent frames with no indexed
children. That can mean an empty update or an unexpanded array. Both counters
can be zero if the parent name is absent or the group changed. A reference stays a bare
`ActorReference`; none is resolved to a player, no event is joined to another
and no credit is assigned. `RecordProvenance` names the first row each record
came from (`time_ms`, packet, channel, actor and the subobject GUID).

Some values need care:

- `RoundResultEvent.round_number` and `TeamEconomyEvent.index` are not wire
  values. The reader derives those rows from the element index, so they equal
  `index` and `element`.
- A `KillEvent` is one update of a `KillData[]` element, not one kill: a later
  packet can resend an element with only the finisher flag. Count the items that
  carry a `victim`, or key them by `(source.object_net_guid, index)`.
- `KillEvent.source.actor_net_guid` is the killer's PlayerState and `victim` the
  victim's. `CharacterDeath` names pawns. Use the death ledger for the
  time-local character-to-PlayerState join.
- `RoundInfoEvent.start_of_round_money` and `start_of_round_loadout_value` are
  filled on 11.06-12.03 only. From 12.04 to 13.11 the wire sends 0 on every row
  (5,582 of 5,990 money rows nonzero before the change and 0 of 183,055
  after, across 1,073 replays). Treat `Some(0)` on later builds as a
  placeholder. Use the money component for starting credits.
- `kill_events` is empty on 12.10, 12.11 and 13.00, with `refused` at zero: the
  reader has no `KillData` route on those builds, and the sampled exports
  had no named parent rows either.
- An empty `DamageEvent.life_changes` or `KillEvent.assisting_players` can also
  mean the nested array did not decode. Check the array walk counters.

```rust
use vrfkit::{ReplayEvent, ReplayReader};
use vrfkit::gameplay::{damage_events, kill_events};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let (mut damage, mut kills, mut refused) = (0_u64, 0_u64, 0_u64);
    ReplayReader::new().read_path("match.vrf", |event| {
        if let ReplayEvent::Records(batch) = event {
            let d = damage_events(batch.fields);
            let k = kill_events(batch.fields);
            damage += d.items.len() as u64;
            // An element resent without its victim updates a kill already counted.
            kills += k.items.iter().filter(|kill| kill.victim.is_some()).count() as u64;
            refused += d.refused + k.refused;
        }
        Ok::<(), std::convert::Infallible>(())
    })?;
    println!("{damage} damage, {kills} kills, {refused} refused");
    Ok(())
}
```

The `gameplay_events` example prints the five counts, refusal total and
parent frames without elements, zeros included. See also
`extract_damage_events.py`, `extract_rounds.py` and `extract_economy.py`
for the corresponding Python analysis of an export.

## Public example results

The [public 12.09 full match](MOVEMENT_COMPARISON.md#executed-public-input-verification)
and the three [CI inputs](../.github/workflows/ci.yml) exercise different
parts of the API. These counts come from `gameplay --json` and the
`gameplay_identity`, `gameplay_events` and `gameplay_inputs` examples at
`cb96bd5b`. All four ReplayData block verdicts passed.

| Build | Players | Resolved moves | Unresolved moves | Phase observations | Input calls | Played rounds |
|---|---:|---:|---:|---:|---:|---:|
| 12.09 | 10 | 2,126,838 | 507,191 | 85 | 66,542 | 21 |
| 12.10 | 1 | 8,907 | 0 | 26 | 217 | 7 |
| 12.11 | 1 | 3,001 | 0 | 23 | 169 | 6 |
| 13.00 | 1 | 4,991 | 0 | 22 | 423 | 6 |

All 2,634,029 movement rows in the full match were decoded. Only the
resolved subset had sufficient evidence for a packet-scoped player body.
There were no null or ambiguous movement references on these four inputs.

Across these exports, the shared values agreed with `extract_rounds.py`,
`extract_spike_carrier.py` and `extract_round_rewards.py` for 40 played
rounds, 121 custody intervals and 763 reward lives. For rewards, normalize
the end labels and compare the nine integers as unsigned 32-bit patterns,
preserving nulls. The three smaller fixtures contain no native deaths,
plants, defuses or explosions. See the
[12.09 death ledger](KILL_OBSERVATIONS.md#public-example) for a case
where a death has no matching KillData.

Across the [48 public full matches](LEGACY_BUILD_SUPPORT.md#reproducing-1106--1209),
shared Rust and Python values agreed for 985 played rounds, 4,888 custody
intervals and 33,351 reward lives. The Rust report also separated four
awarded rounds. The [KillData comparison](KILL_OBSERVATIONS.md#measured-builds)
includes unmatched deaths and finisher revisions.

The [51-input recheck](BUILD_VERIFICATION.md#public-recheck) combines those
48 matches with the three CI inputs. On these exports, the following Rust
records agreed with the corresponding Python fields.

| Records | Count | Comparison |
|---|---:|---|
| Credit snapshots | 9,386 | Key by info actor and array index. Apply Python's all-zero display rule independently to each array start field. Forty snapshots had no unique player. |
| Purchases | 33,333 | Key by equippable actor. Compare write time, round, class, item, buyer state, purchase-for-other flag, transaction source and current-session flag. |
| Connection changes | 2,589 | Key by time and PlayerState. Compare missing, conflict and consensus states, including any AFK and status values. |
| Votes on those changes | 12,903 | Compare view actor, controller, owner and array row ordinals and times, slot, AFK and status in order. |

These comparisons use replay-local references. They exclude names and
account strings. A purchase record can still lack a buyer or item.

### Comparing cast links

On the same 51 inputs, Rust and Python found the same 12,415 context
groups. The three short inputs contributed none. With `View::Final`,
4,083 groups had a direct Rust link. Of these, 196 had multiple matching
positions on the same cast and 63 fell outside the causer's packet
interval. Those sets were disjoint on this sample.

The [single-position and packet checks](#cast-locations-and-effect-contexts)
left 3,824 groups, exactly the groups linked by `extract_cast_effects.py`
across 3,791 casts and 102,032 updates. Compare groups by the three
references and the optional word. Cast indices belong to each reader's
own result. This check concerns retrospective matches. Only 908 of the
4,083 direct links also satisfied `observed_before()`.
