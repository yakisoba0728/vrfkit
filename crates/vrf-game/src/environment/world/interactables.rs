#![forbid(unsafe_code)]

//! Static map actors, in main-stream field order. Class and placement
//! evidence comes from the measured build's reflection catalog. A role
//! write proves replication of the actor, never use of a teleporter.
//! The independent [super::doors] API remains restricted to its own scope.

use crate::projection;
use vrf_data::{
    Scope,
    reflection::{Layout, instance_value},
};
use vrf_decode::{
    Route, Routes, Value, doors as wire,
    reflection::{Decoder, Value as Scalar},
};
use vrf_engine::{
    Decoded, ReadError, RecordOrder, ReplayEvent, ReplayReader, ReplayRecords, ReplaySummary,
};
use vrf_records::{ActorRecord, FieldRecord, FxHashMap, PacketSchema};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum InteractableKind {
    TimedDoorEvac,
    RespawningDestructible,
    RespawningWallPlate,
    DoorSwitch,
    WindowShield,
    BombOffMapTeleporter,
}

impl InteractableKind {
    fn class(path: &str) -> Option<Self> {
        Some(match path.strip_suffix("_ClassNetCache").unwrap_or(path) {
            wire::TIMED_DOOR => Self::TimedDoorEvac,
            wire::WINDOW => Self::RespawningDestructible,
            "/Game/Interactable/WallPlates/RespawningWallPlate.RespawningWallPlate_C" => {
                Self::RespawningWallPlate
            }
            "/Game/Interactable/Switch_BlackMarket_2.Switch_BlackMarket_2_C"
            | "/Game/Maps/Jam/Switch_HiddenTemple.Switch_HiddenTemple_C" => Self::DoorSwitch,
            "/Game/Interactable/WindowShield.WindowShield_C" => Self::WindowShield,
            "/Game/GameModes/Bomb/BombOffMapTeleporter.BombOffMapTeleporter_C" => {
                Self::BombOffMapTeleporter
            }
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub enum Action {
    RemoteRole(u8),
    Role(u8),
    DoorState(u8),
    Transition(u8),
    LocalDoorPos(f32),
    Hidden(bool),
    Alive(bool),
    LastUsedTime(f64),
    GameplayStartTime(f64),
    HasPlayed(bool),
    IsDisabled(bool),
    LeverDown(bool),
    RoundBegin,
    RoundEnd,
    Died {
        damage_causer: Option<u32>,
    },
    PhaseChanged(u8),
    PlayAnimation,
    ResetAnimation,
    BroadcastUseSound,
    DeathSwitch,
    Light(bool),
    DoorDestroyed,
    PlayDoorSounds {
        new: Option<u8>,
        old: Option<u8>,
        move_to: Option<bool>,
    },
    UpdateNavLinks {
        new: Option<u8>,
        old: Option<u8>,
    },
}

impl Action {
    fn property(crc: u32, value: &Scalar) -> Option<Self> {
        Some(match (crc, value) {
            (4109980037, &Scalar::Code(n)) => Self::RemoteRole(n),
            (1710918439, &Scalar::Code(n)) => Self::Role(n),
            (1168757683, &Scalar::Code(n)) => Self::DoorState(n),
            (3431642597, &Scalar::Code(n)) => Self::Transition(n),
            (1427094873, &Scalar::F32(n)) => Self::LocalDoorPos(n),
            (4123802426, &Scalar::Flag(v)) => Self::Hidden(v),
            (445799890, &Scalar::Flag(v)) => Self::Alive(v),
            (1443783453, &Scalar::F64(n)) => Self::LastUsedTime(n),
            (422586278, &Scalar::F64(n)) => Self::GameplayStartTime(n),
            (1537044997, &Scalar::Flag(v)) => Self::HasPlayed(v),
            (2206903017, &Scalar::Flag(v)) => Self::IsDisabled(v),
            (3871083543, &Scalar::Flag(v)) => Self::LeverDown(v),
            _ => return None,
        })
    }

    fn call<'a>(name: &str, arg: impl Fn(u32) -> Option<&'a Scalar>) -> Option<Self> {
        let code = |h| match arg(h) {
            Some(Scalar::Code(n)) => Some(*n),
            _ => None,
        };
        Some(match name {
            "MulticastRoundBegin" | "RoundBeginBroadcast" => Self::RoundBegin,
            "Multicast Round End" => Self::RoundEnd,
            "OnDie" => Self::Died {
                damage_causer: match arg(0) {
                    Some(Scalar::NetGuid(id)) => Some(*id),
                    None => None,
                    _ => return None,
                },
            },
            "OnPhaseChangeEvent" => Self::PhaseChanged(code(0)?),
            " MulticastPlayAnimation" => Self::PlayAnimation,
            "MulticastResetAnimation" => Self::ResetAnimation,
            "BroadcastUseSound" => Self::BroadcastUseSound,
            "DeathSwitch" => Self::DeathSwitch,
            "ToggleLightOn" => Self::Light(true),
            "ToggleLightOff" => Self::Light(false),
            "HandleDoorDestroyed" => Self::DoorDestroyed,
            "PlayDoorSounds" => Self::PlayDoorSounds {
                new: code(0),
                old: code(1),
                move_to: match arg(2) {
                    Some(Scalar::Flag(v)) => Some(*v),
                    None => None,
                    _ => return None,
                },
            },
            "UpdateNavLinks" => Self::UpdateNavLinks {
                new: code(0),
                old: code(1),
            },
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct InteractableEvent {
    pub field_row_ordinal: u64,
    pub time_ms: u32,
    pub packet_id: u32,
    pub channel_index: u32,
    pub actor_net_guid: u32,
    pub kind: InteractableKind,
    pub action: Action,
}

#[derive(Default, Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct InteractableReport {
    pub events: Vec<InteractableEvent>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("incomplete interactable stream")]
    Incomplete,
}

#[derive(Default)]
pub struct Builder {
    branch: Option<String>,
    decoder: Option<Decoder>,
    order: RecordOrder,
    live: FxHashMap<u32, ActorRecord>,
    events: Vec<InteractableEvent>,
    error: Option<Error>,
}

fn registered(decoder: Decoder, schema: PacketSchema<'_>, row: &FieldRecord, class: &str) -> bool {
    let Some((leaf, parent)) = schema.guid(row.actor_net_guid) else {
        return false;
    };
    if parent.is_none() {
        return leaf == class;
    }
    // A placement named exactly like its class package gets a named
    // property table from the walker, not an anonymous instance binding.
    if class
        .rsplit_once('/')
        .and_then(|(_, path)| path.split_once('.'))
        .is_some_and(|(asset, _)| asset == leaf)
    {
        return parent
            .and_then(|id| schema.guid(id))
            .is_some_and(|(level, world)| {
                level == "PersistentLevel" && world.and_then(|id| schema.guid(id)).is_some()
            });
    }
    decoder
        .catalog(Scope::Main)
        .instance_properties(leaf)
        .any(|p| {
            p.support == class
                && p.instance
                    .registered(leaf, row.actor_net_guid, None, None, |id| schema.guid(id))
        })
}

fn switch_property(schema: PacketSchema<'_>, row: &FieldRecord) -> Option<Action> {
    let path = row.group_path.as_ref();
    let slots = schema.slot_count(path)?;
    let crc = match (slots, row.handle) {
        (18 | 21 | 23, 3) => 4109980037,
        (18 | 21 | 23, 12) => 1710918439,
        (18 | 21, 15) | (23, 17) => 1443783453,
        (18 | 21, 16) | (23, 19) => 1537044997,
        (21, 17) => 2206903017,
        (21, 18) => 422586278,
        (21, 19) => 3871083543,
        _ => return None,
    };
    let fact = instance_value(crc)?;
    if !crate::counters::declared(schema, row, row.handle, fact.name, crc) {
        return None;
    }
    let Layout::Scalar(kind) = fact.layout else {
        return None;
    };
    let value =
        vrf_decode::replicated::value::decode(row.raw_bits.as_deref()?, row.bit_count, kind)
            .ok()?;
    let consistent = row.value.is_none()
        || match value {
            Scalar::Code(n) => row.value_i64() == Some(n.into()),
            Scalar::Flag(v) => row.value_bool() == Some(v),
            Scalar::F64(n) => row.value_f64() == Some(n),
            _ => false,
        };
    if !consistent {
        return None;
    }
    Action::property(crc, &value)
}

fn decode(
    decoder: Decoder,
    schema: PacketSchema<'_>,
    row: &FieldRecord,
    open: &ActorRecord,
    call: Option<&Value>,
) -> Option<(InteractableKind, Action)> {
    if row.object_net_guid.is_some() {
        return None;
    }
    if let Some(Value::DeclaredRpc(c)) = call {
        let class = c.method.receiver.strip_suffix("_ClassNetCache")?;
        let kind = InteractableKind::class(class)?;
        if !registered(decoder, schema, row, class) {
            return None;
        }
        return Some((kind, Action::call(c.method.name, |h| c.scalar(h))?));
    }
    if let Some(p) = decoder.instance_property(schema, row, Scope::Main, Some(open)) {
        let p = p.ok()?;
        return Some((
            InteractableKind::class(p.binding.group.support)?,
            Action::property(p.binding.value.compatible_checksum, p.scalar()?)?,
        ));
    }
    if let Some(c) = decoder.instance_call(schema, row, Scope::Main, Some(open)) {
        let c = c.ok()?;
        return Some((
            InteractableKind::class(c.method.receiver)?,
            Action::call(c.method.name, |h| c.scalar(h))?,
        ));
    }
    // Directly registered classes can use the independent 13.11 declarations.
    let kind = InteractableKind::class(&row.group_path)?;
    let class = row
        .group_path
        .strip_suffix("_ClassNetCache")
        .unwrap_or(&row.group_path);
    if !registered(decoder, schema, row, class) {
        return None;
    }
    if kind == InteractableKind::DoorSwitch && class == row.group_path.as_ref() {
        return Some((kind, switch_property(schema, row)?));
    }
    let action = match wire::decode(decoder.build(), Scope::Main, schema, row)? {
        wire::Value::DoorState(n) => Action::DoorState(n),
        wire::Value::Transition(n) => Action::Transition(n),
        wire::Value::Hidden(v) => Action::Hidden(v),
        wire::Value::Alive(v) => Action::Alive(v),
        wire::Value::OnDie { damage_causer } => Action::Died {
            damage_causer: Some(damage_causer),
        },
        wire::Value::TimedRoundBegin | wire::Value::WindowRoundBegin => Action::RoundBegin,
    };
    Some((kind, action))
}

impl Builder {
    fn packet(
        &mut self,
        decoder: Decoder,
        rows: ReplayRecords<'_>,
        offset: u64,
    ) -> Result<(), Error> {
        if !rows.wire_routes.contains(Route::DeclaredRpc) {
            return Err(Error::Incomplete);
        }
        let mut calls = rows
            .wire_values
            .ok_or(Error::Incomplete)?
            .iter()
            .filter(|o| o.route == Route::DeclaredRpc)
            .peekable();
        // Fields retain their resolved GUID even when a packet reuses the
        // same channel. A newer open for a pair supersedes the old class.
        let mut opens = FxHashMap::default();
        for a in rows
            .actors
            .iter()
            .filter(|a| a.event == "open" && a.actor_net_guid & 1 == 1)
        {
            opens.insert((a.channel_index, a.actor_net_guid), a);
        }
        for (i, row) in rows.fields.iter().enumerate() {
            if row.actor_net_guid & 1 == 0 {
                continue;
            }
            let open = opens
                .get(&(row.channel_index, row.actor_net_guid))
                .copied()
                .or_else(|| self.live.get(&row.channel_index));
            let Some(open) =
                open.filter(|a| a.actor_net_guid == row.actor_net_guid && a.class_path.is_none())
            else {
                continue;
            };
            while calls.peek().is_some_and(|o| o.fields.start < i) {
                calls.next();
            }
            let call = calls
                .peek()
                .filter(|o| o.fields.start == i)
                .and_then(|o| o.value.as_ref().ok());
            if let Some((kind, action)) = decode(decoder, rows.schema, row, open, call) {
                self.events.push(InteractableEvent {
                    field_row_ordinal: offset + i as u64,
                    time_ms: row.time_ms,
                    packet_id: row.packet_id,
                    channel_index: row.channel_index,
                    actor_net_guid: row.actor_net_guid,
                    kind,
                    action,
                });
            }
        }
        // Only the final channel binding survives into the next packet.
        for a in rows.actors {
            if a.event == "open" && a.actor_net_guid & 1 == 1 && a.class_path.is_none() {
                self.live.insert(a.channel_index, a.clone());
            } else if a.event == "open"
                || self
                    .live
                    .get(&a.channel_index)
                    .is_some_and(|old| old.actor_net_guid == a.actor_net_guid)
            {
                self.live.remove(&a.channel_index);
            }
        }
        Ok(())
    }

    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        sticky!(self, {
            if let Some(branch) = projection::enter(&mut self.branch, event, Error::Incomplete)? {
                self.decoder = Decoder::for_branch(branch);
            }
            if let ReplayEvent::Records(rows) = event {
                let offset = self.order.record(*rows).ok_or(Error::Incomplete)?;
                if let Some(decoder) = self.decoder {
                    self.packet(decoder, *rows, offset)?;
                }
            }
            Ok(())
        })
    }

    pub fn finish(self, replay: &ReplaySummary) -> Result<InteractableReport, Error> {
        projection::check_clock(self.error, replay, Error::Incomplete)?;
        if self.branch.as_deref() != Some(projection::branch(replay))
            || !self
                .order
                .covers(replay.field_rows, replay.actor_rows, replay.packets)
        {
            return Err(Error::Incomplete);
        }
        Ok(InteractableReport {
            events: self.events,
        })
    }
}

pub type History = InteractableReport;
history!(Routes::grouped_rpcs());
#[cfg(not(target_arch = "wasm32"))]
pub use read_path as read_interactables_path;

pub fn read_interactables_reader(
    input: impl std::io::Read + std::io::Seek,
) -> Result<Decoded<InteractableReport>, ReadError<Error>> {
    let builder = Builder::default();
    ReplayReader::new(builder.requirements()).project_seek(input, builder)
}
