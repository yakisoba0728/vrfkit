use super::{Error, History, Lifetime, Position, Slot, Update, Values};
use crate::wire::{ActiveBlinds, BlindWrite};
use std::collections::BTreeSet;

impl Values {
    fn apply(old: Option<Self>, write: BlindWrite) -> Option<Self> {
        macro_rules! patched {
            ($($field:ident),+) => {
                Self { $($field: write.$field.or_else(|| old.map(|v| v.$field))?,)+ }
            };
        }
        Some(patched!(
            blind_id,
            source_id,
            effect_id,
            local,
            transient,
            initial_duration,
            start_net_movement_time,
            blind_config_net_guid,
            causing_actor_net_guid
        ))
    }

    pub(super) fn same_or_cleared(self, later: Self) -> bool {
        self == later
            || (later.causing_actor_net_guid == 0
                && Self {
                    causing_actor_net_guid: 0,
                    ..self
                } == later)
    }

    // Three measured replacements inherited the server ID members at
    // exactly the first 128 Hz movement tick at or past the old duration.
    fn handoff(self, next: Self, w: BlindWrite) -> bool {
        let elapsed =
            f64::from(next.start_net_movement_time) - f64::from(self.start_net_movement_time);
        w.blind_id.is_some()
            && w.effect_id.is_some()
            && w.start_net_movement_time.is_some()
            && w.causing_actor_net_guid.is_some()
            && w.initial_duration.is_some() == w.blind_config_net_guid.is_some()
            && w.source_id.is_none()
            && w.local.is_none()
            && w.transient.is_none()
            && self.effect_id != next.effect_id
            && next.causing_actor_net_guid != 0
            && self.causing_actor_net_guid != next.causing_actor_net_guid
            && elapsed * 128. == (f64::from(self.initial_duration) * 128.).ceil()
    }
}

#[derive(Default)]
pub(super) struct Component {
    previous: Option<usize>,
    seen: BTreeSet<u32>,
}

impl Component {
    pub fn apply(
        &mut self,
        history: &mut History,
        position: Position,
        delta: &ActiveBlinds,
        checkpoint: bool,
    ) -> Result<(), Error> {
        let previous = self.previous.map(|i| &history.updates[i]);
        if let Some(update) = previous {
            let old = update.position.source;
            let new = position.source;
            if checkpoint
                || old.time_ms > new.time_ms
                || old.packet_id > new.packet_id
                || update.position.field_row_ordinal >= position.field_row_ordinal
                || old.actor_net_guid != new.actor_net_guid
                || old.channel_index != new.channel_index
            {
                return Err(Error::Incomplete);
            }
        }
        let before = previous.map_or(&[][..], |u| u.slots.as_slice());
        let mut slots = Vec::<Slot>::with_capacity(delta.capacity.into());
        let mut writes = delta.writes.iter().peekable();
        for index in 0..delta.capacity {
            let patch = writes
                .next_if(|w| w.index == index)
                .copied()
                .unwrap_or_default();
            // Apply the positional delta before looking up the prior ID.
            let old = before.get(usize::from(index)).map(|s| s.values);
            let values = Values::apply(old, patch).ok_or(Error::Baseline)?;
            if slots.iter().any(|s| {
                s.values.blind_id == values.blind_id || s.values.effect_id == values.effect_id
            }) {
                return Err(Error::Baseline);
            }
            let prior = before.iter().find(|s| s.values.blind_id == values.blind_id);
            let (lifetime, previous_index) = if let Some(slot) = prior {
                if !slot.values.same_or_cleared(values) {
                    return Err(Error::Baseline);
                }
                let entry = &mut history.lifetimes[slot.lifetime];
                if slot.values.causing_actor_net_guid != values.causing_actor_net_guid {
                    entry.causer_clear = Some(position);
                }
                let last = entry.last_index;
                entry.moves += u64::from(last != index);
                entry.last_index = index;
                entry.last = position;
                (slot.lifetime, Some(last))
            } else {
                if !self.seen.insert(values.blind_id) {
                    return Err(Error::Baseline);
                }
                let inherited_from = match before {
                    _ if Values::apply(None, patch).is_some() => None,
                    [slot] if delta.capacity == 1 && slot.values.handoff(values, patch) => {
                        Some(slot.lifetime)
                    }
                    _ => return Err(Error::Baseline),
                };
                let i = history.lifetimes.len();
                history.lifetimes.push(Lifetime {
                    values,
                    causing_class: None,
                    first: position,
                    first_index: index,
                    inherited_from,
                    last: position,
                    last_index: index,
                    moves: 0,
                    causer_clear: None,
                    end: None,
                });
                (i, None)
            };
            slots.push(Slot {
                lifetime,
                previous_index,
                values,
            });
        }
        if writes.next().is_some() {
            return Err(Error::Baseline);
        }
        for slot in before {
            if !slots.iter().any(|s| s.lifetime == slot.lifetime) {
                history.lifetimes[slot.lifetime].end = Some(position);
            }
        }
        self.previous = Some(history.updates.len());
        history.updates.push(Update {
            position,
            slots,
            reported_longest: None,
        });
        Ok(())
    }
}
