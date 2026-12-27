//! A cast can move between positions in a replacement array. Match
//! positions by the resolved player and transmitted cast properties.

use super::{
    ArrayPresence, Cast, Change, Delta, Effect, Error, Frame, History, Result, Target,
    TargetChange, Update, Values, window::State,
};
use std::{collections::BTreeMap, ops::Range, sync::Arc};

#[derive(Default)]
pub(super) struct Active(BTreeMap<(u32, u32), usize>);

impl Active {
    pub fn previous(&mut self, next: &Update, history: &History) -> Result<Range<usize>> {
        let at = next.source;
        let key = (at.actor_net_guid, at.object_net_guid.ok_or(Error::Actor)?);
        let Some(i) = self.0.insert(key, history.updates.len()) else {
            return Ok(0..0);
        };
        let prior = &history.updates[i];
        if at.time_ms < prior.source.time_ms
            || at.packet_id < prior.source.packet_id
            || next.fields.start < prior.fields.end
        {
            return Err(Error::Incomplete);
        }
        Ok(prior.frames.clone())
    }
}

impl Values {
    fn same_cast(&self, other: &Self) -> bool {
        let state = |v: &Self| v.player.value.map(|p| p.player_state_net_guid);
        state(self) == state(other)
            && (state(self).is_none()
                || self.round.value == other.round.value
                    && self.slot.value == other.slot.value
                    && self.cast_time.value == other.cast_time.value
                    && self.location.value == other.location.value)
    }
}

impl History {
    pub(super) fn apply(&mut self, mut update: Update, values: Vec<State>, previous: Range<usize>) {
        let begin = self.frames.len();
        for (n, state) in values.iter().enumerate() {
            let item = &state.values;
            // The count is bounded by a one-group array index. Missing
            // players have ranks too, but cannot identify an earlier cast.
            let rank = values[n + 1..]
                .iter()
                .filter(|v| item.same_cast(&v.values))
                .count() as u8;
            let prior = previous.clone().find(|&i| {
                let frame = &self.frames[i];
                item.player.value.is_some()
                    && frame.rank_from_end == rank
                    && item.same_cast(&frame.values)
            });
            let index = self.frames.len();
            let cast = if let Some(i) = prior {
                let id = self.frames[i].cast;
                self.casts[id].last = index;
                id
            } else {
                self.casts.push(Cast {
                    first: index,
                    last: index,
                });
                self.casts.len() - 1
            };
            let old = prior.map(|i| (&self.frames[i], self.presence[i]));
            changes(index, old, state, &mut self.changes);
            self.presence.push(state.presence);
            self.frames.push(Frame {
                update: self.updates.len(),
                cast,
                position: n as u8,
                rank_from_end: rank,
                source: None,
                values: Arc::clone(item),
            });
        }
        update.frames = begin..self.frames.len();
        self.coverage.extra_zero_arrays +=
            update.shapes.iter().filter(|s| s.extra_zero).count() as u64;
        self.updates.push(update);
    }
}

// Visit equal keys together in first-occurrence order. Only a one-to-one
// match supplies a predecessor. All arrays here have bounded capacities.
fn pairs<T>(
    old: &[T],
    now: &[T],
    same: fn(&T, &T) -> bool,
    mut accept: impl FnMut(usize, &T, Option<usize>, bool),
) {
    for (i, item) in now.iter().enumerate() {
        if now[..i].iter().any(|v| same(v, item)) {
            continue;
        }
        let mut candidates = old.iter().enumerate().filter(|(_, v)| same(v, item));
        let prior = candidates.next().map(|(j, _)| j);
        let ambiguous = candidates.next().is_some() || now[i + 1..].iter().any(|v| same(v, item));
        for (j, other) in now
            .iter()
            .enumerate()
            .skip(i)
            .filter(|(_, v)| same(v, item))
        {
            accept(j, other, prior.filter(|_| !ambiguous), ambiguous);
        }
    }
}

fn targets_equal(a: &[Target], b: &[Target]) -> bool {
    let values = |v: &Target| (v.player_state.value, v.value.value);
    a.iter().map(values).eq(b.iter().map(values))
}

fn changes(
    frame: usize,
    prior: Option<(&Frame, ArrayPresence)>,
    current: &State,
    out: &mut Vec<Change>,
) {
    let (old, present) = prior.map_or((&[][..], ArrayPresence::default()), |(f, p)| {
        (f.values.effects.as_slice(), p)
    });
    let now = &current.values.effects;
    let same = |a: &Effect, b: &Effect| {
        a.statistic.value == b.statistic.value && a.label.value == b.label.value
    };
    pairs(old, now, same, |i, item, prev, ambiguous| {
        let prior = prev.map(|j| &old[j]);
        if prev.is_some_and(|j| {
            let p = &old[j];
            present.targets(j) == current.presence.targets(i)
                && p.value.value == item.value.value
                && p.time.value == item.time.value
                && targets_equal(&p.targets, &item.targets)
        }) {
            return;
        }
        let earlier = prior.map_or(&[][..], |p| p.targets.as_slice());
        let mut targets = Vec::with_capacity(item.targets.len());
        pairs(
            earlier,
            &item.targets,
            |a, b| a.player_state.value == b.player_state.value,
            |j, t, k, multiple| {
                targets.push(TargetChange {
                    index: j as u8,
                    previous_index: k.map(|n| n as u8),
                    delta: Delta {
                        previous: k.map(|n| earlier[n].value),
                        current: t.value,
                        ambiguous: ambiguous || multiple,
                    },
                    healing: None,
                });
            },
        );
        out.push(Change {
            frame,
            effect: i as u8,
            previous_effect: prev.map(|j| j as u8),
            delta: Delta {
                previous: prior.map(|p| p.value),
                current: item.value,
                ambiguous,
            },
            targets,
        });
    });
}
