//! Source checks use the current packet's declarations and actor channel.
//! Delay the account join until all independent identities are available.

use std::collections::BTreeMap;

use vrf_decode::unique_net_id::{self, RiotUniqueNetId};

use super::{ControllerWrite, Error, History, OwnerWrite, RecordProvenance, TeamCode};
use crate::gameplay::{Subject, actors::Actors, identity::checked_guid, records::parent};
use crate::groups::{BOMB_PLAYER_STATE, OWNER_EXCLUSIVE_PLAYER_INFO as VIEW};
use crate::sink::ArrayRoutePlan;
use crate::{FieldRecord, PacketSchema, ReplayEvent, ReplayRecords, ReplaySummary};

const OBSERVER: &str = "/Game/GameModes/Common/BaseObserverPlayerState.BaseObserverPlayerState_C";
const JANUS: &str = "/Game/GameModes/Common/BaseJanusPlayerState.BaseJanusPlayerState_C";
const BASE: &str = "/Game/GameModes/Common/BaseReplayPlayerState.BaseReplayPlayerState_C";
const TEAM: &str = "/Script/ShooterGame.BombTeamComponent";
pub(super) const ARRAY: &str = "AllPlayersObfuscatedPlayerInformation";
pub(super) const MEMBERS: [(&str, u32); 4] = [
    (ARRAY, 1_349_268_968),
    ("SubjectUniqueId", 436_080_552),
    ("bIsAfk", 2_128_726_062),
    ("ConnectionStatus", 2_394_924_769),
];

fn player(group: &str) -> bool {
    vrf_decode::canonical_group(group) == BOMB_PLAYER_STATE
}

fn selected(group: &str) -> bool {
    matches!(group, VIEW | OBSERVER | JANUS | BASE) || player(group)
}

struct Layout {
    build: String,
    view: u32,
    base: Option<(&'static str, u32)>,
    team: u32,
    spawn: u32,
}

impl Layout {
    fn new(branch: &str) -> Result<Self, Error> {
        let view = ArrayRoutePlan::connection_parent(branch).ok_or(Error::Unsupported)?;
        let version = branch
            .strip_prefix("++Ares-Core+release-")
            .ok_or(Error::Unsupported)?;
        let base = match version {
            "12.10" | "12.11" | "13.00" => None,
            "12.06" => Some((JANUS, 29)),
            "12.04" | "12.05" => Some((JANUS, 26)),
            _ if view == 50 => Some((JANUS, 26)),
            _ => Some((BASE, 29)),
        };
        let spawn = match version {
            "11.06" | "11.07" | "11.08" | "11.09" | "11.10" => 210,
            _ if base == Some((JANUS, 26)) => 195,
            _ => 198,
        };
        Ok(Self {
            build: branch.into(),
            view,
            base,
            team: if matches!(version, "12.10" | "12.11") {
                3
            } else {
                2
            },
            spawn,
        })
    }

    fn parent_handle(&self, group: &str) -> Option<u32> {
        match group {
            VIEW => Some(self.view),
            BASE | JANUS => self.base.filter(|&(path, _)| group == path).map(|(_, h)| h),
            _ => None,
        }
    }
}

fn declaration(
    schema: PacketSchema<'_>,
    row: &FieldRecord,
    handle: u32,
    signature: (&str, u32),
) -> Result<(), Error> {
    if row.handle != handle
        || row.field_name.as_deref() != Some(signature.0)
        || row.compatible_checksum != Some(signature.1)
        || schema.field(&row.group_path, handle) != Some(signature)
    {
        return Err(Error::Declaration);
    }
    Ok(())
}

pub(super) fn unique(row: &FieldRecord) -> Result<RiotUniqueNetId<'_>, Error> {
    let id = unique_net_id::decode(
        row.raw_bits.as_deref().ok_or(Error::Identity)?,
        row.bit_count,
    )
    .map_err(|_| Error::Identity)?;
    if !row.value.is_none()
        && row
            .value_str()
            .and_then(|s| s.strip_prefix(r#"{"prefix":248,"type":"Riot","id":""#))
            .and_then(|s| s.strip_suffix(r#""}"#))
            != Some(id.subject())
    {
        return Err(Error::Identity);
    }
    Ok(id)
}

#[derive(Default)]
struct Identity {
    subject: Option<Subject>,
    unique: Option<[u8; 51]>,
}

impl Identity {
    fn record(&mut self, row: &FieldRecord) -> Result<(), Error> {
        let raw = row.raw_bits.as_deref().ok_or(Error::Identity)?;
        match row.field_name.as_deref() {
            Some("UniqueId") if self.unique.is_none() => {
                unique(row)?;
                self.unique = Some(raw.try_into().map_err(|_| Error::Identity)?);
            }
            Some("Subject") if self.subject.is_none() => {
                let id = Subject::from_fstring(raw, row.bit_count).map_err(|_| Error::Identity)?;
                if row.value_str() != Some(id.as_str()) {
                    return Err(Error::Identity);
                }
                self.subject = Some(id);
            }
            _ => return Err(Error::Identity),
        }
        Ok(())
    }

    fn verified(&self) -> Result<RiotUniqueNetId<'_>, Error> {
        let id = unique_net_id::decode(self.unique.as_ref().ok_or(Error::Identity)?, 408)
            .map_err(|_| Error::Identity)?;
        (self.subject.as_ref().map(Subject::as_str) == Some(id.subject()))
            .then_some(id)
            .ok_or(Error::Identity)
    }
}

pub(super) struct Identities<'a> {
    pub players: Vec<RiotUniqueNetId<'a>>,
    pub observer: Option<RiotUniqueNetId<'a>>,
    pub actors: BTreeMap<&'a str, u32>,
}

impl<'a> Identities<'a> {
    fn verify(
        states: &'a BTreeMap<u32, Identity>,
        observer: Option<u32>,
        teams: &BTreeMap<u32, TeamCode>,
    ) -> Result<Self, Error> {
        let mut ids = Self {
            players: Vec::new(),
            observer: None,
            actors: BTreeMap::new(),
        };
        for (&actor, state) in states {
            let id = state.verified()?;
            if ids.actors.insert(id.subject(), actor).is_some() {
                return Err(Error::Identity);
            }
            if observer == Some(actor) {
                ids.observer = Some(id);
            } else if teams.contains_key(&actor) {
                ids.players.push(id);
            } else {
                return Err(Error::Team);
            }
        }
        if ids.players.is_empty()
            || ids.players.len() != teams.len()
            || !(1..=11).contains(&ids.actors.len())
        {
            return Err(Error::Identity);
        }
        Ok(ids)
    }
}

pub(super) enum Update {
    ViewOwner(OwnerWrite),
    Array {
        ordinal: u64,
        rows: Box<[FieldRecord]>,
    },
}

#[derive(Default)]
pub(super) struct Source {
    layout: Option<Layout>,
    actors: Actors,
    last: BTreeMap<u32, RecordProvenance>,
    actor_count: u64,
    field_count: u64,
    states: BTreeMap<u32, Identity>,
    observer: Option<u32>,
    viewers: BTreeMap<u32, u32>,
    previous: BTreeMap<u32, OwnerWrite>,
    updates: Vec<Update>,
    history: History,
}

impl Source {
    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        match event {
            ReplayEvent::Metadata(metadata) if self.layout.is_none() => {
                self.layout = Some(Layout::new(&metadata.header.replay_version.branch)?);
            }
            ReplayEvent::Metadata(_) => return Err(Error::Incomplete),
            ReplayEvent::Records(batch) => self.records(*batch)?,
            ReplayEvent::ContainerEvent(_) | ReplayEvent::Checkpoint(_) => {}
        }
        Ok(())
    }

    fn records(&mut self, batch: ReplayRecords<'_>) -> Result<(), Error> {
        if self.layout.is_none() {
            return Err(Error::Incomplete);
        }
        for row in batch.actors {
            self.actors.observe(row, selected);
        }
        let mut children = 0;
        for (index, row) in batch.fields.iter().enumerate() {
            let name = row.field_name.as_deref().unwrap_or_default();
            if name.strip_prefix(ARRAY).is_some_and(|s| s.starts_with('[')) {
                children += 1;
                continue;
            }
            let ordinal = self.field_count + index as u64;
            let scope = row.group_path.as_ref();
            if name.starts_with(ARRAY)
                || row.compatible_checksum == Some(MEMBERS[0].1)
                || self.layout.as_ref().and_then(|l| l.parent_handle(scope)) == Some(row.handle)
            {
                let rows = parent(batch.fields, index, ARRAY);
                if rows.len() != children + 1 {
                    return Err(Error::Children);
                }
                children = 0;
                self.array(batch.schema, rows, ordinal)?;
            } else if children != 0 {
                return Err(Error::Children);
            } else if scope == TEAM {
                self.team(batch.schema, row, ordinal)?;
            } else if matches!(name, "Owner" | "UniqueId" | "Subject" | "SpawnedCharacter")
                && selected(scope)
            {
                self.scalar(batch.schema, row, name, ordinal)?;
            }
        }
        if children != 0 {
            return Err(Error::Children);
        }
        self.actor_count += batch.actors.len() as u64;
        self.field_count += batch.fields.len() as u64;
        Ok(())
    }

    fn origin(&mut self, row: &FieldRecord) -> Result<(), Error> {
        let class = self.actors.class_at(row).ok_or(Error::Actor)?;
        if row.group_path.as_ref() == TEAM {
            if !player(class) {
                return Err(Error::Actor);
            }
        } else if row.group_path.as_ref() != class || row.object_net_guid.is_some() {
            return Err(Error::Actor);
        }
        if player(class) {
            self.states.entry(row.actor_net_guid).or_default();
        }
        let source = RecordProvenance::of(row);
        if self
            .last
            .insert(row.actor_net_guid, source)
            .is_some_and(|previous| {
                previous.packet_id > row.packet_id || previous.time_ms > row.time_ms
            })
        {
            return Err(Error::Order);
        }
        Ok(())
    }

    fn team(
        &mut self,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        ordinal: u64,
    ) -> Result<(), Error> {
        self.origin(row)?;
        let layout = self.layout.as_ref().ok_or(Error::Incomplete)?;
        declaration(schema, row, layout.team, ("241", 965_928_656))?;
        let guid = row.object_net_guid.ok_or(Error::Team)?;
        let Some(&[code @ (0 | 1)]) = row.raw_bits.as_deref() else {
            return Err(Error::Team);
        };
        if guid == 0
            || guid & 1 != 0
            || guid == row.actor_net_guid
            || schema.guid(guid) != Some(("BombTeam", Some(row.actor_net_guid)))
            || row.bit_count != 8
            || !(row.value.is_none() || row.value_i64() == Some(i64::from(code)))
        {
            return Err(Error::Team);
        }
        let first = self
            .history
            .teams
            .entry(row.actor_net_guid)
            .or_insert(TeamCode {
                source: RecordProvenance::of(row),
                row_ordinal: ordinal,
                code,
            });
        (first.code == code).then_some(()).ok_or(Error::Team)
    }

    fn scalar(
        &mut self,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        name: &str,
        ordinal: u64,
    ) -> Result<(), Error> {
        let group = row.group_path.as_ref();
        let actor = row.actor_net_guid;
        self.origin(row)?;
        let layout = self.layout.as_ref().ok_or(Error::Incomplete)?;
        let (handle, crc) = match name {
            "Owner" => (11, 1_022_089_157),
            "SpawnedCharacter" if player(group) => (layout.spawn, 1_413_303_948),
            "UniqueId" if group == OBSERVER || player(group) => (20, 1_496_955_607),
            "Subject" if group == OBSERVER || player(group) => (23, 739_601_100),
            _ => return Ok(()),
        };
        declaration(schema, row, handle, (name, crc))?;
        if matches!(name, "UniqueId" | "Subject") {
            if group == OBSERVER
                && (layout.build != "++Ares-Core+release-13.04"
                    || self.observer.replace(actor).is_some_and(|old| old != actor))
            {
                return Err(Error::Identity);
            }
            return self.states.entry(actor).or_default().record(row);
        }
        let controller = checked_guid(row).map_err(|_| Error::Reference)?;
        if !matches!(row.bit_count, 8 | 16 | 24) || controller & 1 != 0 {
            return Err(Error::Reference);
        }
        if name != "Owner" || !(player(group) || group == VIEW) {
            return Ok(());
        }
        let raw = row.raw_bits.as_deref().ok_or(Error::Reference)?;
        let mut current = OwnerWrite {
            source: RecordProvenance::of(row),
            row_ordinal: ordinal,
            controller_net_guid: controller,
            raw: [0; 3],
            len: raw.len() as u8,
        };
        current.raw[..raw.len()].copy_from_slice(raw);
        if group == VIEW {
            self.updates.push(Update::ViewOwner(current));
        } else {
            if controller != 0
                && self
                    .viewers
                    .insert(controller, actor)
                    .is_some_and(|old| old != actor)
            {
                return Err(Error::Owner);
            }
            self.history.controllers.push(ControllerWrite {
                current,
                previous: self.previous.insert(actor, current),
            });
        }
        Ok(())
    }

    fn array(
        &mut self,
        schema: PacketSchema<'_>,
        rows: &[FieldRecord],
        ordinal: u64,
    ) -> Result<(), Error> {
        let (row, children) = rows.split_last().ok_or(Error::Window)?;
        self.origin(row)?;
        let layout = self.layout.as_ref().ok_or(Error::Incomplete)?;
        let h = layout
            .parent_handle(&row.group_path)
            .ok_or(Error::Declaration)?;
        declaration(schema, row, h, MEMBERS[0])?;
        for (offset, &signature) in MEMBERS.iter().enumerate().skip(1) {
            if schema.field(&row.group_path, h + offset as u32) != Some(signature) {
                return Err(Error::Declaration);
            }
        }
        // At most 11 slots of 484 bits, plus two array markers. No child
        // window is wider than the 408-bit account identifier.
        if !row.value.is_none()
            || row.bit_count > 11 * 484 + 16
            || row
                .raw_bits
                .as_deref()
                .is_none_or(|r| r.len() != row.bit_count.div_ceil(8) as usize)
        {
            return Err(Error::Window);
        }
        if (h == 47) == children.is_empty()
            || children.len() > 18
            || children
                .iter()
                .any(|c| c.bit_count > 408 || c.raw_bits.as_deref().is_none_or(|r| r.len() > 51))
        {
            return Err(Error::Children);
        }
        self.updates.push(Update::Array {
            ordinal,
            rows: rows.into(),
        });
        Ok(())
    }

    pub fn finish(mut self, replay: &ReplaySummary) -> Result<History, Error> {
        let layout = self.layout.ok_or(Error::Incomplete)?;
        if layout.build != replay.metadata.header.replay_version.branch
            || self.actor_count != replay.actor_rows
            || self.field_count != replay.field_rows
        {
            return Err(Error::Incomplete);
        }
        if self.last.values().any(|&s| !self.actors.consistent(s)) {
            return Err(Error::Actor);
        }
        let ids = Identities::verify(&self.states, self.observer, &self.history.teams)?;
        // Controller references and the PlayerState, owner-view or base
        // actors contributing checked writes must be distinct identities.
        if self.viewers.keys().any(|id| self.last.contains_key(id))
            || self
                .previous
                .keys()
                .any(|actor| !self.history.teams.contains_key(actor))
        {
            return Err(Error::Owner);
        }
        self.history
            .fold(self.updates, &ids, &layout.build, &self.viewers)?;
        Ok(self.history)
    }
}
