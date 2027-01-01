#![forbid(unsafe_code)]

//! Unique packet-local confirmations and time-local loop references.
use super::super::{
    Reading,
    capture::{CLOUD_ITEM, GRENADE, SCREEN_ITEM},
};
use super::{Actors, Field, History, LoopKind, Position, Role, Transition, Value};
use std::collections::BTreeMap;

type Packet = (u32, u32, u32);
type At = (u32, u32);
type Unique<K, V> = BTreeMap<K, Option<V>>;
fn add<K: Ord, V>(map: &mut Unique<K, V>, key: K, value: Option<V>) {
    map.entry(key).and_modify(|v| *v = None).or_insert(value);
}
fn packet(at: Position) -> Packet {
    let point = at.source;
    (point.actor_net_guid, point.time_ms, point.packet_id)
}
#[derive(Default)]
pub(super) struct Witnesses {
    owners: BTreeMap<u32, Vec<(Position, Option<u32>)>>,
    states: Unique<At, (Position, Value)>,
    screens: Unique<Packet, ()>,
    components: Unique<Packet, Reading>,
    cues: Unique<(At, bool), (usize, Position)>,
    clouds: Unique<u32, usize>,
}
impl Witnesses {
    pub fn read(history: &History) -> Self {
        let mut result = Self::default();
        for &reading in &history.readings {
            let at = reading.at;
            let source = at.source;
            let id = source.actor_net_guid;
            match (reading.field, reading.value) {
                (Field::Owner, Value::Owner(id2)) => {
                    result.owners.entry(id).or_default().push((at, Some(id2)))
                }
                (Field::CurrentState, value) => {
                    add(&mut result.states, (id, source.time_ms), Some((at, value)))
                }
                (Field::WallActivated, _) => add(&mut result.screens, packet(at), Some(())),
                (Field::IsActivated, _) => add(&mut result.components, packet(at), Some(reading)),
                _ => {}
            }
        }
        for error in &history.refused {
            let at = error.first;
            let id = at.source.actor_net_guid;
            match error.field {
                Field::Owner => result.owners.entry(id).or_default().push((at, None)),
                Field::CurrentState => add(&mut result.states, (id, at.source.time_ms), None),
                _ => {}
            }
        }
        for writes in result.owners.values_mut() {
            writes.sort_by_key(|(p, _)| p.field_row_ordinal);
        }
        for (i, event) in history.loops.iter().enumerate() {
            let at = event.anchor.first;
            let actor = at.source.actor_net_guid;
            match event.kind {
                LoopKind::StealthArmed => {
                    add(
                        &mut result.cues,
                        ((actor, at.source.time_ms), true),
                        Some((i, at)),
                    );
                    if let Some(stop) = event.stop {
                        add(
                            &mut result.cues,
                            ((actor, stop.at.source.time_ms), false),
                            Some((i, stop.at)),
                        );
                    }
                }
                LoopKind::PoisonCloud => add(&mut result.clouds, actor, Some(i)),
                _ => {}
            }
        }
        result
    }
    pub fn pair(&self, r: &Reading) -> Option<Position> {
        let key = packet(r.at);
        self.screens.get(&key)?.as_ref()?;
        let other = self.components.get(&key)?.as_ref()?;
        (r.value == other.value && r.at.precedes(other.at)).then_some(other.at)
    }
    pub fn primary(&self, actors: &Actors, change: Transition) -> Option<Position> {
        let via: &[&str] = match change.role {
            Role::Screen => &[SCREEN_ITEM],
            Role::Cloud => &[GRENADE, CLOUD_ITEM],
            _ => return None,
        };
        let at = change.at;
        let mut id = at.source.actor_net_guid;
        for &class in via {
            id = self
                .owners
                .get(&id)?
                .iter()
                .rev()
                .find(|(p, _)| p.precedes(at))?
                .1?;
            let actor = actors.get(id)?;
            if !actor.active(at.source) || actor.class.as_ref() != class {
                return None;
            }
        }
        let (p, value) = (*self.states.get(&(id, at.source.time_ms))?)?;
        let expected = if change.on {
            Value::DelayBeforeFuelDrain
        } else {
            Value::DeactivateCooldown
        };
        (value == expected).then_some(p)
    }
    pub fn cue(&self, at: Position, on: bool) -> Option<usize> {
        let key = ((at.source.actor_net_guid, at.source.time_ms), on);
        let (i, pos) = (*self.cues.get(&key)?)?;
        pos.precedes(at).then_some(i)
    }
    pub fn destroy(&self, at: Position, h: &History) -> Option<usize> {
        let index = (*self.clouds.get(&at.source.actor_net_guid)?)?;
        let event = &h.loops[index];
        let stop = event.stop?.at;
        (event.anchor.first.precedes(at)
            && at.precedes(stop)
            && stop.source.time_ms == at.source.time_ms)
            .then_some(index)
    }
}
