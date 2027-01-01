#![forbid(unsafe_code)]

//! Sparse writes merge by array index. Lifetimes follow the blind ID so
//! a moved slot cannot restart or rewrite an existing blind.
use super::{Error, History, Lifetime, Position, Slot, Update, Values};
use vrf_decode::wire::{ActiveBlinds, BlindWrite};
use vrf_records::FxHashSet;

impl Values {
    fn merge(self_: Option<Self>, patch: BlindWrite) -> Option<Self> {
        macro_rules! field {
            ($name:ident) => {
                patch.$name.or_else(|| self_.map(|old| old.$name))?
            };
        }
        Some(Self {
            blind_id: field!(blind_id),
            source_id: field!(source_id),
            effect_id: field!(effect_id),
            local: field!(local),
            transient: field!(transient),
            initial_duration: field!(initial_duration),
            start_net_movement_time: field!(start_net_movement_time),
            blind_config_net_guid: field!(blind_config_net_guid),
            causing_actor_net_guid: field!(causing_actor_net_guid),
        })
    }

    pub(super) fn agrees(self, other: Self) -> bool {
        self == other
            || Self {
                causing_actor_net_guid: 0,
                ..self
            } == other
    }

    /// Return true when the inherited configuration and both causers
    /// require independent corroboration at the one-slot boundary.
    fn replacement(self, next: Self, patch: BlindWrite) -> Result<bool, Error> {
        if next.effect_id == self.effect_id {
            return Err(Error::Baseline);
        }
        let ticks = f64::from(self.initial_duration) * 128.0;
        let elapsed = (f64::from(next.start_net_movement_time)
            - f64::from(self.start_net_movement_time))
            * 128.0;
        if patch.blind_id.is_some()
            && patch.effect_id.is_some()
            && patch.start_net_movement_time.is_some()
            && patch.causing_actor_net_guid.is_some()
            && patch.initial_duration.is_some() == patch.blind_config_net_guid.is_some()
            && patch.source_id.is_none()
            && patch.local.is_none()
            && patch.transient.is_none()
            && next.causing_actor_net_guid != 0
            && next.causing_actor_net_guid != self.causing_actor_net_guid
            && elapsed == ticks.ceil()
        {
            return Ok(false);
        }
        // A second projectile can replace an integral-duration flash on
        // the first tick strictly after expiry, inheriting its duration.
        if patch.handles().eq([3, 4, 9, 11])
            && self.causing_actor_net_guid != 0
            && next.causing_actor_net_guid != 0
            && next.causing_actor_net_guid != self.causing_actor_net_guid
            && ticks.fract() == 0.0
            && elapsed == ticks + 1.0
        {
            return Ok(true);
        }
        // A same-source refresh can change duration in either direction.
        if patch.handles().eq([3, 4, 8, 9])
            && self.causing_actor_net_guid != 0
            && next.initial_duration != self.initial_duration
            && elapsed > 0.0
            && elapsed == ticks.floor()
            && ticks.fract() != 0.0
        {
            return Ok(true);
        }
        Err(Error::Baseline)
    }
}

impl Lifetime {
    fn start(values: Values, position: Position, index: u8, inherited_from: Option<usize>) -> Self {
        Self {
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
        }
    }
    fn retain(
        &mut self,
        position: Position,
        index: u8,
        old: Values,
        next: Values,
    ) -> Result<u8, Error> {
        if !old.agrees(next) {
            return Err(Error::Baseline);
        }
        if old.causing_actor_net_guid != next.causing_actor_net_guid {
            self.causer_clear = Some(position);
        }
        self.last = position;
        self.moves += u64::from(index != self.last_index);
        Ok(std::mem::replace(&mut self.last_index, index))
    }
}

#[derive(Default)]
pub(super) struct Component {
    previous: Option<usize>,
    seen: FxHashSet<u32>,
}

impl Component {
    pub fn apply(
        &mut self,
        history: &mut History,
        position: Position,
        delta: &ActiveBlinds,
        checkpoint: bool,
    ) -> Result<Option<u32>, Error> {
        let before = if let Some(i) = self.previous {
            let prev = &history.updates[i];
            let a = prev.position.source;
            let b = position.source;
            if checkpoint
                || !prev.position.precedes(position)
                || (a.actor_net_guid, a.channel_index) != (b.actor_net_guid, b.channel_index)
            {
                return Err(Error::Incomplete);
            }
            prev.slots.as_slice()
        } else {
            &[]
        };
        let mut refresh = None;
        let mut writes = delta.writes.iter().copied().peekable();
        let mut slots = Vec::<Slot>::with_capacity(usize::from(delta.capacity));
        for index in 0..delta.capacity {
            let patch = writes.next_if(|w| w.index == index).unwrap_or_default();
            let old = before.get(usize::from(index)).map(|s| s.values);
            let values = Values::merge(old, patch).ok_or(Error::Baseline)?;
            if slots.iter().any(|s| {
                s.values.blind_id == values.blind_id || s.values.effect_id == values.effect_id
            }) {
                return Err(Error::Baseline);
            }
            if let Some(slot) = before.iter().find(|s| s.values.blind_id == values.blind_id) {
                let prior = history.lifetimes[slot.lifetime].retain(
                    position,
                    index,
                    slot.values,
                    values,
                )?;
                slots.push(Slot {
                    values,
                    lifetime: slot.lifetime,
                    previous_index: Some(prior),
                });
                continue;
            }
            if !self.seen.insert(values.blind_id) {
                return Err(Error::Baseline);
            }
            let parent = if Values::merge(None, patch).is_some() {
                None
            } else {
                let [slot] = before else {
                    return Err(Error::Baseline);
                };
                if delta.capacity != 1 {
                    return Err(Error::Baseline);
                }
                if slot.values.replacement(values, patch)? {
                    refresh = Some(values.blind_config_net_guid);
                }
                Some(slot.lifetime)
            };
            slots.push(Slot {
                lifetime: history.lifetimes.len(),
                previous_index: None,
                values,
            });
            history
                .lifetimes
                .push(Lifetime::start(values, position, index, parent));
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
        Ok(refresh)
    }
}
