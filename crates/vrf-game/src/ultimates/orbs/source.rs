#![forbid(unsafe_code)]

//! Exact user component layouts, reciprocal target arrays and delivery RPCs.
use super::{AUTH, Call, ORB, Orb, Position, USABLE};
use crate::{RecordProvenance, actors::Actors, array, counters::declared, groups::STATE, rpc};
use vrf_decode::wire::health;
use vrf_records::{FieldRecord, PacketSchema};

const PARAMS: &str = "/Game/BaseGameState.BaseGameState_C:OrbPickedUpRPC";
const USER_FIELDS: [(&str, u32); 7] = [
    ("CurrentUsingComponent", 2_976_205_367),
    ("UseFinishType", 985_368_745),
    ("ChangeId", 3_631_242_266),
    ("CurrentUsingStartTime", 2_319_860_043),
    ("Character", 1_771_532_671),
    ("NetTimestamp", 1_526_373_506),
    ("RespawnNumber", 1_804_051_860),
];
fn component(
    actors: &Actors,
    schema: PacketSchema<'_>,
    row: &FieldRecord,
    label: &str,
) -> Option<()> {
    actors.class_at(row)?;
    let id = row.object_net_guid?;
    (id != 0 && id & 1 == 0 && schema.guid(id) == Some((label, Some(row.actor_net_guid))))
        .then_some(())
}
pub(super) fn progress(
    actors: &Actors,
    schema: PacketSchema<'_>,
    row: &FieldRecord,
) -> Option<f32> {
    component(actors, schema, row, "Usable")?;
    if !declared(schema, row, 4, "HighestProgress", 3_565_224_348) {
        return None;
    }
    health::field_float(row).ok().filter(|&n| n >= 0.)
}
pub(super) fn user_id(
    actors: &Actors,
    schema: PacketSchema<'_>,
    rows: &[FieldRecord],
    ordinal: u64,
) -> Option<u32> {
    let row = rows.last()?;
    component(actors, schema, row, "Usable")?;
    if !declared(schema, row, 5, AUTH, 2_354_322_982) {
        return None;
    }
    let patch = array::decode(rows, ordinal, 5, false, |_, h| {
        (h == 6).then_some((6, "User", false))
    })?;
    if patch.size == 0 && row.bit_count == 16 {
        return Some(0);
    }
    let [user] = &*patch.items else { return None };
    let child = user.child(6)?.1;
    if patch.size != 1
        || child.bit_count.checked_add(48) != Some(row.bit_count)
        || schema.field(USABLE, 6) != Some(("User", 467_255_569))
    {
        return None;
    }
    let guid = health::field_guid(child).ok()?;
    let ("InteractableUser", Some(owner)) = schema.guid(guid)? else {
        return None;
    };
    (owner != 0 && guid != 0 && guid & 1 == 0).then_some(guid)
}

#[derive(Clone, Copy)]
pub(super) enum Change {
    Start { owner: u32, component: u32 },
    Stop(u8),
    Replace,
    Other,
}
pub(super) fn user(
    actors: &Actors,
    schema: PacketSchema<'_>,
    rows: &[FieldRecord],
    version: &str,
) -> Option<(i32, Change)> {
    let first = rows.first()?;
    component(actors, schema, first, "InteractableUser")?;
    let mut slots = [None; 7];
    let mut last = 1;
    for f in rows {
        let i = f.handle.checked_sub(2)? as usize;
        let &(name, crc) = USER_FIELDS.get(i)?;
        if f.handle <= last || !declared(schema, f, f.handle, name, crc) {
            return None;
        }
        slots[i] = Some(f);
        last = f.handle;
    }
    let [using, finish, change, start, pawn, clock, respawn] = slots;
    let id = health::field_int(change?).ok().filter(|&v| v > 0)?;
    let code = match finish {
        Some(f) => Some(rpc::raw_byte(f, 2).filter(|&n| n <= 2)?),
        None => None,
    };
    if [using, start, pawn, clock, respawn]
        .iter()
        .all(Option::is_none)
    {
        return (!matches!(version, "12.10" | "12.11")).then_some((id, Change::Other));
    }
    if matches!(version, "12.10" | "12.11" | "13.00") {
        return None;
    }
    let time = health::field_float(start?).ok()?;
    let stamp = health::field_float(clock?).ok()?;
    if using.is_none() && code.is_none() && pawn.is_none() && respawn.is_none() {
        return (time >= 0. && stamp >= 0.).then_some((id, Change::Replace));
    }
    let body = health::field_guid(pawn?).ok()?;
    let life = health::field_int(respawn?).ok()?;
    let component = health::field_guid(using?).ok()?;
    if component == 0 {
        let finish = code?;
        return (matches!(finish, 1 | 2)
            && body == 0
            && life == -1
            && time.to_bits() == (-1f32).to_bits()
            && stamp.to_bits() == f32::MIN.to_bits())
        .then_some((id, Change::Stop(finish)));
    }
    let ("Usable", Some(owner)) = schema.guid(component)? else {
        return None;
    };
    (owner != 0
        && owner != first.actor_net_guid
        && body == first.actor_net_guid
        && code.unwrap_or(0) == 0
        && life >= 0
        && time >= 0.
        && stamp >= 0.)
        .then_some((id, Change::Start { owner, component }))
}

pub(super) fn delivery(
    actors: &Actors,
    schema: PacketSchema<'_>,
    rows: &[FieldRecord],
    first: Position,
) -> Option<Call> {
    let [user, collected] = rows else { return None };
    let path = rpc::route(actors, schema, user, "OrbPickedUpRPC", 1_724_495_172)?;
    if vrf_decode::canonical_group(path) != STATE
        || user.handle != 9
        || !rpc::same(user, collected)
        || user.field_name.as_deref() != Some("OrbPickedUpRPC.Orb Gatherer")
        || collected.field_name.as_deref() != Some("OrbPickedUpRPC.Collectable Orb")
        || !rpc::argument(schema, user, PARAMS, 0, "Orb Gatherer", 2_930_585_102)
        || !rpc::argument(
            schema,
            collected,
            PARAMS,
            1,
            "Collectable Orb",
            2_066_098_074,
        )
        || !rows.iter().all(|v| matches!(v.bit_count, 16 | 24))
    {
        return None;
    }
    let body = rpc::reference(user)?;
    let net_guid = rpc::reference(collected)?;
    let actor = actors.get(net_guid)?;
    if body == 0
        || net_guid == 0
        || (body | net_guid) & 1 != 0
        || schema.guid(net_guid).is_some()
        || actor.class.as_ref() != ORB
        || !actor.active(RecordProvenance::of(user))
    {
        return None;
    }
    let orb = Orb {
        net_guid,
        opening: actor.opened.ordinal,
    };
    Some(Call {
        first,
        body,
        player: 0,
        orb,
    })
}
