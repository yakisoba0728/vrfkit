#![forbid(unsafe_code)]

//! Health follows a body. Shield life follows a single attachment, and may
//! appear on either a health call or the item's own replication stream.

use crate::{
    actors::{Classes, Players},
    add,
    model::{Change, Timeline},
    objective::nonnegative,
};
use std::collections::BTreeMap;
use vrf_decode::wire::{ArmorUpdate, Route, Value};
use vrf_engine::ReplayRecords;
use vrf_records::{FieldRecord, PacketSchema};

const PLASMA: &str = "/Game/Gear/PlasmaArmor/PlasmaArmorItem.PlasmaArmorItem_C";

#[derive(Clone, Copy)]
enum Reading {
    Body(u32, Change),
    Forget { body: u32, replaced: bool },
    Slot { body: u32, empty: bool },
    Owner(Option<u32>),
    Life(Option<u32>, Option<f64>),
    Pool(f64),
    Refused,
}

#[derive(Clone, Copy)]
struct At {
    t: u32,
    order: u64,
    packet: Option<u32>,
    item: u32,
}

impl At {
    fn field(row: &FieldRecord, order: u64) -> Self {
        Self {
            t: row.time_ms,
            order,
            packet: Some(row.packet_id),
            item: row.actor_net_guid,
        }
    }

    fn emit(self, out: &mut Timeline, id: u32, change: Change) {
        out.state(self.t, self.order, id, change);
    }
}

#[derive(Default)]
pub(crate) struct Vitals {
    log: Vec<(At, Reading)>,
    sections: BTreeMap<u32, Option<u32>>,
}

impl Vitals {
    fn bind(&mut self, item: u32, section: u32) {
        self.sections
            .entry(item)
            .and_modify(|old| {
                if *old != Some(section) {
                    *old = None;
                }
            })
            .or_insert(Some(section));
    }

    pub fn slot(&mut self, t: u32, order: u64, body: u32, item: Option<u32>) {
        let at = At {
            t,
            order,
            packet: None,
            item: item.unwrap_or(0),
        };
        self.log.push((
            at,
            Reading::Slot {
                body,
                empty: item == Some(0),
            },
        ));
    }

    pub fn forget(&mut self, t: u32, order: u64, body: u32, replaced: bool) {
        let at = At {
            t,
            order,
            packet: None,
            item: 0,
        };
        self.log.push((at, Reading::Forget { body, replaced }));
    }

    pub fn pool(&mut self, schema: PacketSchema<'_>, row: &FieldRecord, order: u64) {
        if matches!(row.handle, 14 | 15)
            && row.group_path.as_ref() == PLASMA
            && row.field_name.as_deref() == Some("CurrentRegenPool")
        {
            let value = nonnegative(schema, row, "CurrentRegenPool", 2_095_197_785);
            self.log.push((
                At::field(row, order),
                value.map_or(Reading::Refused, Reading::Pool),
            ));
        }
    }

    pub fn observe(&mut self, rows: ReplayRecords<'_>, base: u64) {
        for obs in rows.wire_values.unwrap_or_default() {
            let Some(row) = rows.fields.get(obs.fields.start) else {
                continue;
            };
            let at = At::field(row, base + obs.fields.start as u64);
            let actor = row.actor_net_guid;
            match &obs.value {
                Ok(Value::Health(call)) => {
                    for change in call.update.changes() {
                        let id = change.component_net_guid;
                        let life = f64::from(change.life_result);
                        let Some((role, Some(owner))) = rows.schema.guid(id) else {
                            continue;
                        };
                        let reading = match role {
                            "HealthDamageSection" if owner == actor => {
                                Reading::Body(actor, Change::Hp(life))
                            }
                            "OverhealDamageSection" | "DamageSection_Vampire_Q_BloodArmor"
                                if owner == actor =>
                            {
                                Reading::Body(actor, Change::Overheal(life))
                            }
                            "AttachedDamageSection" => {
                                self.bind(owner, id);
                                self.log.push((
                                    At { item: owner, ..at },
                                    Reading::Life(Some(actor), Some(life)),
                                ));
                                continue;
                            }
                            _ => continue,
                        };
                        self.log.push((at, reading));
                    }
                }
                Ok(Value::Armor(update)) => {
                    let Some(id) = row.object_net_guid else {
                        continue;
                    };
                    self.bind(actor, id);
                    let reading = match *update {
                        ArmorUpdate::ClearOwner => Reading::Owner(None),
                        ArmorUpdate::SetOwner { actor_net_guid, .. } => {
                            Reading::Owner(Some(actor_net_guid))
                        }
                        ArmorUpdate::SetLife { life, alive: true } => {
                            Reading::Life(None, life.map(f64::from))
                        }
                        _ => Reading::Refused,
                    };
                    self.log.push((at, reading));
                }
                Err(_)
                    if matches!(
                        obs.route,
                        Route::ArmorClearOwner | Route::ArmorSetOwner | Route::ArmorSetLife
                    ) =>
                {
                    self.log.push((at, Reading::Refused));
                }
                _ => {}
            }
        }
    }

    pub fn finish(mut self, players: &Players, classes: &Classes, out: &mut Timeline) {
        self.log.sort_by_key(|(at, _)| (at.t, at.order));
        let mut armor = Armor::default();
        for (at, reading) in self.log {
            let item = at.item;
            let unique = self.sections.get(&item).is_some_and(Option::is_some);
            let label = classes.armor(item, at.t, at.packet);
            match reading {
                Reading::Body(body, change) => {
                    if let Some(id) = players.body(body) {
                        at.emit(out, id, change);
                    }
                }
                Reading::Forget { body, replaced } => {
                    let Some(id) = players.body(body) else {
                        continue;
                    };
                    if replaced && armor.slots.get(&id).is_some_and(|v| v.0 == body) {
                        armor.slots.insert(id, (body, 0));
                    }
                    if armor.attached.get(&id).is_some_and(|v| v.0 == body) {
                        armor.attach(at, id, body, None, false, out);
                    }
                }
                Reading::Slot { body, empty } => {
                    if let Some(id) = players.body(body) {
                        if item != 0 {
                            for slot in armor.slots.values_mut().filter(|x| x.1 == item) {
                                *slot = (0, 0);
                            }
                        }
                        armor.slots.insert(id, (body, item));
                        armor.attach(at, id, body, label, empty, out);
                    } else if item != 0 {
                        armor.clear(at, out);
                    }
                }
                Reading::Owner(None) => armor.clear(at, out),
                Reading::Owner(Some(body)) if unique && label.is_some() => {
                    let owner = players
                        .body(body)
                        .filter(|id| armor.slots.get(id).is_none_or(|&slot| slot == (body, item)));
                    if let Some(id) = owner {
                        armor.attach(at, id, body, label, false, out);
                    } else if armor.owners.contains_key(&item) {
                        armor.clear(at, out);
                    }
                }
                Reading::Life(body, value) if unique && label.is_some() => {
                    armor.life(at, body, value, out)
                }
                Reading::Pool(pool) if unique && label == Some("Plasma") => {
                    armor.pools.insert(item, pool);
                    if let Some(&id) = armor.owners.get(&item) {
                        at.emit(out, id, Change::RegenPool(pool));
                    }
                }
                _ => {
                    out.note("invalidShield");
                    armor.clear(at, out);
                }
            }
        }
        if !armor.early.is_empty() {
            add(
                &mut out.diagnostics,
                "unplacedArmorLife",
                armor.early.len() as u64,
            );
        }
    }
}

#[derive(Default)]
struct Armor {
    // Keep slot evidence after an owner clear, but invalidate it on a body switch.
    slots: BTreeMap<u32, (u32, u32)>,
    attached: BTreeMap<u32, (u32, u32)>,
    owners: BTreeMap<u32, u32>,
    early: BTreeMap<u32, (u32, f64)>,
    pools: BTreeMap<u32, f64>,
    depleted: BTreeMap<u32, u32>,
}

impl Armor {
    fn detach(&mut self, id: u32) -> bool {
        if let Some((_, item)) = self.attached.remove(&id) {
            self.owners.remove(&item);
            self.depleted.remove(&item);
            true
        } else {
            false
        }
    }

    fn clear(&mut self, at: At, out: &mut Timeline) {
        if let Some(&id) = self.owners.get(&at.item) {
            self.detach(id);
            at.emit(out, id, Change::ArmorType(None));
            at.emit(out, id, Change::Armor(None));
        }
        if self.early.remove(&at.item).is_some() {
            out.note("unplacedArmorLife");
        }
        self.pools.remove(&at.item);
    }

    fn attach(
        &mut self,
        at: At,
        id: u32,
        body: u32,
        label: Option<&'static str>,
        empty: bool,
        out: &mut Timeline,
    ) {
        let item = at.item;
        if label.is_some() && self.attached.get(&id) == Some(&(body, item)) {
            return;
        }
        let prior = self.detach(id);
        if item == 0 && !empty && !prior {
            return;
        }
        let mut balance = empty.then_some(0.);
        if label.is_some() {
            if self.owners.contains_key(&item) {
                self.clear(at, out);
            }
            self.attached.insert(id, (body, item));
            self.owners.insert(item, id);
            if let Some((ms, life)) = self.early.remove(&item) {
                if ms == at.t {
                    balance = Some(life);
                    if life == 0. {
                        self.depleted.insert(item, ms);
                    }
                } else {
                    out.note("unplacedArmorLife");
                }
            }
        } else if item != 0 {
            out.note("unlabelledArmor");
        }
        at.emit(out, id, Change::ArmorType(label));
        at.emit(out, id, Change::Armor(balance));
        if label == Some("Plasma") {
            if let Some(&pool) = self.pools.get(&item) {
                at.emit(out, id, Change::RegenPool(pool));
            }
        }
    }

    fn life(&mut self, at: At, body: Option<u32>, value: Option<f64>, out: &mut Timeline) {
        let item = at.item;
        let Some(&id) = self.owners.get(&item) else {
            // Item life may be announced before a purchase in the same tick.
            match (body, value) {
                (None, Some(v)) if self.early.insert(item, (at.t, v)).is_none() => return,
                (None, None) => {
                    self.early.remove(&item);
                }
                _ => {}
            }
            out.note("unplacedArmorLife");
            return;
        };
        if body.is_some_and(|b| self.attached.get(&id) != Some(&(b, item))) {
            out.note("unplacedArmorLife");
            return;
        }
        if value.is_none() {
            if self.depleted.get(&item) == Some(&at.t) {
                return;
            }
            out.note("unplacedArmorLife");
        }
        if value == Some(0.) {
            self.depleted.insert(item, at.t);
        } else {
            self.depleted.remove(&item);
        }
        at.emit(out, id, Change::Armor(value));
    }
}

#[cfg(test)]
mod tests;
