#![forbid(unsafe_code)]

//! Opt-in 13.11 timed-door and window evidence.
//!
//! Declarations follow [ValorantReplayParser PR 27](https://github.com/michel-giehl/ValorantReplayParser/pull/27).
//! A timed door carries no position. A window's death and round-begin calls
//! use its own function table. No wall-plate declaration is interchangeable.
use thiserror::Error;
use vrf_data::{BuildId, Scope};
use vrf_decode::doors as wire;
use vrf_engine::{Preamble, RecordOrder, ReplayEvent, ReplaySummary};
use vrf_records::{ActorRecord, FieldRecord, FxHashMap, FxHashSet, PacketSchema};

pub use wire::Value as DoorKind;
pub use wire::{
    DEATH_PARAMETERS, DECLARATIONS, Declaration, TIMED_DOOR, TIMED_FUNCTIONS, WINDOW,
    WINDOW_FUNCTIONS,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Map {
    Bind,
    Breeze,
    Fracture,
    Ascent,
}

impl Map {
    fn level(level: &str) -> Option<Self> {
        match level {
            "Duality" => Some(Self::Bind),
            "Foxtrot" => Some(Self::Breeze),
            "Canyon" => Some(Self::Fracture),
            "Ascent" => Some(Self::Ascent),
            _ => None,
        }
    }

    pub const fn class_path(self) -> &'static str {
        match self {
            Self::Ascent => WINDOW,
            _ => TIMED_DOOR,
        }
    }

    fn placement(self, name: &str) -> Option<(&'static str, &'static str)> {
        match (self, name) {
            (Self::Bind, "TimedDoorEvac3" | "TimedDoorEvac_822") => {
                Some(("Duality_Gameplay", "/Game/Maps/Duality/Duality_Gameplay"))
            }
            (Self::Breeze, "TimedDoorEvac_0") => {
                Some(("Foxtrot_Gameplay", "/Game/Maps/Foxtrot/Foxtrot_Gameplay"))
            }
            (Self::Fracture, "TimedDoorEvac_0") => {
                Some(("Canyon_Gameplay", "/Game/Maps/Canyon/Canyon_Gameplay"))
            }
            (Self::Ascent, "RespawningDestructible_2") => Some((
                "Ascent_Gameplay_Dynamic",
                "/Game/Maps/Ascent/Ascent_Gameplay_Dynamic",
            )),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct DoorEvent {
    pub field_row_ordinal: u64,
    pub time_ms: u32,
    pub packet_id: u32,
    pub channel_index: u32,
    pub actor_net_guid: u32,
    pub map: Map,
    pub kind: DoorKind,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct History {
    /// None for an unmeasured build or level.
    pub map: Option<Map>,
    pub events: Vec<DoorEvent>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum Error {
    #[error("incomplete main stream for door observations")]
    Incomplete,
    #[error("non-finite door observation frame time")]
    Clock,
}

fn scope(metadata: &Preamble) -> Option<(BuildId, Map)> {
    let build = BuildId::for_branch(&metadata.header.replay_version.branch)?;
    if build.version() != "13.11" {
        return None;
    }
    // Another known map makes even a directly registered class ambiguous.
    // Resolve both exact aliases before applying the measured-map filter.
    let mut maps = metadata
        .header
        .level_names_and_times
        .iter()
        .filter_map(|(level, _)| {
            vrf_data::LEVEL_PACKAGES.iter().find_map(|&package| {
                let (_, name) = package.rsplit_once('/')?;
                (level == package || level == name).then_some(name)
            })
        });
    let map = maps.next()?;
    if maps.any(|other| other != map) {
        return None;
    }
    Some((build, Map::level(map)?))
}

/// Return the exact actor name only for a directly registered class or a
/// complete level placement. Truncated and cross-map paths fail closed.
fn actor_name(map: Map, schema: PacketSchema<'_>, id: u32) -> Option<&str> {
    if id & 1 == 0 {
        return None;
    }
    let (leaf, parent) = schema.guid(id)?;
    if parent.is_none() && leaf == map.class_path() {
        return Some(leaf);
    }
    let (expected_world, expected_package) = map.placement(leaf)?;
    let level = parent?;
    let ("PersistentLevel", Some(world)) = schema.guid(level)? else {
        return None;
    };
    let (asset, Some(package)) = schema.guid(world)? else {
        return None;
    };
    let ids = [id, level, world, package];
    if asset != expected_world
        || schema.guid(package) != Some((expected_package, None))
        || ids
            .iter()
            .enumerate()
            .any(|(i, n)| n & 1 == 0 || ids[..i].contains(n))
    {
        return None;
    }
    Some(leaf)
}

/// Validate a single static actor property or function against the live
/// registry. For a whole replay use [Builder] to check actor channels too.
pub fn decode(
    build: BuildId,
    map: Map,
    schema: PacketSchema<'_>,
    row: &FieldRecord,
) -> Option<DoorKind> {
    if row.object_net_guid.is_some() || build.version() != "13.11" {
        return None;
    }
    let path = row.group_path.as_ref();
    let leaf = actor_name(map, schema, row.actor_net_guid)?;
    if path == map.class_path()
        || path
            == if map == Map::Ascent {
                WINDOW_FUNCTIONS
            } else {
                TIMED_FUNCTIONS
            }
    {
        return wire::decode(build, Scope::Main, schema, row);
    }

    // The walker can retain an anonymous instance property when no field
    // table is registered under the placement itself. Only exact registered
    // placements may borrow the property's independent support declaration.
    if path != leaf
        || row.field_name.is_some()
        || row.compatible_checksum.is_some()
        || !row.value.is_none()
        || schema.field(leaf, row.handle).is_some()
    {
        return None;
    }
    let key = match (map.class_path(), row.handle) {
        (WINDOW, 1) => wire::HIDDEN,
        (WINDOW, 15) => wire::ALIVE,
        (TIMED_DOOR, 17) => wire::DOOR_STATE,
        (TIMED_DOOR, 18) => wire::TRANSITION,
        _ => return None,
    };
    if !key.matches(schema) {
        return None;
    }
    let bound = FieldRecord {
        group_path: key.path.into(),
        field_name: Some(key.name.into()),
        compatible_checksum: Some(key.checksum),
        ..row.clone()
    };
    wire::decode(build, Scope::Main, schema, &bound)
}

#[derive(Debug, Default, Clone, Copy)]
pub struct Options {
    _private: (),
}

#[derive(Default)]
pub struct Builder {
    branch: Option<String>,
    active: Option<(BuildId, Map)>,
    channels: FxHashMap<u32, u32>,
    events: Vec<DoorEvent>,
    order: RecordOrder,
    invalid: bool,
}

impl Builder {
    pub fn new(_: Options) -> Self {
        Self::default()
    }

    fn static_opens(&mut self, actors: &[ActorRecord]) -> Option<FxHashSet<(u32, u32)>> {
        let mut index = (actors.len() > 8).then(FxHashSet::default);
        for actor in actors.iter().filter(|a| a.event == "open") {
            let key = (actor.channel_index, actor.actor_net_guid);
            if actor.class_path.is_some() {
                // There is no cross-row ordering between fields and actor
                // records. Never reuse a stale static binding for this pair.
                if self.channels.get(&actor.channel_index) == Some(&actor.actor_net_guid) {
                    self.channels.remove(&actor.channel_index);
                }
                if let Some(opens) = &mut index {
                    opens.remove(&key);
                }
            } else if let Some(opens) = &mut index {
                opens.insert(key);
            }
        }
        index
    }

    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        if self.invalid {
            return Err(Error::Incomplete);
        }
        self.invalid = true;
        match (self.branch.is_some(), event) {
            (false, ReplayEvent::Metadata(metadata)) => {
                self.branch = Some(metadata.header.replay_version.branch.clone());
                self.active = scope(metadata);
            }
            (true, ReplayEvent::Records(rows)) => {
                let offset = self.order.record(*rows).ok_or(Error::Incomplete)?;
                if let Some((build, map)) = self.active {
                    // Fields already carry the actor resolved at their bunch.
                    // A packet can close and reuse one channel several times.
                    // Check the latest open of each channel/GUID pair, then
                    // carry only the final channel binding forward.
                    let opens = self.static_opens(rows.actors);
                    for (i, row) in rows.fields.iter().enumerate() {
                        if row.actor_net_guid & 1 == 0 {
                            continue;
                        }
                        let key = (row.channel_index, row.actor_net_guid);
                        let opened = || match &opens {
                            Some(index) => index.contains(&key),
                            None => rows
                                .actors
                                .iter()
                                .rfind(|actor| {
                                    actor.event == "open"
                                        && (actor.channel_index, actor.actor_net_guid) == key
                                })
                                .is_some_and(|actor| actor.class_path.is_none()),
                        };
                        if self.channels.get(&row.channel_index) != Some(&row.actor_net_guid)
                            && !opened()
                        {
                            continue;
                        }
                        if let Some(kind) = decode(build, map, rows.schema, row) {
                            self.events.push(DoorEvent {
                                kind,
                                map,
                                field_row_ordinal: offset + i as u64,
                                time_ms: row.time_ms,
                                packet_id: row.packet_id,
                                channel_index: row.channel_index,
                                actor_net_guid: row.actor_net_guid,
                            });
                        }
                    }
                    for row in rows.actors {
                        if row.event == "open" {
                            if row.actor_net_guid & 1 == 1 && row.class_path.is_none() {
                                self.channels.insert(row.channel_index, row.actor_net_guid);
                            } else {
                                self.channels.remove(&row.channel_index);
                            }
                        } else if self.channels.get(&row.channel_index) == Some(&row.actor_net_guid)
                        {
                            self.channels.remove(&row.channel_index);
                        }
                    }
                }
            }
            (true, ReplayEvent::Checkpoint(_) | ReplayEvent::ContainerEvent(_)) => {}
            _ => return Err(Error::Incomplete),
        }
        self.invalid = false;
        Ok(())
    }

    pub fn finish(self, replay: &ReplaySummary) -> Result<History, Error> {
        if self.invalid
            || self.branch.as_ref() != Some(&replay.metadata.header.replay_version.branch)
            || self.active != scope(&replay.metadata)
            || !self
                .order
                .covers(replay.field_rows, replay.actor_rows, replay.packets)
        {
            return Err(Error::Incomplete);
        }
        crate::projection::check_clock(None, replay, Error::Clock)?;
        Ok(History {
            map: self.active.map(|s| s.1),
            events: self.events,
        })
    }
}

history!(vrf_engine::Routes::NONE);
