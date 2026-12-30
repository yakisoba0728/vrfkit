#![forbid(unsafe_code)]

//! The item owns its ammunition. Both the modern equip reference and the
//! independently observed owner must agree before a balance is published.

use super::{
    Asset, BTreeMap, Change, Classes, Edit, FieldRecord, PacketSchema, Players, Timeline, Write,
    reference,
};
use vrf_decode::wire::health::field_int;
use vrf_records::FxHashMap;

const AMMO: &str = "/Script/ShooterGame.AmmoComponent";
const MACHINE: &str = "/Script/ShooterGame.EquippableStateMachineComponent";

#[derive(Clone, Copy, Debug)]
pub(super) enum Property {
    Owner,
    Magazine,
    Reserve,
    State(bool),
    Close,
}

pub(super) fn field(
    schema: PacketSchema<'_>,
    row: &FieldRecord,
    order: u64,
    classes: &Classes,
) -> Option<Write> {
    let name = row.field_name.as_deref()?;
    if !matches!(name, "Owner" | "AuthResourceAmount" | "CurrentState") {
        return None;
    }
    let gun = row.actor_net_guid;
    let gun_path = classes.firearm(gun)?;
    let mut valid = classes.on_channel(row);
    let (prop, path, handle, crc, value) = if name == "Owner" {
        valid &= row.object_net_guid.is_none();
        (Property::Owner, gun_path, 11, 1_022_089_157, reference(row))
    } else {
        let object = row.object_net_guid?;
        let (component, outer) = schema.guid(object)?;
        valid &= outer == Some(gun) && object != gun && object != 0 && object & 1 == 0;
        match (name, component) {
            ("AuthResourceAmount", "MagazineAmmo" | "ReserveAmmo") => {
                let prop = if component == "MagazineAmmo" {
                    Property::Magazine
                } else {
                    Property::Reserve
                };
                let amount = field_int(row)
                    .ok()
                    .filter(|&n| row.value_i64() == Some(n.into()))
                    .and_then(|v| u32::try_from(v).ok());
                (prop, AMMO, 2, 4_065_072_363, amount)
            }
            ("CurrentState", "EquippableStateMachine") => {
                let id = reference(row);
                let state = id
                    .and_then(|v| schema.guid(v))
                    .filter(|&(s, owner)| !s.is_empty() && owner == Some(gun));
                valid &= id == Some(0) || state.is_some();
                let reload = matches!(state, Some(("ReloadState" | "ReloadStateEmpty", _)));
                (Property::State(reload), MACHINE, 2, 4_056_670_932, id)
            }
            _ => return None,
        }
    };
    valid &= row.group_path.as_ref() == path
        && row.handle == handle
        && row.compatible_checksum == Some(crc)
        && schema.field(path, handle) == Some((name, crc));
    Some(Write::at(
        row,
        order,
        Edit::Gun(prop),
        value.filter(|_| valid),
    ))
}

#[derive(Default, Clone, Copy)]
struct Ammo {
    magazine: Option<u32>,
    reserve: Option<u32>,
    reload: Option<bool>,
}

impl Ammo {
    fn diff(self, old: Self, at: Write, player: u32, out: &mut Timeline) {
        if self.magazine != old.magazine {
            out.state(at.t, at.order, player, Change::MagazineAmmo(self.magazine));
        }
        if self.reserve != old.reserve {
            out.state(at.t, at.order, player, Change::ReserveAmmo(self.reserve));
        }
        if self.reload != old.reload {
            out.state(at.t, at.order, player, Change::Reloading(self.reload));
        }
    }
}

#[derive(Default, Clone, Copy)]
struct Gun {
    owner: Option<u32>,
    ammo: Ammo,
    seen_reload: bool,
}

#[derive(Default)]
pub(super) struct Firearms {
    // A close can clear several hands on the same source row in body order.
    hands: BTreeMap<u32, u32>,
    items: FxHashMap<u32, Gun>,
}

impl Firearms {
    pub fn forget(&mut self, body: u32) {
        self.hands.remove(&body);
    }

    pub fn equip(&mut self, w: Write, p: u32, classes: &Classes, out: &mut Timeline) {
        self.forget(w.actor);
        if !matches!(classes.asset(w.actor, w.t), Some(Asset::Body(_))) {
            return;
        }
        let Some(id) = w
            .value
            .filter(|&id| classes.asset(id, w.t).and_then(Asset::firearm).is_some())
        else {
            return;
        };
        self.hands.insert(w.actor, id);
        if let Some(gun) = self.items.get(&id).filter(|gun| gun.owner == Some(w.actor)) {
            gun.ammo.diff(Ammo::default(), w, p, out);
        }
    }

    pub fn update(
        &mut self,
        w: Write,
        prop: Property,
        players: &Players,
        classes: &Classes,
        out: &mut Timeline,
    ) {
        let id = w.actor;
        if classes.firearm(id).is_none() {
            return;
        }
        if matches!(prop, Property::Close) {
            self.items.remove(&id);
            self.hands.retain(|&body, held| {
                if *held != id {
                    return true;
                }
                if let Some(p) = players.body(body) {
                    out.state(w.t, w.order, p, Change::Weapon(None));
                }
                false
            });
            return;
        }
        let gun = self.items.entry(id).or_default();
        let old = *gun;
        if w.value.is_none() {
            out.note("invalidFirearm");
        }
        match prop {
            Property::Owner => gun.owner = w.value.filter(|&body| players.body(body).is_some()),
            Property::Magazine => gun.ammo.magazine = w.value,
            Property::Reserve => gun.ammo.reserve = w.value,
            Property::State(reload) => {
                gun.seen_reload |= reload && w.value.is_some();
                if !gun.seen_reload {
                    return;
                }
                gun.ammo.reload = w.value.filter(|&v| v != 0).map(|_| reload);
            }
            Property::Close => unreachable!(),
        }
        let visible = |gun: Gun| {
            gun.owner
                .filter(|body| self.hands.get(body) == Some(&id))
                .and_then(|body| players.body(body))
        };
        let (before, after) = (visible(old), visible(*gun));
        if before != after {
            if let Some(p) = before {
                Ammo::default().diff(old.ammo, w, p, out);
            }
        }
        if let Some(p) = after {
            let prior = if before == after {
                old.ammo
            } else {
                Ammo::default()
            };
            gun.ammo.diff(prior, w, p, out);
        }
    }
}
