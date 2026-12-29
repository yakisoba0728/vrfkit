//! Join a made request, cancellation and fulfillment to a unique later
//! same-ms purchase on the requester's prior body. No payment from mere custody.
use super::{
    capture::owned,
    index::{Book, one},
    *,
};
use crate::{
    FieldRecord, PacketSchema,
    gameplay::{
        actors::Actors,
        counters::player,
        review::{Context, rpc},
    },
    wire::health,
};
use std::collections::{BTreeMap, BTreeSet};

pub(super) const CACHE: &str = "/Script/ShooterGame.GunRequestComponent_ClassNetCache";
const CANCEL: &str = "NetMulticastCancelGunRequest";
const FULFILL: &str = "NetMulticastFulfillGunRequest";
const MAKE: &str = "NetMulticastMakeGunRequest";
const ROUTES: [(&str, u32); 3] = [
    (CANCEL, 4_271_824_674),
    (FULFILL, 1_564_672_233),
    (MAKE, 1_542_813_171),
];
const ARGUMENTS: [(&str, u32); 3] = [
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
    id & 1 == 1
        && outer & 1 == 1
        && package.starts_with("/Game/")
        && package.rsplit('/').next().is_some_and(|base| {
            !base.is_empty()
                && name
                    .strip_prefix("Default__")
                    .and_then(|n| n.strip_suffix("_C"))
                    == Some(base)
        })
}

#[derive(Clone, Copy)]
enum Step {
    Make(u32),
    Cancel,
    Fulfill(u32, u32),
}

#[derive(Clone, Copy)]
pub(super) struct Request {
    first: Position,
    step: Option<Step>,
}

pub(super) fn decode(
    actors: &Actors,
    schema: PacketSchema<'_>,
    fields: &[FieldRecord],
    first: Position,
) -> Request {
    fn parse(actors: &Actors, schema: PacketSchema<'_>, rows: &[FieldRecord]) -> Option<Step> {
        let f = rows.first()?;
        let &(name, crc) = ROUTES.get(f.handle as usize)?;
        if !actors.class_at(f).is_some_and(player)
            || !owned(schema, f, "GunRequestComponent")
            || f.group_path.as_ref() != CACHE
            || schema.field(CACHE, f.handle) != Some((name, crc))
            || rows.len() != if name == FULFILL { 3 } else { 2 }
        {
            return None;
        }
        let path = format!("/Script/ShooterGame.GunRequestComponent:{name}");
        for (index, (row, (key, hash))) in rows.iter().zip(ARGUMENTS).enumerate() {
            if !rpc::same(f, row)
                || row.field_name.as_deref()?.split_once('.') != Some((name, key))
                || !rpc::argument(schema, row, &path, index as u32, key, hash)
            {
                return None;
            }
        }
        let id = health::field_guid(f).ok()?;
        if rpc::raw_byte(&rows[1], 2)? != u8::from(id != 0) || (name == CANCEL) != (id == 0) {
            return None;
        }
        if id != 0 && (f.bit_count != 16 || !asset(schema, id)) {
            return None;
        }
        Some(match name {
            MAKE => Step::Make(id),
            CANCEL => Step::Cancel,
            _ => {
                let payer = health::field_guid(&rows[2]).ok()?;
                let a = actors.get(payer)?;
                if !player(&a.class) || !a.active(crate::gameplay::RecordProvenance::of(f)) {
                    return None;
                }
                Step::Fulfill(id, payer)
            }
        })
    }
    Request {
        first,
        step: parse(actors, schema, fields),
    }
}

pub(super) fn resolve(book: &mut Book, context: &Context) {
    let mut cursor = context.cursor();
    let mut latest = BTreeMap::new();
    let mut claimed = BTreeSet::new();
    for request in &book.requests {
        let first = request.first;
        let at = first.source;
        let actor = at.actor_net_guid;
        let key = (actor, at.object_net_guid);
        let previous = latest.remove(&key);
        match (request.step, previous) {
            (Some(Step::Make(asset)), _) => {
                latest.insert(key, (asset, None));
            }
            (Some(Step::Cancel), Some((asset, None))) => {
                latest.insert(key, (asset, Some(at.time_ms)));
            }
            (Some(Step::Fulfill(asset, payer)), Some((prior, Some(t))))
                if t == at.time_ms && prior == asset && payer != actor =>
            {
                cursor.before(first.field_row_ordinal);
                let Some(body) = cursor.body(actor, at) else {
                    continue;
                };
                if book.relation(actor, payer, first) != Some(Relation::Ally) {
                    continue;
                }
                let candidates = book.guns.keys().copied().filter(|&a| {
                    [
                        (Member::Owner, body.character_net_guid),
                        (Member::Purchaseable, asset),
                        (Member::Buyer, payer),
                    ]
                    .into_iter()
                    .all(|(member, id)| {
                        book.single(a, member, t).is_some_and(|w| {
                            w.value == Some(id)
                                && w.row() > first.field_row_ordinal + 2
                                && w.position.source.packet_id >= at.packet_id
                        })
                    })
                });
                if let Some(item) = one(candidates) {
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
