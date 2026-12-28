//! Compare saved components with the last main update through the frame.

use super::{ArrayPresence, Frame, History, SavedFrame, Snapshot, Values, casts::targets_equal};

/// One comparison per saved array, including an empty array.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct SavedComparison {
    /// Index in [`Snapshot::updates`].
    pub saved: usize,
    /// Index in [`History::updates`], if any predecessor exists.
    pub main: Option<usize>,
    pub main_capacity: Option<usize>,
    pub saved_capacity: usize,
    /// Zero-based slot order, up to the larger of the two capacities.
    pub positions: Vec<PositionMatch>,
    /// Equal ordinal from the end among duplicate identities. Absent when
    /// the properties differ or an unresolved account could alter the rank.
    pub rank_agreement: Vec<Option<bool>>,
}

impl SavedComparison {
    /// Compare identity only for equal capacities and a resolved duplicate
    /// rank. Position-level value differences remain available separately.
    #[must_use]
    pub fn identity_agrees(&self, slot: usize) -> Option<bool> {
        if self.main_capacity? != self.saved_capacity {
            return None;
        }
        match self.positions.get(slot)? {
            PositionMatch::DifferentCast => Some(false),
            PositionMatch::Equal | PositionMatch::Changed(_) => *self.rank_agreement.get(slot)?,
            _ => None,
        }
    }
}

/// The two positions belong to different populations. Even equal identities
/// cannot distinguish duplicate casts outside this position comparison.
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

/// Differences between two positions with matching cast identities. Row
/// ordinals, inventory and attribution evidence belong to their own streams.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Differences {
    pub round_phase: bool,
    pub destroyed: bool,
    pub location_presence: bool,
    pub locations: bool,
    pub effect_presence: bool,
    pub target_presence: bool,
    /// Includes labels, numeric values, times and ordered targets.
    pub effects: bool,
}

impl History {
    /// Compare every saved update in order. Use a snapshot from the same
    /// recording. Matching indices or NetGUIDs cannot authenticate its source.
    pub fn compare_snapshot<'a>(
        &'a self,
        snapshot: &'a Snapshot,
    ) -> impl ExactSizeIterator<Item = SavedComparison> + 'a {
        snapshot
            .updates()
            .iter()
            .enumerate()
            .map(|(saved, update)| {
                let observation = &update.observed;
                let at = observation.source;
                let main = at
                    .object_net_guid
                    .and_then(|obj| self.update_at(at.actor_net_guid, obj, at.time_ms));
                let before = main.map_or(0..0, |i| self.updates[i].frames.clone());
                let after = &observation.frames;
                let (positions, rank_agreement) = (0..before.len().max(after.len()))
                    .map(|slot| {
                        if slot >= before.len() {
                            return (PositionMatch::MissingMain, None);
                        }
                        if slot >= after.len() {
                            return (PositionMatch::MissingSaved, None);
                        }
                        let i = before.start + slot;
                        let j = after.start + slot;
                        let a = &self.frames[i];
                        let b = &snapshot.frames()[j];
                        let (Some(player), Some(saved_player)) = (a.values.player.value, b.player)
                        else {
                            return (PositionMatch::UnresolvedPlayer, None);
                        };
                        let state = player.player_state_net_guid;
                        if state != saved_player.player_state_net_guid
                            || !a.values.same_properties(&b.values)
                        {
                            return (PositionMatch::DifferentCast, None);
                        }
                        (
                            compare(&a.values, self.presence[i], &b.values, snapshot.presence[j]),
                            same_rank(
                                &self.frames[i..before.end],
                                &snapshot.frames()[j + 1..after.end],
                                state,
                            ),
                        )
                    })
                    .unzip();
                SavedComparison {
                    saved,
                    main,
                    main_capacity: main.map(|_| before.len()),
                    saved_capacity: after.len(),
                    positions,
                    rank_agreement,
                }
            })
    }
}

fn same_rank(main: &[Frame], saved_tail: &[SavedFrame], state: u32) -> Option<bool> {
    let (first, tail) = main.split_first()?;
    let same = |v: &Values| v.same_properties(&first.values);
    if tail
        .iter()
        .any(|f| f.values.player.value.is_none() && same(&f.values))
    {
        return None;
    }
    let rank = saved_tail
        .iter()
        .filter(|f| same(&f.values))
        .map(|f| Some(usize::from(f.player?.player_state_net_guid == state)))
        .sum::<Option<usize>>()?;
    Some(rank == usize::from(first.rank_from_end))
}

fn compare(a: &Values, p: ArrayPresence, b: &Values, q: ArrayPresence) -> PositionMatch {
    let differences = Differences {
        round_phase: a.round_phase.value != b.round_phase.value,
        destroyed: a.destroyed.value != b.destroyed.value,
        location_presence: p.locations != q.locations,
        locations: a
            .locations
            .iter()
            .map(|v| v.value)
            .ne(b.locations.iter().map(|v| v.value)),
        effect_presence: p.effects != q.effects,
        target_presence: p.targets != q.targets,
        effects: a.effects.len() != b.effects.len()
            || a.effects.iter().zip(&b.effects).any(|(x, y)| {
                x.statistic.value != y.statistic.value
                    || x.label.value != y.label.value
                    || x.time.value != y.time.value
                    || x.value.value != y.value.value
                    || !targets_equal(&x.targets, &y.targets)
            }),
    };
    if differences == Differences::default() {
        PositionMatch::Equal
    } else {
        PositionMatch::Changed(differences)
    }
}
