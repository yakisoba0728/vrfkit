#![forbid(unsafe_code)]

use super::Kind;
use crate::{actors::Actors, counters::declared, groups, rpc};
use vrf_decode::{
    Observation, Route, Value, canonical_group,
    reflection::{Decoder, Scope, Value as Scalar},
    wire::health::field_guid,
};
use vrf_engine::ReplayRecords;
use vrf_records::{FieldRecord, PacketSchema};

pub(super) const CHAMPION: &str = "/Game/GameModes/Components/Comp_GameState_KillChampion.Comp_GameState_KillChampion_C_ClassNetCache";

pub(super) fn game_state(class: &str) -> bool {
    matches!(
        canonical_group(class),
        groups::STATE | groups::SKIRMISH_STATE
    )
}

fn reference(decoder: Decoder, schema: PacketSchema<'_>, row: &FieldRecord) -> Option<u32> {
    let update = decoder.scalar(schema, row, Scope::Main)?.ok()?;
    let Scalar::NetGuid(id) = update.value else {
        return None;
    };
    Some(id)
}

pub(super) fn champion(
    actors: &Actors,
    decoder: Decoder,
    rows: ReplayRecords<'_>,
    i: usize,
    wire: Option<&Observation>,
) -> Option<(Kind, u32)> {
    let wire = wire?;
    let Ok(Value::DeclaredRpc(call)) = &wire.value else {
        return None;
    };
    let source = wire.source(rows.fields)?;
    let first = source.first()?;
    let component = first.object_net_guid?;
    let method = call.method;
    // The grouped decoder validates the complete transmitted mask. Keep
    // argument ordinals local to that call, including single-sided updates.
    if wire.route != Route::DeclaredRpc
        || !game_state(actors.class_at(first)?)
        || component == 0
        || component & 1 != 0
        || component == first.actor_net_guid
        || rows.schema.guid(component)
            != Some(("Comp_GameState_KillChampion", Some(first.actor_net_guid)))
        || method.receiver != CHAMPION
        || !method.coverage.contains(decoder.build(), Scope::Main)
        || method.handle != first.handle
        || rows.schema.slot_count(CHAMPION) != Some(method.slots)
        || rows.schema.field(CHAMPION, first.handle)
            != Some((method.name, method.compatible_checksum))
        || source.len() != call.arguments.len()
        || method.handles().ne(call.arguments.iter().map(|a| a.handle))
    {
        return None;
    }
    let offset = i.checked_sub(wire.fields.start)?;
    let argument = call.arguments.get(offset)?;
    let row = &rows.fields[i];
    let kind = match (
        method.compatible_checksum,
        argument.handle,
        argument.compatible_checksum,
    ) {
        (1_370_850_487, 0, 4_086_908_247) => Kind::NewChampion,
        (888_164_233, 0, 2_894_162_468) => Kind::AttackerChampion,
        (888_164_233, 1, 331_113_424) => Kind::DefenderChampion,
        _ => return None,
    };
    let Scalar::NetGuid(id) = *call.scalar(argument.handle)? else {
        return None;
    };
    (argument.row_index == offset
        && rpc::same(first, row)
        && row.compatible_checksum == Some(argument.compatible_checksum)
        && reference(decoder, rows.schema, row)? == id)
        .then_some((kind, id))
}

pub(super) struct Ceremony(Kind, &'static str, u32);

pub(super) fn ceremony(path: &str) -> Option<Ceremony> {
    use Kind::*;
    if path == "/Game/UI/InGame/HUD/Ceremonies/AceCeremony.AceCeremony_C" {
        return Some(Ceremony(AcePlayer, "AcePlayer", 1_841_902_276));
    }
    let path = path.strip_prefix("/Game/")?;
    Some(match path.strip_prefix("Ceremonies/").unwrap_or(path) {
        "FlawlessCeremony.FlawlessCeremony_C" => {
            Ceremony(FlawlessTeam, "FlawlessTeam", 3_355_379_499)
        }
        "ThriftyCeremony.ThriftyCeremony_C" => {
            Ceremony(SalvagingTeam, "SalvagingTeam", 936_511_401)
        }
        "TeamAceCeremony.TeamAceCeremony_C" => {
            Ceremony(TeamAcingTeam, "TeamAcingTeam", 1_655_581_842)
        }
        "CloserCeremony.CloserCeremony_C" => Ceremony(CloserPlayer, "CloserPlayer", 951_985_780),
        "ClutchCeremony.ClutchCeremony_C" => Ceremony(ClutchPlayer, "ClutchPlayer", 829_915_424),
        _ => return None,
    })
}

impl Ceremony {
    pub(super) fn read(
        self,
        actors: &Actors,
        decoder: Decoder,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
    ) -> Option<(Kind, u32)> {
        let Self(kind, name, crc) = self;
        let slots = if kind == Kind::SalvagingTeam { 19 } else { 17 };
        if row.object_net_guid.is_some()
            || actors.class_at(row)? != row.group_path.as_ref()
            || schema.slot_count(&row.group_path) != Some(slots)
            || !declared(schema, row, 15, name, crc)
        {
            return None;
        }
        let id = if kind == Kind::AcePlayer {
            reference(decoder, schema, row)?
        } else {
            field_guid(row).ok()?
        };
        Some((kind, id))
    }
}
