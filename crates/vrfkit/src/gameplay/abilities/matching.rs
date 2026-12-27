//! Compare saved components with the last main update through the frame.

use super::{ArrayPresence, History, Snapshot, Values, casts::targets_equal};

/// One comparison per saved array, including an empty array.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct SavedComparison {
    /// Index in [`Snapshot::updates`].
    pub saved: usize,
    /// Index in [`History::updates`], if any predecessor exists.
    pub main: Option<usize>,
    /// Zero-based slot order, up to the larger of the two capacities.
    pub positions: Vec<PositionMatch>,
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
                let positions = (0..before.len().max(after.len()))
                    .map(|slot| {
                        if slot >= before.len() {
                            return PositionMatch::MissingMain;
                        }
                        if slot >= after.len() {
                            return PositionMatch::MissingSaved;
                        }
                        let i = before.start + slot;
                        let j = after.start + slot;
                        let a = &self.frames[i].values;
                        let b = &snapshot.frames()[j];
                        let (Some(player), Some(saved_player)) = (a.player.value, b.player) else {
                            return PositionMatch::UnresolvedPlayer;
                        };
                        if player.player_state_net_guid != saved_player.player_state_net_guid
                            || !a.same_properties(&b.values)
                        {
                            return PositionMatch::DifferentCast;
                        }
                        compare(a, self.presence[i], &b.values, snapshot.presence[j])
                    })
                    .collect();
                SavedComparison {
                    saved,
                    main,
                    positions,
                }
            })
    }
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
