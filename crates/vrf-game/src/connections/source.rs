#![forbid(unsafe_code)]

//! The array's decoding policy depends on the complete verified set of
//! players and the optional observer. Defer bounded array windows only.
use super::{ControllerWrite, Error, History, OwnerWrite, RecordProvenance, TeamCode};
use crate::{
    Subject,
    actors::Actors,
    counters::{declared, player},
    groups::INFO,
    identity::{SPAWN_CHECKSUM, checked_guid, checked_unique, spawn_slot},
    projection,
    records::parent,
    rpc,
};
use std::collections::BTreeMap;
use vrf_data::BuildId;
use vrf_decode::unique_net_id::{self, RiotUniqueNetId};
use vrf_engine::{ReplayEvent, ReplayRecords, ReplaySummary};
use vrf_records::{FieldRecord, PacketSchema};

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
fn selected(group: &str) -> bool {
    matches!(group, INFO | OBSERVER | JANUS | BASE) || player(group)
}

#[derive(Clone, Copy)]
struct Layout {
    view: u32,
    base: Option<(&'static str, u32)>,
    team: u32,
    spawn: u32,
    observer: bool,
}
impl Layout {
    fn new(branch: &str) -> Result<Self, Error> {
        let build = BuildId::for_branch(branch).ok_or(Error::Unsupported)?;
        let view = build.connection_parent();
        let version = build.version();
        let base = match version {
            "12.10" | "12.11" | "13.00" => None,
            "12.06" => Some((JANUS, 29)),
            "12.04" | "12.05" => Some((JANUS, 26)),
            _ if view == 50 => Some((JANUS, 26)),
            _ => Some((BASE, 29)),
        };
        let team = if matches!(version, "12.10" | "12.11") {
            3
        } else {
            2
        };
        Ok(Self {
            view,
            base,
            team,
            spawn: spawn_slot(version),
            observer: branch == "++Ares-Core+release-13.04",
        })
    }
    fn handle(self, group: &str) -> Option<u32> {
        if group == INFO {
            return Some(self.view);
        }
        let (path, slot) = self.base?;
        (group == path).then_some(slot)
    }
}

#[derive(Default)]
struct Account {
    subject: Option<Subject>,
    unique: Option<[u8; 51]>,
}
impl Account {
    fn record(&mut self, row: &FieldRecord) -> Result<(), Error> {
        let raw = row.raw_bits.as_deref().ok_or(Error::Identity)?;
        match row.field_name.as_deref() {
            Some("UniqueId") if self.unique.is_none() => {
                checked_unique(row).ok_or(Error::Identity)?;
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
        let raw = self.unique.as_ref().ok_or(Error::Identity)?;
        let id = unique_net_id::decode(raw, 408).map_err(|_| Error::Identity)?;
        if self.subject.as_ref().map(Subject::as_str) != Some(id.subject()) {
            return Err(Error::Identity);
        }
        Ok(id)
    }
}
#[derive(Default)]
pub(super) struct Identities<'a> {
    pub players: Vec<RiotUniqueNetId<'a>>,
    pub observer: Option<RiotUniqueNetId<'a>>,
    pub actors: BTreeMap<&'a str, u32>,
}
impl<'a> Identities<'a> {
    fn resolve(
        records: &'a BTreeMap<u32, Account>,
        observer: Option<u32>,
        teams: &BTreeMap<u32, TeamCode>,
    ) -> Result<Self, Error> {
        let mut ids = Self::default();
        for (&actor, state) in records {
            let id = state.verified()?;
            if ids.actors.insert(id.subject(), actor).is_some() {
                return Err(Error::Identity);
            }
            if observer == Some(actor) {
                ids.observer = Some(id)
            } else if teams.contains_key(&actor) {
                ids.players.push(id)
            } else {
                return Err(Error::Team);
            }
        }
        if ids.players.is_empty() || ids.players.len() != teams.len() || ids.actors.len() > 11 {
            return Err(Error::Identity);
        }
        Ok(ids)
    }
}

pub(super) enum Update {
    Owner(OwnerWrite),
    Array(u64, Box<[FieldRecord]>),
}

#[derive(Default)]
pub(super) struct Source {
    branch: Option<String>,
    layout: Option<Layout>,
    actors: Actors,
    last: BTreeMap<u32, RecordProvenance>,
    fields: u64,
    states: BTreeMap<u32, Account>,
    observer: Option<u32>,
    viewers: BTreeMap<u32, u32>,
    previous: BTreeMap<u32, OwnerWrite>,
    updates: Vec<Update>,
    history: History,
}
impl Source {
    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        match event {
            ReplayEvent::Metadata(m) if self.layout.is_none() => {
                let branch = &m.header.replay_version.branch;
                self.layout = Some(Layout::new(branch)?);
                self.branch = Some(branch.clone());
            }
            ReplayEvent::Metadata(_) => return Err(Error::Incomplete),
            ReplayEvent::Records(rows) => {
                self.packet(*rows, self.layout.ok_or(Error::Incomplete)?)?
            }
            _ => {}
        }
        Ok(())
    }

    fn packet(&mut self, rows: ReplayRecords<'_>, layout: Layout) -> Result<(), Error> {
        for row in rows.actors {
            self.actors.observe(row, selected)
        }
        let mut projected = 0;
        for (i, row) in rows.fields.iter().enumerate() {
            let ordinal = self.fields + i as u64;
            let group = row.group_path.as_ref();
            let name = row.field_name.as_deref().unwrap_or_default();
            if name.strip_prefix(ARRAY).is_some_and(|s| s.starts_with('[')) {
                projected += 1;
                continue;
            }
            if name.starts_with(ARRAY)
                || row.compatible_checksum == Some(MEMBERS[0].1)
                || layout.handle(group) == Some(row.handle)
            {
                let block = parent(rows.fields, i, ARRAY);
                if block.len() != projected + 1 {
                    return Err(Error::Children);
                }
                self.array(rows.schema, block, layout, ordinal)?;
                projected = 0;
            } else if projected != 0 {
                return Err(Error::Children);
            } else if group == TEAM {
                self.team(rows.schema, row, layout.team, ordinal)?
            } else if matches!(name, "Owner" | "UniqueId" | "Subject" | "SpawnedCharacter")
                && selected(group)
            {
                self.scalar(rows.schema, row, layout, name, ordinal)?;
            }
        }
        if projected != 0 {
            return Err(Error::Children);
        }
        self.fields += rows.fields.len() as u64;
        Ok(())
    }
    fn origin(&mut self, row: &FieldRecord) -> Result<(), Error> {
        let class = self.actors.class_at(row).ok_or(Error::Actor)?;
        let valid = if row.group_path.as_ref() == TEAM {
            player(class)
        } else {
            row.group_path.as_ref() == class && row.object_net_guid.is_none()
        };
        if !valid {
            return Err(Error::Actor);
        }
        if player(class) {
            self.states.entry(row.actor_net_guid).or_default();
        }
        if self
            .last
            .insert(row.actor_net_guid, RecordProvenance::of(row))
            .is_some_and(|p| p.packet_id > row.packet_id || p.time_ms > row.time_ms)
        {
            return Err(Error::Order);
        }
        Ok(())
    }
    fn team(
        &mut self,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        h: u32,
        ordinal: u64,
    ) -> Result<(), Error> {
        self.origin(row)?;
        if !declared(schema, row, h, "241", 965_928_656) {
            return Err(Error::Declaration);
        }
        let obj = row.object_net_guid.ok_or(Error::Team)?;
        if obj == 0
            || obj % 2 != 0
            || obj == row.actor_net_guid
            || schema.guid(obj) != Some(("BombTeam", Some(row.actor_net_guid)))
        {
            return Err(Error::Team);
        }
        let code = rpc::raw_byte(row, 8)
            .filter(|&n| n <= 1)
            .ok_or(Error::Team)?;
        let first = self
            .history
            .teams
            .entry(row.actor_net_guid)
            .or_insert_with(|| TeamCode {
                source: RecordProvenance::of(row),
                row_ordinal: ordinal,
                code,
            });
        if first.code != code {
            return Err(Error::Team);
        }
        Ok(())
    }

    fn scalar(
        &mut self,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        layout: Layout,
        name: &str,
        ordinal: u64,
    ) -> Result<(), Error> {
        self.origin(row)?;
        let group = row.group_path.as_ref();
        let actor = row.actor_net_guid;
        let (h, crc) = match name {
            "Owner" => (11, 1_022_089_157),
            "SpawnedCharacter" if player(group) => (layout.spawn, SPAWN_CHECKSUM),
            "UniqueId" if group == OBSERVER || player(group) => (20, 1_496_955_607),
            "Subject" if group == OBSERVER || player(group) => (23, 739_601_100),
            _ => return Ok(()),
        };
        if !declared(schema, row, h, name, crc) {
            return Err(Error::Declaration);
        }
        if matches!(name, "UniqueId" | "Subject") {
            if group == OBSERVER
                && (!layout.observer
                    || self.observer.replace(actor).is_some_and(|old| old != actor))
            {
                return Err(Error::Identity);
            }
            return self.states.entry(actor).or_default().record(row);
        }
        let id = checked_guid(row).map_err(|_| Error::Reference)?;
        if id % 2 != 0 || !matches!(row.bit_count, 8 | 16 | 24) {
            return Err(Error::Reference);
        }
        if name != "Owner" || !(player(group) || group == INFO) {
            return Ok(());
        }
        let bytes = row.raw_bits.as_deref().ok_or(Error::Reference)?;
        let mut raw = [0; 3];
        raw[..bytes.len()].copy_from_slice(bytes);
        let current = OwnerWrite {
            source: RecordProvenance::of(row),
            row_ordinal: ordinal,
            controller_net_guid: id,
            raw,
            len: bytes.len() as u8,
        };
        if group == INFO {
            self.updates.push(Update::Owner(current));
        } else {
            if id != 0 && self.viewers.insert(id, actor).is_some_and(|v| v != actor) {
                return Err(Error::Owner);
            }
            let previous = self.previous.insert(actor, current);
            self.history
                .controllers
                .push(ControllerWrite { current, previous });
        }
        Ok(())
    }

    fn array(
        &mut self,
        schema: PacketSchema<'_>,
        block: &[FieldRecord],
        layout: Layout,
        ordinal: u64,
    ) -> Result<(), Error> {
        let (root, children) = block.split_last().ok_or(Error::Window)?;
        self.origin(root)?;
        let h = layout.handle(&root.group_path).ok_or(Error::Declaration)?;
        if !declared(schema, root, h, ARRAY, MEMBERS[0].1)
            || MEMBERS
                .iter()
                .enumerate()
                .skip(1)
                .any(|(i, &m)| schema.field(&root.group_path, h + i as u32) != Some(m))
        {
            return Err(Error::Declaration);
        }
        if !root.value.is_none()
            || root.bit_count > 11 * 484 + 16
            || root
                .raw_bits
                .as_deref()
                .is_none_or(|raw| raw.len() != root.bit_count.div_ceil(8) as usize)
        {
            return Err(Error::Window);
        }
        if (h == 47) == children.is_empty()
            || children.len() > 18
            || children.iter().any(|c| {
                c.bit_count > 408 || c.raw_bits.as_deref().is_none_or(|raw| raw.len() > 51)
            })
        {
            return Err(Error::Children);
        }
        self.updates.push(Update::Array(ordinal, block.into()));
        Ok(())
    }
    pub fn finish(mut self, replay: &ReplaySummary) -> Result<History, Error> {
        let branch = projection::branch(replay);
        if self.branch.as_deref() != Some(branch)
            || self.fields != replay.field_rows
            || self.actors.rows != replay.actor_rows
        {
            return Err(Error::Incomplete);
        }
        if !self.last.values().all(|&p| self.actors.consistent(p)) {
            return Err(Error::Actor);
        }
        let identities = Identities::resolve(&self.states, self.observer, &self.history.teams)?;
        if self.viewers.keys().any(|c| self.last.contains_key(c))
            || self
                .previous
                .keys()
                .any(|id| !self.history.teams.contains_key(id))
        {
            return Err(Error::Owner);
        }
        self.history
            .fold(self.updates, &identities, branch, &self.viewers)?;
        Ok(self.history)
    }
}
