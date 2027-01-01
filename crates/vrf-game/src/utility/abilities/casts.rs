#![forbid(unsafe_code)]

//! Preserve duplicate casts by their rank counted from the array tail.
//! Repeated effect or target keys have no unique preceding write.
use super::{
    ArrayPresence, Cast, Change, Delta, Effect, Error, Frame, History, Result, Target,
    TargetChange, Update, Values, window::State,
};
use std::ops::Range;

impl Values {
    pub(super) fn same_properties(&self, right: &Self) -> bool {
        (
            self.round.value,
            self.slot.value,
            self.cast_time.value,
            self.location.value,
        ) == (
            right.round.value,
            right.slot.value,
            right.cast_time.value,
            right.location.value,
        )
    }
    fn same_cast(&self, right: &Self) -> bool {
        match (self.player.value, right.player.value) {
            (None, None) => true,
            (Some(p), Some(q)) => {
                p.player_state_net_guid == q.player_state_net_guid && self.same_properties(right)
            }
            _ => false,
        }
    }
}

impl History {
    pub fn update_at(&self, actor: u32, component: u32, time_ms: u32) -> Option<usize> {
        let list = self.components.get(&(actor, component))?;
        let n = list.partition_point(|&i| self.updates[i].source.time_ms <= time_ms);
        list[..n].last().copied()
    }
    pub(super) fn previous(&self, next: &Update) -> Result<Range<usize>> {
        let at = next.source;
        let pair = (at.actor_net_guid, at.object_net_guid.ok_or(Error::Actor)?);
        let Some(&i) = self.components.get(&pair).and_then(|v| v.last()) else {
            return Ok(0..0);
        };
        let old = &self.updates[i];
        if old.source.time_ms > at.time_ms
            || old.source.packet_id > at.packet_id
            || old.fields.end > next.fields.start
        {
            return Err(Error::Incomplete);
        }
        Ok(old.frames.clone())
    }

    pub(super) fn apply(&mut self, mut update: Update, states: Vec<State>, previous: Range<usize>) {
        let start = self.frames.len();
        let key = (
            update.source.actor_net_guid,
            update.source.object_net_guid.expect("validated component"),
        );
        let index = self.updates.len();
        self.components.entry(key).or_default().push(index);
        for (position, state) in states.iter().enumerate() {
            let matches = |v: &Values| state.values.same_cast(v);
            let rank_from_end = states[position + 1..]
                .iter()
                .filter(|v| matches(&v.values))
                .count() as u8;
            let prior = state.values.player.value.and_then(|_| {
                previous.clone().find(|&i| {
                    let f = &self.frames[i];
                    f.rank_from_end == rank_from_end && matches(&f.values)
                })
            });
            let frame = self.frames.len();
            let cast = match prior {
                Some(i) => {
                    let id = self.frames[i].cast;
                    self.casts[id].last = frame;
                    id
                }
                None => {
                    self.casts.push(Cast {
                        first: frame,
                        last: frame,
                    });
                    self.casts.len() - 1
                }
            };
            let (effects, presence) = prior.map_or((&[][..], ArrayPresence::default()), |i| {
                (self.frames[i].values.effects.as_slice(), self.presence[i])
            });
            track_changes(&mut self.changes, frame, effects, presence, state);
            self.frames.push(Frame {
                update: index,
                cast,
                position: position as u8,
                rank_from_end,
                source: None,
                values: state.values.clone(),
            });
            self.presence.push(state.presence);
        }
        update.frames = start..self.frames.len();
        self.coverage.extra_zero_arrays +=
            update.shapes.iter().filter(|s| s.extra_zero).count() as u64;
        self.updates.push(update);
    }
}

/// Groups and their members are both yielded in first appearance order.
/// Each array contains at most five elements.
fn pair<T>(
    old: &[T],
    now: &[T],
    same: impl Fn(&T, &T) -> bool,
    mut visit: impl FnMut(usize, Option<usize>, bool),
) {
    let mut seen = 0u8;
    for (i, key) in now.iter().enumerate() {
        if seen & (1 << i) != 0 {
            continue;
        }
        let mut prior = old.iter().enumerate().filter(|(_, a)| same(key, a));
        let first = prior.next().map(|(j, _)| j);
        let ambiguous = prior.next().is_some() || now[i + 1..].iter().any(|a| same(key, a));
        for (j, value) in now.iter().enumerate().skip(i) {
            if same(value, key) {
                seen |= 1 << j;
                visit(j, if ambiguous { None } else { first }, ambiguous);
            }
        }
    }
}

pub(super) fn targets_equal(a: &[Target], b: &[Target]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|(x, y)| {
            x.player_state.value == y.player_state.value && x.value.value == y.value.value
        })
}

fn target_changes(old: &[Target], now: &[Target], conflict: bool) -> Vec<TargetChange> {
    let mut list = Vec::with_capacity(now.len());
    pair(
        old,
        now,
        |a, b| a.player_state.value == b.player_state.value,
        |i, prior, multiple| {
            let delta = Delta {
                current: now[i].value,
                previous: prior.map(|p| old[p].value),
                ambiguous: conflict || multiple,
            };
            list.push(TargetChange {
                index: i as u8,
                previous_index: prior.map(|p| p as u8),
                delta,
                healing: None,
            });
        },
    );
    list
}

fn track_changes(
    out: &mut Vec<Change>,
    frame: usize,
    old: &[Effect],
    before: ArrayPresence,
    next: &State,
) {
    let now = &next.values.effects;
    pair(
        old,
        now,
        |a, b| a.label.value == b.label.value && a.statistic.value == b.statistic.value,
        |i, prev, ambiguous| {
            let item = &now[i];
            if let Some(j) = prev {
                let prior = &old[j];
                if before.targets(j) == next.presence.targets(i)
                    && item.time.value == prior.time.value
                    && item.value.value == prior.value.value
                    && targets_equal(&item.targets, &prior.targets)
                {
                    return;
                }
            }
            let targets = target_changes(
                prev.map_or(&[][..], |j| &old[j].targets),
                &item.targets,
                ambiguous,
            );
            let delta = Delta {
                previous: prev.map(|j| old[j].value),
                current: item.value,
                ambiguous,
            };
            out.push(Change {
                frame,
                effect: i as u8,
                previous_effect: prev.map(|j| j as u8),
                delta,
                targets,
            });
        },
    );
}
