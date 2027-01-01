#![forbid(unsafe_code)]

//! Compare independent checkpoint snapshots with the last main update at
//! the same time. Changes to provenance alone do not change a value.
use super::{ArrayPresence, Frame, History, SavedFrame, Snapshot, Values, casts::targets_equal};

#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct SavedComparison {
    pub saved: usize,
    pub main: Option<usize>,
    pub main_capacity: Option<usize>,
    pub saved_capacity: usize,
    pub positions: Vec<PositionMatch>,
    pub rank_agreement: Vec<Option<bool>>,
}
impl SavedComparison {
    pub fn identity_agrees(&self, slot: usize) -> Option<bool> {
        if self.main_capacity? != self.saved_capacity {
            return None;
        }
        match self.positions.get(slot)? {
            PositionMatch::DifferentCast => Some(false),
            PositionMatch::Changed(_) | PositionMatch::Equal => {
                self.rank_agreement.get(slot).copied().flatten()
            }
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum PositionMatch {
    MissingMain,
    MissingSaved,
    UnresolvedPlayer,
    DifferentCast,
    Equal,
    Changed(Differences),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Differences {
    pub round_phase: bool,
    pub destroyed: bool,
    pub location_presence: bool,
    pub locations: bool,
    pub effect_presence: bool,
    pub target_presence: bool,
    pub effects: bool,
}

fn compare(a: &Values, b: &Values, old: ArrayPresence, now: ArrayPresence) -> PositionMatch {
    let same_effects = a.effects.len() == b.effects.len()
        && a.effects.iter().zip(&b.effects).all(|(x, y)| {
            x.statistic.value == y.statistic.value
                && x.label.value == y.label.value
                && x.time.value == y.time.value
                && x.value.value == y.value.value
                && targets_equal(&x.targets, &y.targets)
        });
    let delta = Differences {
        round_phase: a.round_phase.value != b.round_phase.value,
        destroyed: a.destroyed.value != b.destroyed.value,
        location_presence: old.locations != now.locations,
        locations: a
            .locations
            .iter()
            .map(|w| w.value)
            .ne(b.locations.iter().map(|w| w.value)),
        effect_presence: old.effects != now.effects,
        target_presence: old.targets != now.targets,
        effects: !same_effects,
    };
    if delta == Differences::default() {
        PositionMatch::Equal
    } else {
        PositionMatch::Changed(delta)
    }
}

fn rank(main: &[Frame], saved: &[SavedFrame], state: u32) -> Option<bool> {
    let (current, remaining) = main.split_first()?;
    if remaining
        .iter()
        .any(|f| f.values.player.value.is_none() && current.values.same_properties(&f.values))
    {
        return None;
    }
    let mut n = 0;
    for frame in saved {
        if current.values.same_properties(&frame.values)
            && frame.player?.player_state_net_guid == state
        {
            n += 1
        }
    }
    Some(n == current.rank_from_end)
}

impl History {
    pub fn compare_snapshot<'a>(
        &'a self,
        snapshot: &'a Snapshot,
    ) -> impl ExactSizeIterator<Item = SavedComparison> + 'a {
        snapshot
            .updates()
            .iter()
            .enumerate()
            .map(move |(saved, row)| {
                let at = row.observed.source;
                let main = at
                    .object_net_guid
                    .and_then(|obj| self.update_at(at.actor_net_guid, obj, at.time_ms));
                let a = main.map_or(0..0, |i| self.updates[i].frames.clone());
                let b = &row.observed.frames;
                let mut positions = Vec::new();
                let mut rank_agreement = Vec::new();
                for slot in 0..a.len().max(b.len()) {
                    let mut agreed = None;
                    let result = if slot >= a.len() {
                        PositionMatch::MissingMain
                    } else if slot >= b.len() {
                        PositionMatch::MissingSaved
                    } else {
                        let i = a.start + slot;
                        let j = b.start + slot;
                        let x = &self.frames[i].values;
                        let y = &snapshot.frames()[j];
                        match (x.player.value, y.player) {
                            (Some(p), Some(q))
                                if p.player_state_net_guid == q.player_state_net_guid
                                    && x.same_properties(&y.values) =>
                            {
                                agreed = rank(
                                    &self.frames[i..a.end],
                                    &snapshot.frames()[j + 1..b.end],
                                    p.player_state_net_guid,
                                );
                                compare(x, &y.values, self.presence[i], snapshot.presence[j])
                            }
                            (Some(_), Some(_)) => PositionMatch::DifferentCast,
                            _ => PositionMatch::UnresolvedPlayer,
                        }
                    };
                    positions.push(result);
                    rank_agreement.push(agreed);
                }
                SavedComparison {
                    saved,
                    main,
                    main_capacity: main.map(|_| a.len()),
                    saved_capacity: b.len(),
                    positions,
                    rank_agreement,
                }
            })
    }
}
