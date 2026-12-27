//! A shield's class identifies the item. Only an active attachment identifies its wearer.

use super::{
    Classes, Players, count,
    model::{Change, Timeline},
    timeline::actor_number,
};
use crate::{
    FieldRecord, PacketSchema, ReplayRecords,
    wire::{ArmorUpdate, Route, Value},
};
use std::collections::BTreeMap;

const PLASMA: &str = "/Game/Gear/PlasmaArmor/PlasmaArmorItem.PlasmaArmorItem_C";

#[derive(Clone, Copy)]
enum Reading {
    Body(u32, Change),
    Forget {
        body: u32,
        replaced: bool,
    },
    Slot {
        body: u32,
        empty: bool,
    },
    Owner(Option<u32>),
    Life {
        body: Option<u32>,
        value: Option<f64>,
    },
    Pool(f64),
    Invalid,
}

#[derive(Clone, Copy)]
struct Write {
    t: u32,
    ordinal: u64,
    packet: Option<u32>,
    item: u32,
    reading: Reading,
}

#[derive(Default)]
pub(super) struct Vitals {
    writes: Vec<Write>,
    sections: BTreeMap<u32, Option<u32>>,
}

impl Vitals {
    fn section(&mut self, item: u32, section: u32) {
        let old = self.sections.entry(item).or_insert(Some(section));
        if *old != Some(section) {
            *old = None;
        }
    }

    pub fn forget(&mut self, t: u32, ordinal: u64, body: u32, replaced: bool) {
        self.writes.push(Write {
            t,
            ordinal,
            item: 0,
            packet: None,
            reading: Reading::Forget { body, replaced },
        });
    }

    pub fn slot(&mut self, t: u32, ordinal: u64, body: u32, item: Option<u32>) {
        self.writes.push(Write {
            t,
            ordinal,
            packet: None,
            item: item.unwrap_or(0),
            reading: Reading::Slot {
                body,
                empty: item == Some(0),
            },
        });
    }

    pub fn pool(&mut self, schema: PacketSchema<'_>, row: &FieldRecord, ordinal: u64) {
        if row.group_path.as_ref() == PLASMA
            && matches!(row.handle, 14 | 15)
            && row.field_name.as_deref() == Some("CurrentRegenPool")
        {
            let value = actor_number(schema, row, "CurrentRegenPool", 2_095_197_785);
            self.writes.push(Write {
                t: row.time_ms,
                packet: Some(row.packet_id),
                ordinal,
                item: row.actor_net_guid,
                reading: value.map_or(Reading::Invalid, Reading::Pool),
            });
        }
    }

    pub fn observe(&mut self, batch: ReplayRecords<'_>, offset: u64) {
        for w in batch.wire_values.unwrap_or_default() {
            let row = &batch.fields[w.fields.start];
            let actor = row.actor_net_guid;
            let mut write = Write {
                t: row.time_ms,
                packet: Some(row.packet_id),
                ordinal: offset + w.fields.start as u64,
                item: actor,
                reading: Reading::Invalid,
            };
            match &w.value {
                Ok(Value::Health(call)) => {
                    for ch in call.update.changes() {
                        let section = ch.component_net_guid;
                        let value = f64::from(ch.life_result);
                        write.reading = match batch.schema.guid(section) {
                            Some(("HealthDamageSection", Some(id))) if id == actor => {
                                Reading::Body(actor, Change::Hp(value))
                            }
                            Some((
                                "OverhealDamageSection" | "DamageSection_Vampire_Q_BloodArmor",
                                Some(id),
                            )) if id == actor => Reading::Body(actor, Change::Overheal(value)),
                            Some(("AttachedDamageSection", Some(item))) => {
                                self.section(item, section);
                                write.item = item;
                                Reading::Life {
                                    body: Some(actor),
                                    value: Some(value),
                                }
                            }
                            _ => continue,
                        };
                        self.writes.push(write);
                    }
                    continue;
                }
                Ok(Value::Armor(update)) => {
                    let Some(section) = row.object_net_guid else {
                        continue;
                    };
                    self.section(actor, section);
                    write.reading = match update {
                        ArmorUpdate::ClearOwner => Reading::Owner(None),
                        ArmorUpdate::SetOwner { actor_net_guid, .. } => {
                            Reading::Owner(Some(*actor_net_guid))
                        }
                        ArmorUpdate::SetLife { life, alive: true } => Reading::Life {
                            body: None,
                            value: life.map(f64::from),
                        },
                        ArmorUpdate::SetLife { alive: false, .. } => Reading::Invalid,
                    };
                }
                Err(_)
                    if matches!(
                        w.route,
                        Route::ArmorSetOwner | Route::ArmorClearOwner | Route::ArmorSetLife
                    ) => {}
                _ => continue,
            }
            self.writes.push(write);
        }
    }

    pub fn finish(mut self, players: &Players, classes: &Classes, out: &mut Timeline) {
        self.writes.sort_by_key(|w| (w.t, w.ordinal));
        let mut book = Attachments::default();
        for w in self.writes {
            let Write {
                t,
                ordinal,
                item,
                reading,
                packet,
            } = w;
            let class = classes.armor(item, t, packet);
            let section = self.sections.get(&item).copied().flatten();
            match reading {
                Reading::Body(body, change) => {
                    if let Some(p) = players.body(body) {
                        out.state(t, ordinal, p, change);
                    }
                }
                Reading::Forget { body, replaced } => {
                    if let Some(p) = players.body(body) {
                        if replaced && book.slots.get(&p).is_some_and(|&(b, _)| b == body) {
                            book.slots.insert(p, (body, 0));
                        }
                        if book.worn.get(&p).is_some_and(|&(b, _)| b == body) {
                            book.wear(w, p, body, None, false, out);
                        }
                    }
                }
                Reading::Slot { body, empty } => {
                    if let Some(p) = players.body(body) {
                        if item != 0 {
                            for slot in book.slots.values_mut().filter(|v| v.1 == item) {
                                *slot = (0, 0);
                            }
                        }
                        book.slots.insert(p, (body, item));
                        book.wear(w, p, body, class, empty, out);
                    } else if item != 0 {
                        book.clear(w, out);
                    }
                }
                Reading::Owner(None) => book.clear(w, out),
                Reading::Owner(Some(body)) if section.is_some() && class.is_some() => {
                    // Restoring the owner can reuse an unchanged slot after a clear.
                    let player = players
                        .body(body)
                        .filter(|p| book.slots.get(p).is_none_or(|&slot| slot == (body, item)));
                    if let Some(p) = player {
                        book.wear(w, p, body, class, false, out);
                    } else if book.owners.contains_key(&item) {
                        book.clear(w, out);
                    }
                }
                Reading::Life { body, value } if class.is_some() && section.is_some() => {
                    book.life(w, body, value, out);
                }
                Reading::Pool(v) if class == Some("Plasma") && section.is_some() => {
                    book.pools.insert(item, v);
                    if let Some(&p) = book.owners.get(&item) {
                        out.state(t, ordinal, p, Change::RegenPool(v));
                    }
                }
                _ => {
                    count(&mut out.diagnostics, "invalidShield", 1);
                    book.clear(w, out);
                }
            }
        }
        if !book.pending.is_empty() {
            count(
                &mut out.diagnostics,
                "unplacedArmorLife",
                book.pending.len() as u64,
            );
        }
    }
}

#[derive(Default)]
struct Attachments {
    slots: BTreeMap<u32, (u32, u32)>,
    owners: BTreeMap<u32, u32>,
    worn: BTreeMap<u32, (u32, u32)>,
    pools: BTreeMap<u32, f64>,
    pending: BTreeMap<u32, (u32, f64)>,
    depleted: BTreeMap<u32, u32>,
}

impl Attachments {
    fn detach(&mut self, p: u32) -> bool {
        let Some((_, item)) = self.worn.remove(&p) else {
            return false;
        };
        self.owners.remove(&item);
        self.depleted.remove(&item);
        true
    }

    fn clear(&mut self, w: Write, out: &mut Timeline) {
        if let Some(&p) = self.owners.get(&w.item) {
            self.detach(p);
            out.state(w.t, w.ordinal, p, Change::ArmorType(None));
            out.state(w.t, w.ordinal, p, Change::Armor(None));
        }
        if self.pending.remove(&w.item).is_some() {
            count(&mut out.diagnostics, "unplacedArmorLife", 1);
        }
        self.pools.remove(&w.item);
    }

    fn wear(
        &mut self,
        w: Write,
        p: u32,
        body: u32,
        class: Option<&'static str>,
        empty: bool,
        out: &mut Timeline,
    ) {
        let Write {
            t, ordinal, item, ..
        } = w;
        if class.is_some() && self.worn.get(&p) == Some(&(body, item)) {
            return;
        }
        let prior = self.detach(p);
        if item == 0 && !prior && !empty {
            return;
        }
        let mut life = empty.then_some(0.);
        if class.is_some() {
            if self.owners.contains_key(&item) {
                self.clear(w, out);
            }
            self.owners.insert(item, p);
            self.worn.insert(p, (body, item));
            if let Some((at, value)) = self.pending.remove(&item) {
                if at == t {
                    life = Some(value);
                    if value == 0. {
                        self.depleted.insert(item, t);
                    }
                } else {
                    count(&mut out.diagnostics, "unplacedArmorLife", 1);
                }
            }
        } else if item != 0 {
            count(&mut out.diagnostics, "unlabelledArmor", 1);
        }
        out.state(t, ordinal, p, Change::ArmorType(class));
        out.state(t, ordinal, p, Change::Armor(life));
        if class == Some("Plasma") {
            if let Some(&v) = self.pools.get(&item) {
                out.state(t, ordinal, p, Change::RegenPool(v));
            }
        }
    }

    fn life(&mut self, w: Write, body: Option<u32>, value: Option<f64>, out: &mut Timeline) {
        let Write {
            t, ordinal, item, ..
        } = w;
        let Some(&p) = self.owners.get(&item) else {
            // A purchase can announce item life before the slot in the same tick.
            if let (None, Some(v)) = (body, value) {
                if self.pending.insert(item, (t, v)).is_none() {
                    return;
                }
            } else if body.is_none() {
                self.pending.remove(&item);
            }
            count(&mut out.diagnostics, "unplacedArmorLife", 1);
            return;
        };
        if body.is_some_and(|b| self.worn.get(&p) != Some(&(b, item))) {
            count(&mut out.diagnostics, "unplacedArmorLife", 1);
            return;
        }
        if value.is_none() {
            if self.depleted.get(&item) == Some(&t) {
                return;
            }
            count(&mut out.diagnostics, "unplacedArmorLife", 1);
        }
        if value == Some(0.) {
            self.depleted.insert(item, t);
        } else {
            self.depleted.remove(&item);
        }
        out.state(t, ordinal, p, Change::Armor(value));
    }
}

#[cfg(test)]
mod tests;
