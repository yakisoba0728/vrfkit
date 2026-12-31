#![forbid(unsafe_code)]

//! Clock writes, interactions, and spike custody carry different evidence.
//! Delay joins on pawn references until the final roster is available.

use crate::{
    actors::Players,
    model::{Activity, Timeline},
    motion::point,
};
use vrf_decode::wire::health::{field_guid, field_int};
use vrf_game::{PlantSite, Spike, SpikeCustody, SpikeHolder};
use vrf_records::{FieldRecord, PacketSchema};

const BOMB: &str = "/Game/GameModes/Bomb/TimedBomb.TimedBomb_C";
const CACHE: &str = "/Game/GameModes/Components/Comp_BombEvents.Comp_BombEvents_C_ClassNetCache";
const PLANT: &str =
    "/Game/GameModes/Components/Comp_BombEvents.Comp_BombEvents_C:BombPlantStartRPC";

pub(crate) struct Interaction {
    t: u32,
    order: u64,
    actor: u32,
    defuse: bool,
}

fn on_actor(schema: PacketSchema<'_>, row: &FieldRecord, name: &str, crc: u32) -> bool {
    row.object_net_guid.is_none()
        && row.actor_net_guid != 0
        && row.actor_net_guid & 1 == 0
        && row.field_name.as_deref() == Some(name)
        && row.compatible_checksum == Some(crc)
        && schema.field(&row.group_path, row.handle) == Some((name, crc))
}

/// The typed value and all transmitted bits must agree, including signed zero.
pub(crate) fn nonnegative(
    schema: PacketSchema<'_>,
    row: &FieldRecord,
    name: &str,
    crc: u32,
) -> Option<f64> {
    let n = row.value_f64()?;
    (row.bit_count == 64
        && n.is_finite()
        && n >= 0.0
        && row.raw_bits.as_deref()? == n.to_le_bytes()
        && on_actor(schema, row, name, crc))
    .then_some(n)
}

impl Timeline {
    pub fn objective_field(
        &mut self,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        order: u64,
        interactions: &mut Vec<Interaction>,
    ) {
        let Some(crc) = row.compatible_checksum else {
            return;
        };
        let t = row.time_ms;
        let defuse = match (crc, row.handle, row.group_path.as_ref()) {
            (513_457_490, 15, BOMB) | (195_753_536, 20, BOMB) => {
                let fuse = row.handle == 15;
                let name = if fuse {
                    "TimeRemainingToExplode"
                } else {
                    "DefuseProgress"
                };
                match nonnegative(schema, row, name, crc) {
                    Some(v) => self.emit(
                        t,
                        order,
                        None,
                        if fuse {
                            Activity::Fuse(v)
                        } else {
                            Activity::Progress(v)
                        },
                    ),
                    None => {
                        self.note("invalidTimer");
                        self.note(if fuse {
                            "invalidFuse"
                        } else {
                            "invalidProgress"
                        });
                    }
                }
                return;
            }
            (899_085_191, 22, BOMB) if on_actor(schema, row, "CurrentDefuseSection", crc) => {
                let section = field_int(row)
                    .ok()
                    .filter(|&s| (0..=2).contains(&s) && row.value_i64() == Some(i64::from(s)))
                    .map(|v| v as u8);
                if section.is_none() {
                    self.note("invalidDefuseSection");
                }
                self.emit(t, order, None, Activity::Section(section));
                return;
            }
            (199_454_979, 19, BOMB)
                if row.object_net_guid.is_none()
                    && row.field_name.as_deref() == Some("CurrentDefuser")
                    && schema.field(BOMB, 19) == Some(("CurrentDefuser", crc)) =>
            {
                true
            }
            (3_204_108_415, 12, CACHE)
                if row.object_net_guid.and_then(|id| schema.guid(id))
                    == Some(("Comp_BombEvents", Some(row.actor_net_guid)))
                    && schema.field(CACHE, 12) == Some(("BombPlantStartRPC", 4_239_199_107))
                    && schema.declaration(row).is_some_and(|d| {
                        (d.group_path, d.handle, d.name) == (PLANT, 0, "Planter")
                    }) =>
            {
                false
            }
            _ => return,
        };
        match field_guid(row).ok().filter(|&body| {
            body & 1 == 0 && (body != 0 || defuse) && row.value_i64() == Some(i64::from(body))
        }) {
            Some(actor) => interactions.push(Interaction {
                t,
                order,
                actor,
                defuse,
            }),
            None => self.note("invalidAction"),
        }
    }

    pub fn spike(&mut self, spike: &Spike, players: &Players) {
        if let Some(t) = spike.plant_ms {
            let site = match spike.site.map(|s| s.0) {
                Some(PlantSite::A) => Some("A"),
                Some(PlantSite::B) => Some("B"),
                Some(PlantSite::C) => Some("C"),
                _ => None,
            };
            let at = spike.location.and_then(point);
            let p = spike.planter_guid.and_then(|body| players.body(body));
            self.emit(t, 0, p, Activity::Plant { at, site });
        }
        if let Some(t) = spike.defuse_ms {
            let p = spike.defuser_guid.and_then(|body| players.body(body));
            self.emit(t, 0, p, Activity::Defuse);
        }
        if let Some(t) = spike.explode_ms {
            self.emit(t, 0, None, Activity::Explode);
        }
    }

    pub fn objective(
        &mut self,
        players: &Players,
        custody: &SpikeCustody,
        actions: Vec<Interaction>,
    ) {
        for input in actions {
            let p = players.body(input.actor);
            let kind = if input.defuse {
                Activity::Defusing(input.actor != 0)
            } else {
                Activity::Planting
            };
            self.emit(input.t, input.order, p, kind);
        }
        for span in &custody.intervals {
            let p = span
                .holder
                .carrier()
                .and_then(|c| players.state(c.player_state_net_guid));
            let end = span.to_ms.filter(|&t| t >= span.from_ms);
            let action = match (p, span.holder) {
                (Some(_), _) => Activity::Carry(end),
                (_, SpikeHolder::Loose) => Activity::Drop(end),
                _ => {
                    self.note("unresolvedCarrier");
                    continue;
                }
            };
            self.emit(span.from_ms, span.owner_field_row, p, action);
        }
    }
}
