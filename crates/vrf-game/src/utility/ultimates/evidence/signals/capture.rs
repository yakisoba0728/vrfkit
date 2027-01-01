#![forbid(unsafe_code)]

//! Declaration checks for optional counter witnesses.
use super::super::{AbilityRule, Agent, Marker, Mode, Position, Role, Signal};
use super::{Control, Objective, Reader};
use crate::{
    actors::Actors,
    checked_location,
    counters::{self, declared},
    groups::{INVENTORY, STATE, SWIFT_RPC},
    rpc, spike,
    spike_summary::CALL,
};
use vrf_decode::wire::health;
use vrf_engine::ReplayRecords;
use vrf_records::{CLASS_NET_CACHE_SUFFIX, FieldRecord, PacketSchema};

const FORM: &str = "/Game/Characters/Smonk/Smonk_PostDeath_PC.Smonk_PostDeath_PC_C";
const BOT: &str =
    "/Game/Characters/AggroBot/S0/Ability_Q/Pawn_Aggrobot_SeekerNade.Pawn_Aggrobot_SeekerNade_C";
const CAST: &str = "/Game/Characters/AggroBot/S0/Ability_X/Ability_Aggrobot_X_RollyExplosion.Ability_Aggrobot_X_RollyExplosion_C";
const TEMP: &str =
    "/Game/Characters/AggroBot/S0/Ability_X/Comp_Aggrobot_X_Cooldown.Comp_Aggrobot_X_Cooldown_C";
const STATS: &str = "/Script/ShooterGame.BasicCombatStatsComponent";
const AWAY: &str = "/Script/ShooterGame.RoundBasedAFKDetectionComponent";
const PERCENT: &str = "/Game/GameModes/Components/Comp_AFKDetection_RoundPercentage.Comp_AFKDetection_RoundPercentage_C";
const PLANT: &str = "/Game/GameModes/Components/Comp_BombEvents.Comp_BombEvents_C:BombPlantedRPC";
const INFINITE: &str = "bIsInfiniteAbilitiesEnabled";

fn component(row: &FieldRecord) -> Option<u32> {
    row.object_net_guid
        .filter(|&id| id != 0 && id % 2 == 0 && id != row.actor_net_guid)
}
fn rule(
    actors: &Actors,
    schema: PacketSchema<'_>,
    row: &FieldRecord,
    version: &str,
) -> Option<bool> {
    if version != "13.01"
        || row.group_path.as_ref() != STATE
        || actors.class_at(row)? != STATE
        || row.object_net_guid.is_some()
        || !declared(schema, row, 77, INFINITE, 3_590_220_532)
    {
        return None;
    }
    health::field_bool(row).ok()
}
fn controller(actors: &Actors, schema: PacketSchema<'_>, row: &FieldRecord) -> Option<u32> {
    if actors.class_at(row)? != row.group_path.as_ref()
        || row.object_net_guid.is_some()
        || !declared(schema, row, 15, "Controller", 1_134_544_246)
    {
        return None;
    }
    health::field_guid(row).ok().filter(|&id| id % 2 == 0)
}
fn cooldown(schema: PacketSchema<'_>, row: &FieldRecord) -> Option<Signal> {
    if row.handle == 2 {
        if !declared(schema, row, 2, "HasTempCharge", 4_207_021_365) {
            return None;
        }
        return Some(Signal::TemporaryCharge(health::field_bool(row).ok()?));
    }
    let name = "MulticastCooldownStart";
    (schema.field(&row.group_path, 0)? == (name, 1_295_824_238)
        && row.field_name.as_deref() == Some(name)
        && row.compatible_checksum.is_none()
        && row.value.is_none()
        && row.bit_count == 0
        && row.raw_bits.as_deref().is_none_or(<[u8]>::is_empty))
    .then_some(Signal::CooldownStart)
}
fn planted(actors: &Actors, records: ReplayRecords<'_>, i: usize) -> Option<(u32, u64)> {
    let schema = records.schema;
    let start = &records.fields[i];
    if vrf_decode::canonical_group(actors.class_at(start)?) != STATE
        || schema.guid(component(start)?)? != ("Comp_BombEvents", Some(start.actor_net_guid))
        || schema.field(CALL, 10)? != ("BombPlantedRPC", 3_683_940_085)
        || !rpc::argument(schema, start, PLANT, 0, "PlantLocation", 2_873_175_244)
    {
        return None;
    }
    checked_location(start)?;
    let next = |offset| {
        records
            .fields
            .get(i + offset)
            .filter(|f| rpc::same(start, f))
    };
    let planter = next(1)?;
    if !rpc::argument(schema, planter, PLANT, 1, "BombPlanter", 2_737_763_130) {
        return None;
    }
    let count = match next(2) {
        None => 1,
        Some(site)
            if rpc::argument(schema, site, PLANT, 2, "PlantSite", 2_721_616_182)
                && rpc::byte(site, 2)? <= 2 =>
        {
            2
        }
        _ => return None,
    };
    Some((health::field_guid(planter).ok()?, count))
}
impl Objective {
    fn parse(actors: &Actors, batch: ReplayRecords<'_>, i: usize, at: Position) -> Option<Self> {
        let (role, pawn, last) = if batch.fields[i].handle == 2 {
            let call = spike::call(actors, batch, i, at.field_row_ordinal)?;
            let spike::Event::Defused(id) = call.event else {
                return None;
            };
            (Role::Defuse, id, call.last_row)
        } else {
            let (id, offset) = planted(actors, batch, i)?;
            (Role::Plant, id, at.field_row_ordinal + offset)
        };
        let actor = actors.get(pawn).filter(|a| a.active(at.source))?;
        let bot = actor.class.as_ref() == BOT;
        if !bot {
            Agent::from_character_class(&actor.class)?;
        }
        Some(Self {
            role,
            pawn,
            last,
            at,
            bot,
        })
    }
}

impl Reader {
    pub(super) fn packet(
        &mut self,
        actors: &Actors,
        records: ReplayRecords<'_>,
        base: u64,
        version: &str,
    ) {
        for open in records.actors.iter().filter(|a| a.event == "open") {
            match open.class_path.as_deref() {
                Some(STATE) => self.modes.push(Mode::Bomb),
                Some(path) if SWIFT_RPC.strip_suffix(CLASS_NET_CACHE_SUFFIX) == Some(path) => {
                    self.modes.push(Mode::Swiftplay)
                }
                _ => {}
            }
        }
        let respawn = if version >= "13.09" { 25 } else { 24 };
        for (i, row) in records.fields.iter().enumerate() {
            let group = row.group_path.as_ref();
            let name = row.field_name.as_deref().unwrap_or_default();
            let slot = row.handle;
            let ordinal = base + i as u64;
            let at = || Position::new(row, ordinal);
            if name == INFINITE || (slot == 77 && group == STATE && version == "13.01") {
                match rule(actors, records.schema, row, version) {
                    Some(enabled) => self.rules.push(AbilityRule { at: at(), enabled }),
                    None => self.refusals.push(ordinal),
                }
            } else if group == CALL
                && (slot == 2
                    || slot == 10
                        && !matches!(
                            name,
                            "BombPlantedRPC.BombPlanter" | "BombPlantedRPC.PlantSite"
                        ))
            {
                match Objective::parse(actors, records, i, at()) {
                    Some(v) => self.calls.push(v),
                    None => self.refusals.push(ordinal),
                }
            } else if (slot == 15 || name == "Controller")
                && (group == FORM || group == Agent::Smonk.character_class())
            {
                let value = controller(actors, records.schema, row);
                if value.is_none() {
                    self.refusals.push(ordinal);
                }
                self.control.push(Control {
                    at: at(),
                    form: group == FORM,
                    value,
                });
            } else if matches!((group, slot), (STATS, 2 | 3) | (AWAY | PERCENT | TEMP, 2))
                || (group == INVENTORY && slot == respawn)
                || (slot == 0 && group.strip_suffix(CLASS_NET_CACHE_SUFFIX) == Some(TEMP))
            {
                match self.marker(actors, records.schema, row, at()) {
                    Some(m) => self.markers.push(m),
                    None => {
                        // Never bridge a malformed statistic when measuring the next delta.
                        self.previous.remove(&(row.actor_net_guid, slot));
                        self.refusals.push(ordinal);
                    }
                }
            }
        }
    }

    fn marker(
        &mut self,
        actors: &Actors,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        position: Position,
    ) -> Option<Marker> {
        let class = actors.class_at(row)?;
        let actor = row.actor_net_guid;
        let object = component(row)?;
        let local = |name| schema.guid(object) == Some((name, Some(actor)));
        let mut count = || {
            let value = health::field_int(row).ok().filter(|v| *v >= 0)?;
            Some((value, self.previous.insert((actor, row.handle), value)))
        };
        let (player, signal) = match row.group_path.as_ref() {
            STATS => {
                let (field, crc, role) = match row.handle {
                    2 => ("AggregateKills", 1_809_942_570, Role::Kill),
                    3 => ("AggregateDeaths", 2_265_733_878, Role::Death),
                    _ => return None,
                };
                if !counters::player(class)
                    || !local("BasicCombatStatsComponent")
                    || !declared(schema, row, row.handle, field, crc)
                {
                    return None;
                }
                let (value, previous) = count()?;
                (
                    Some(actor),
                    Signal::Statistic {
                        role,
                        value,
                        previous,
                    },
                )
            }
            AWAY | PERCENT => {
                if !counters::player(class)
                    || schema
                        .guid(object)
                        .is_some_and(|(_, outer)| outer != Some(actor))
                    || !declared(schema, row, 2, "bIsPenalizedForBeingAway", 3_910_849_007)
                {
                    return None;
                }
                (Some(actor), Signal::Penalty(health::field_bool(row).ok()?))
            }
            INVENTORY => {
                if !local("InventoryComponent")
                    || !declared(schema, row, row.handle, "RespawnNumber", 1_835_148_649)
                {
                    return None;
                }
                let (value, previous) = count()?;
                (None, Signal::Respawn { value, previous })
            }
            _ if class == CAST && local("Comp_Aggrobot_X_Cooldown") => {
                (None, cooldown(schema, row)?)
            }
            _ => return None,
        };
        Some(Marker {
            position,
            player,
            signal,
        })
    }
}
