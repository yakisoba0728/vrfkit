# Opt-in gameplay histories

Use a [dedicated reader](#independent-readers) when you need the details
of one family, such as paired Spike attempts or status intervals. Choose
[`FullTimeline`](#fulltimeline) to put several kinds of evidence in time
order. For callbacks in file order use [streaming](RUST_API.md#subscribe-to-gameplay).
For final rosters and kill attribution use the [match summary](RUST_API.md#read-a-match).

## FullTimeline

Use the [timeline command](USAGE.md#timeline) for JSON or
`vrfkit::gameplay::timeline` in Rust. For example, collect
footsteps, shots and damage in a single main-stream pass to review the
seconds before a hit.

```rust
use vrfkit::{ReadError, gameplay::timeline::{self, EventMask, FullTimeline}};

fn engagements(path: &str) -> Result<FullTimeline, ReadError<timeline::Error>> {
    let mask = EventMask::FOOTSTEPS | EventMask::FIRING | EventMask::DAMAGE;
    timeline::read_timeline_path(path, mask)
}
```

Use `read_timeline` for bytes, `read_timeline_reader` for a stable
`Read + Seek` input and `read_timeline_path` for a native file.
`FullTimeline` aliases `TimelineReport`. The mask selects which categories
appear in `enabled`, `counts` and `events`. Reading evidence needed by a
selected category does not enable extra output.

| Selection | Categories | Meaning |
| --- | --- | --- |
| `EventMask::ALL` | 23 | The original 17 history categories, the five in `CORE` and doors |
| `EventMask::EXTENDED` | 11 | Only the additional history categories |
| `EventMask::EXTENDED_ALL` | 34 | The union of `ALL` and `EXTENDED` |

Existing callers of `ALL` keep their original selection. On versions
without the extended masks, use the independent readers for those
families. `EventMask::CORE` combines `GAMEPLAY`, `DAMAGE`, `FIRING`,
`SPIKE` and `ECONOMY`. Add
`EventMask::DOORS` for [door and window observations](#world-doors).
A mask uses 64 bits. Avoid truncating it to a 32-bit integer.

With the extended registry, `EventMask::EVERYTHING` and
`EventMask::EXTENDED_ALL` are equivalent. To parse a selection from
text, use the single preset `all` or `everything`, or give distinct
category names separated by commas, such as `footsteps,regions`.
Parsing ignores case and surrounding whitespace. Empty, unknown and
repeated names fail, as do presets mixed with individual names.

Each observer processes evidence in physical order. After a successful
read the collector resolves deferred evidence and sorts by replay
milliseconds, packet ID, tag and category sequence. Container events
without a packet sort last at the same time. Counts measure evidence
rows. A death and its fatal damage may describe the same action. Use
`events` for typed evidence and `to_json()` for a selection of public
fields with replay-local references. Selections within `ALL` retain
JSON schema version 1. Selecting any bit from `EXTENDED` produces
schema version 2, even when that category has zero observations.
The default collector limit is 1,000,000 output rows. Budget separately
for the selected histories and any serialized output.

### Missing evidence and refusals

A strict read fails if any selected category refuses the input. To keep
successful categories, call `read_timeline_partial`,
`read_timeline_partial_reader` or `read_timeline_partial_path`. Inspect
`PartialTimelineReport.refusals` alongside `timeline.counts` before
interpreting a missing observation.

| Result | How to interpret it |
| --- | --- |
| Enabled with count zero | The projection completed and observed no rows. |
| Refused | The category has a recorded error. Its counts and all its rows are absent. |
| Unselected | The caller did not request this category. |
| Read error | Discard the entire result. Shared stream and clock failures and the event limit can still fail a partial read. |

## Independent readers

The 28 modules below live under `vrfkit::gameplay`. The byte reader
accepts a slice. Append `_path` for its native file equivalent, for
example `footsteps::read_path` or `spotting::read_spotting_path`.
The mask column identifies the group that includes the module's
main-stream observations. Individual flags use the uppercased module
name, such as `EventMask::SPIKE_ACTIONS` or `EventMask::INTERACTABLES`.

| Module | Byte reader | Mask | Evidence and interpretation |
| --- | --- | --- | --- |
| `spike_actions` | `read_spike_actions` | `ALL` | Plant and defuse actions, including paired attempts |
| `footsteps` | `read` | `ALL` | Footsteps, jump launches and landings. A sound event cannot establish who heard it. |
| `vision_effects` | `read` | `ALL` | Flash and nearsight casts, paths and affected targets |
| `crosshair` | `read` | `ALL` | Replicated settings reconstructed from sparse updates |
| `pings` | `read` | `ALL` | Communication pings |
| `zoom` | `read` | `ALL` | Zoom transitions |
| `ability_casts` | `read` | `ALL` | Ability cast observations |
| `world::interactables` | `read` | `ALL` | Replication of static map actors. Use requires separate evidence. |
| `statuses` | `read_statuses` | `ALL` | Combat status events and observed intervals |
| `gadgets` | `read_gadgets` | `ALL` | Gadget lifetimes anchored at spawn, with nested signals |
| `match_flow` | `read` | `ALL` | Round transitions, orb pickups and [Skirmish](RUST_API.md#skirmish) mode evidence |
| `mechanics` | `read` | `ALL` | Posture, movement speed bands and weapon transitions |
| `spotting` | `read_spotting` | `ALL` | Minimap snapshots and pulses. Line of sight needs independent evidence. |
| `buy_requests` | `read` | `ALL` | Buy-phase requests, clears and fulfillment |
| `loot` | `read` | `ALL` | Item pickup, drop, storage and custody |
| `voice_cosmetics` | `read_voice_cosmetics` | `ALL` | Voice requests, kill notifications and cosmetic updates |
| `agent_mechanics` | `read_agent_mechanics` | `ALL` | Agent-specific interactions such as targeting tablet updates |
| `regions` | `read` | `EXTENDED` | Map callout writes, resets and transitions |
| `melee` | `read` | `EXTENDED` | Impact geometry and explicit backstab flags. Damage needs separate evidence. |
| `performance` | `read` | `EXTENDED` | Server metrics and raw player-state ping values with no assumed time conversion |
| `rules_tuning` | `read` | `EXTENDED` | Runtime ability tuning, rules and match modifiers |
| `saved_state` | `read` | `EXTENDED` | Round, save and restore state. A saved value alone cannot establish a completed restore. |
| `world_clock` | `read` | `EXTENDED` | Replicated world clock, time dilation and slow-time requests |
| `interactions` | `read` | `EXTENDED` | Use targets, holds, progress and corpse interaction permissions |
| `physics_forces` | `read` | `EXTENDED` | Force predictions, applications and projectile state |
| `recognition` | `read` | `EXTENDED` | Champion selections, ceremony subjects and explicit clears |
| `loadout_state` | `read` | `EXTENDED` | Ownership, loadout, equipment and charge writes |
| `random_state` | `read` | `EXTENDED` | Comparisons of replicated random state. Draws and shot outcomes remain unknown. |

The readers for `statuses`, `gadgets`, `voice_cosmetics` and
`agent_mechanics` return the report directly on success. The others
return `Decoded<T>` with the projection in `value` and the traversal
summary in `summary`. Coverage varies by branch and evidence family.
Keep raw histories and summaries private. For crosshairs, footsteps
and vision effects, use `to_redacted_json()` for a shareable projection
and review it before sharing. Crosshair profile labels stay private.

### Checkpoint evidence

The standalone readers for `regions`, `performance`, `rules_tuning` and
`saved_state` also read independent snapshots. `FullTimeline` skips
checkpoints and includes only main-stream observations. For regions and
performance, use `main()` or `checkpoint(index)` on the history. Rules
and saved state expose `main` and `checkpoints` separately, and each
module provides `read_checkpoint` for a single indexed snapshot.
Keep the [checkpoint index](RUST_API.md#checkpoints) with each observation.
Matching actor numbers across snapshots do not establish a shared lifetime.

## World doors

Use `vrfkit::gameplay::doors::read_path(path)` or `doors::read(&bytes)`
for the opt-in main-stream projection. The facade re-exports
`vrf_game::world::doors`. To configure a reader yourself, use the builder's
requirements as shown below.

```rust
use vrfkit::{ReadError, ReplayReader, gameplay::doors};

fn door_history(path: &str) -> Result<doors::History, ReadError<doors::Error>> {
    let builder = doors::Builder::default();
    let reader = ReplayReader::new(builder.requirements());
    Ok(reader.project_path(path, builder)?.value)
}
```

`History.map` is `None` outside the measured global 13.11 build or when
the level cannot be resolved uniquely. A known map can still have an
empty `events` vector. Default gameplay and subscriptions omit this
projection. To request it on the CLI, include `doors` in your
[timeline selection](USAGE.md#timeline).

| Exact 13.11 observation | Property table | Independent function table |
| --- | --- | --- |
| Bind, Breeze and Fracture proximity door, `TimedDoorEvac_C` | `DoorState` handle 17 and `Transition` 18, bounded 3-bit and 2-bit values | Empty `MulticastRoundBegin`, function 0 |
| Ascent A Heaven window, `RespawningDestructible_C` | `bHidden` 1 and `IsAlive` 15, including explicit false | `OnDie` 0 with `DamageCauser` in its own parameter table, and empty `RoundBeginBroadcast` 1 |

Full receiver and function paths must match their declarations. A handle
alone is insufficient. Do not infer a position, use a wall plate as a door
witness, or carry a measurement over to a neighboring branch. The
[upstream change](https://github.com/michel-giehl/ValorantReplayParser/pull/27)
describes the original observations.
