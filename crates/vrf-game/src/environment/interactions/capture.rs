#![forbid(unsafe_code)]

use super::{
    Change, Component, Event, History, Kind, Position, UserReference, UserUpdate, holds::Active,
};
use crate::{RecordProvenance, counters::declared, rpc, support::stream::world::Packet};
use vrf_data::Scope;
use vrf_decode::{health, reflection::Value};
use vrf_records::{FieldRecord, FxHashMap};

const CORPSE: &str = "/Script/ShooterGame.CorpseExploitationComponent";
const USER: &str = "/Script/ShooterGame.InteractableUserComponent";
const USABLE: &str = "/Script/ShooterGame.UsableComponent";
const RECLAIM: &str =
    "/Game/Characters/Components/Comp_Ability_ReclaimableUsable.Comp_Ability_ReclaimableUsable_C";
const PINE: &str =
    "/Game/Characters/Pine/S0/Ability_4/Ability_Pine_4_UsableTP.Ability_Pine_4_UsableTP_C";
const AUTH: u32 = 2_354_322_982;
const PROGRESS: u32 = 3_565_224_348;
const USE_TIME: u32 = 2_885_523_727;
const USABLE_FLAG: u32 = 953_593_237;
const TARGET: u32 = 3_139_130_368;
const EXPLOITABLE: u32 = 2_677_864_857;

const USER_FIELDS: [(&str, u32); 7] = [
    ("CurrentUsingComponent", 2_976_205_367),
    ("UseFinishType", 985_368_745),
    ("ChangeId", 3_631_242_266),
    ("CurrentUsingStartTime", 2_319_860_043),
    ("Character", 1_771_532_671),
    ("NetTimestamp", 1_526_373_506),
    ("RespawnNumber", 1_804_051_860),
];

#[derive(Default)]
pub(super) struct Capture {
    pub history: History,
    active: Active,
    corpses: FxHashMap<Component, bool>,
}

fn component(row: &FieldRecord) -> Component {
    Component {
        actor_net_guid: row.actor_net_guid,
        component_net_guid: row.object_net_guid.unwrap_or_default(),
    }
}

impl Capture {
    pub fn packet(&mut self, packet: Packet<'_>) {
        let fields = packet.rows.fields;
        let mut i = 0;
        while let Some(row) = fields.get(i) {
            let position = Position::new(row, packet.base + i as u64);
            let kind = if row.group_path.as_ref() == USER && (2..=8).contains(&row.handle) {
                // Increasing handles on one source make a single sparse edit.
                // A repeated handle begins another edit, even at the same time.
                let start = i;
                i += 1;
                while let Some(next) = fields.get(i) {
                    if next.group_path != row.group_path
                        || RecordProvenance::of(next) != position.source
                        || next.handle <= fields[i - 1].handle
                        || next.handle > 8
                    {
                        break;
                    }
                    i += 1;
                }
                let update = user(packet, &fields[start..i], packet.base + i as u64 - 1);
                self.active.observe(
                    &mut self.history.holds,
                    component(row),
                    position,
                    update.as_ref(),
                    |target| {
                        packet.owner(row, target.component_net_guid, "Usable")
                            == Some(target.actor_net_guid)
                    },
                );
                update.map(|value| Kind::User(Box::new(value)))
            } else {
                i += 1;
                match row.compatible_checksum {
                    Some(EXPLOITABLE) if row.group_path.as_ref() == CORPSE => {
                        self.corpse(packet, row)
                    }
                    Some(TARGET) if row.group_path.as_ref() == PINE => target(packet, row),
                    Some(crc @ (AUTH | PROGRESS | USE_TIME | USABLE_FLAG))
                        if matches!(row.group_path.as_ref(), USABLE | RECLAIM) =>
                    {
                        usable(packet, row, crc)
                    }
                    _ => continue,
                }
            };
            if let Some(kind) = kind {
                self.history.events.push(Event { position, kind });
            } else {
                self.history.refused.push(position);
            }
        }
        for actor in packet.rows.actors {
            if matches!(actor.event, "close" | "dormant") {
                self.active
                    .close(&mut self.history.holds, actor.actor_net_guid);
            }
        }
    }

    fn corpse(&mut self, packet: Packet<'_>, row: &FieldRecord) -> Option<Kind> {
        let key = component(row);
        let previous = self.corpses.remove(&key);
        let schema = packet.rows.schema;
        if !packet.component(row, "CorpseExploitation")
            || schema.slot_count(CORPSE) != Some(4)
            || !declared(schema, row, 2, "bCanBeExploited", EXPLOITABLE)
        {
            return None;
        }
        let can_be_exploited = health::field_bool(row).ok()?;
        self.corpses.insert(key, can_be_exploited);
        Some(Kind::CorpseAvailability {
            previous,
            can_be_exploited,
        })
    }
}

fn user(packet: Packet<'_>, rows: &[FieldRecord], last: u64) -> Option<UserUpdate> {
    let first = rows.first()?;
    let schema = packet.rows.schema;
    let version = packet.decoder.build().version();
    if !packet.component(first, "InteractableUser")
        || schema.slot_count(USER) != Some(10)
        || matches!(version, "12.10" | "12.11")
    {
        return None;
    }
    let mut slots = [None; 7];
    for row in rows {
        let i = row.handle.checked_sub(2)? as usize;
        let &(name, crc) = USER_FIELDS.get(i)?;
        if !declared(schema, row, row.handle, name, crc)
            || version == "13.00" && !matches!(row.handle, 3 | 4)
        {
            return None;
        }
        slots[i] = Some(row);
    }
    let [using, finish, id, start, pawn, clock, life] = slots;
    let mut update = UserUpdate {
        change: Change::Incomplete,
        last_field_row_ordinal: last,
        current_using_component: using.map(health::field_guid).transpose().ok()?,
        use_finish_type: match finish {
            Some(f) => Some(rpc::raw_byte(f, 2).filter(|&code| code <= 2)?),
            None => None,
        },
        change_id: id.map(health::field_int).transpose().ok()?,
        current_using_start_time: start.map(health::field_float).transpose().ok()?,
        character: pawn.map(health::field_guid).transpose().ok()?,
        net_timestamp: clock.map(health::field_float).transpose().ok()?,
        respawn_number: life.map(health::field_int).transpose().ok()?,
    };
    update.change = classify(packet, first, &update).unwrap_or(Change::Incomplete);
    Some(update)
}

fn classify(packet: Packet<'_>, row: &FieldRecord, u: &UserUpdate) -> Option<Change> {
    u.change_id.filter(|&id| id > 0)?;
    let finish = u.use_finish_type;
    if u.current_using_component.is_none() && u.character.is_none() && u.respawn_number.is_none() {
        return match (u.current_using_start_time, u.net_timestamp) {
            (None, None) => Some(Change::ChangeOnly),
            (Some(start), Some(stamp)) if finish.is_none() && start >= 0.0 && stamp >= 0.0 => {
                Some(Change::ClockRewrite)
            }
            _ => None,
        };
    }
    let id = u.current_using_component?;
    let start = u.current_using_start_time?;
    let stamp = u.net_timestamp?;
    if id == 0 {
        let finish_type = finish?;
        return (matches!(finish_type, 1 | 2)
            && u.character == Some(0)
            && u.respawn_number == Some(-1)
            && start == -1.0
            && stamp == f32::MIN)
            .then_some(Change::Reset { finish_type });
    }
    let target = Component {
        actor_net_guid: packet.owner(row, id, "Usable")?,
        component_net_guid: id,
    };
    (finish.unwrap_or_default() == 0
        && u.character == Some(row.actor_net_guid)
        && u.respawn_number? >= 0
        && start >= 0.0
        && stamp >= 0.0)
        .then_some(Change::Start { target })
}

fn target(packet: Packet<'_>, row: &FieldRecord) -> Option<Kind> {
    if !packet.actor(row) {
        return None;
    }
    let update = packet
        .decoder
        .scalar(packet.rows.schema, row, Scope::Main)?
        .ok()?;
    let Value::NetGuid(id) = update.value else {
        return None;
    };
    Some(Kind::CurrentUsableTarget(id))
}

fn usable(packet: Packet<'_>, row: &FieldRecord, crc: u32) -> Option<Kind> {
    let schema = packet.rows.schema;
    let group = row.group_path.as_ref();
    let label = if group == USABLE {
        "Usable"
    } else {
        "Comp_Ability_ReclaimableUsable"
    };
    if schema.slot_count(group) != Some(9)
        || !packet.component(row, label)
        || group == RECLAIM && crc != USABLE_FLAG
        || matches!(
            packet.decoder.build().version(),
            "12.10" | "12.11" | "13.00"
        )
    {
        return None;
    }
    match crc {
        AUTH => {
            let array = packet.decoder.array(schema, row, Scope::Main)?.ok()?;
            let mut edits = Vec::with_capacity(array.delta.edits.len());
            for (index, _, id) in array.references() {
                edits.push(UserReference {
                    index,
                    component_net_guid: id,
                    actor_net_guid: packet.owner(row, id, "InteractableUser"),
                });
            }
            (edits.len() == array.delta.edits.len()).then_some(Kind::AuthUsingCharacters {
                capacity: array.delta.capacity,
                edits,
            })
        }
        PROGRESS if declared(schema, row, 4, "HighestProgress", PROGRESS) => Some(
            Kind::HighestProgress(health::field_float(row).ok().filter(|v| *v >= 0.0)?),
        ),
        USE_TIME => {
            let update = packet.decoder.scalar(schema, row, Scope::Main)?.ok()?;
            let Value::F32(time) = update.value else {
                return None;
            };
            Some(Kind::UseTime(time))
        }
        USABLE_FLAG if declared(schema, row, 3, "bIsUsable", USABLE_FLAG) => {
            Some(Kind::IsUsable(health::field_bool(row).ok()?))
        }
        _ => None,
    }
}
