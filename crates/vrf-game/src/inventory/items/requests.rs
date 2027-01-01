#![forbid(unsafe_code)]

//! Resolve a request only after an uninterrupted make, cancel and fulfill
//! sequence with one eligible purchased item on the ally's body.
use super::{
    Member, Position, Relation,
    book::{Book, one},
    declarations::owned,
};
use crate::{RecordProvenance, actors::Actors, context::Context, counters::player, rpc};
use std::collections::{BTreeMap, BTreeSet};
use vrf_decode::wire::health;
use vrf_records::{FieldRecord, PacketSchema};

pub(super) const CACHE: &str = "/Script/ShooterGame.GunRequestComponent_ClassNetCache";
const METHODS: [(&str, u32, &str); 3] = [
    (
        "NetMulticastCancelGunRequest",
        4_271_824_674,
        "/Script/ShooterGame.GunRequestComponent:NetMulticastCancelGunRequest",
    ),
    (
        "NetMulticastFulfillGunRequest",
        1_564_672_233,
        "/Script/ShooterGame.GunRequestComponent:NetMulticastFulfillGunRequest",
    ),
    (
        "NetMulticastMakeGunRequest",
        1_542_813_171,
        "/Script/ShooterGame.GunRequestComponent:NetMulticastMakeGunRequest",
    ),
];
const PARAMS: [(&str, u32); 3] = [
    ("RequestedGun", 2_534_735_593),
    ("RequestState", 2_305_320_373),
    ("FulfillingPlayer", 570_991_431),
];

pub(super) fn asset(schema: PacketSchema<'_>, id: u32) -> bool {
    let Some((name, Some(outer))) = schema.guid(id) else {
        return false;
    };
    let Some((package, None)) = schema.guid(outer) else {
        return false;
    };
    let label = name
        .strip_prefix("Default__")
        .and_then(|v| v.strip_suffix("_C"));
    id & outer & 1 != 0
        && package.starts_with("/Game/")
        && package
            .rsplit('/')
            .next()
            .is_some_and(|leaf| !leaf.is_empty() && label == Some(leaf))
}
#[derive(Clone, Copy)]
enum Action {
    Make(u32),
    Cancel,
    Fulfill { gun: u32, payer: u32 },
}
pub(super) struct Request {
    position: Position,
    action: Option<Action>,
}

fn parse(actors: &Actors, schema: PacketSchema<'_>, rows: &[FieldRecord]) -> Option<Action> {
    let first = rows.first()?;
    let &(method, crc, path) = METHODS.get(first.handle as usize)?;
    if rows.len() != 2 + usize::from(first.handle == 1)
        || !actors.class_at(first).is_some_and(player)
        || first.group_path.as_ref() != CACHE
        || schema.field(CACHE, first.handle) != Some((method, crc))
        || !owned(schema, first, "GunRequestComponent")
    {
        return None;
    }
    for (i, (row, (name, crc))) in rows.iter().zip(PARAMS).enumerate() {
        if !rpc::same(row, first)
            || row.field_name.as_deref()?.split_once('.') != Some((method, name))
            || !rpc::argument(schema, row, path, i as u32, name, crc)
        {
            return None;
        }
    }
    let gun = health::field_guid(first).ok()?;
    if rpc::raw_byte(&rows[1], 2)? != u8::from(gun != 0) || (first.handle == 0) != (gun == 0) {
        return None;
    }
    if gun != 0 && (first.bit_count != 16 || !asset(schema, gun)) {
        return None;
    }
    match first.handle {
        0 => Some(Action::Cancel),
        2 => Some(Action::Make(gun)),
        _ => {
            let payer = health::field_guid(&rows[2]).ok()?;
            let owner = actors.get(payer)?;
            (player(&owner.class) && owner.active(RecordProvenance::of(first)))
                .then_some(Action::Fulfill { gun, payer })
        }
    }
}
pub(super) fn decode(
    actors: &Actors,
    schema: PacketSchema<'_>,
    fields: &[FieldRecord],
    position: Position,
) -> Request {
    Request {
        position,
        action: parse(actors, schema, fields),
    }
}
pub(super) fn resolve(book: &mut Book, ctx: &Context) {
    let mut open = BTreeMap::new();
    let mut claimed = BTreeSet::new();
    let mut prior = ctx.cursor();
    for request in &book.requests {
        let first = request.position;
        let at = first.source;
        let actor = at.actor_net_guid;
        let key = (actor, at.object_net_guid);
        let old = open.remove(&key);
        match (request.action, old) {
            (Some(Action::Make(gun)), _) => {
                open.insert(key, (gun, None));
            }
            (Some(Action::Cancel), Some((gun, None))) => {
                open.insert(key, (gun, Some(at.time_ms)));
            }
            (Some(Action::Fulfill { gun, payer }), Some((previous, Some(time))))
                if time == at.time_ms && gun == previous && actor != payer =>
            {
                prior.before(first.field_row_ordinal);
                let Some(body) = prior.body(actor, at) else {
                    continue;
                };
                if book.relation(actor, payer, first) != Some(Relation::Ally) {
                    continue;
                }
                let constraints = [
                    (Member::Owner, body.character_net_guid),
                    (Member::Purchaseable, gun),
                    (Member::Buyer, payer),
                ];
                let ids = book.guns.keys().copied().filter(|&id| {
                    constraints.iter().all(|&(member, value)| {
                        book.single(id, member, time).is_some_and(|w| {
                            w.value == Some(value)
                                && w.row() > first.field_row_ordinal + 2
                                && w.position.source.packet_id >= at.packet_id
                        })
                    })
                });
                if let Some(item) = one(ids) {
                    if claimed.insert(item) {
                        book.fulfills.insert(item, (payer, first));
                    } else {
                        book.fulfills.remove(&item);
                    }
                }
            }
            _ => {}
        }
    }
}
