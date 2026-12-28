//! Lifetimes of explicitly written TrackedRewards slots. No total paid,
//! balance change or inferred round boundary is derived from a reward word.

use std::collections::{BTreeMap, BTreeSet};

use super::MatchError;
use crate::FieldRecord;
use crate::gameplay::identity::checked_guid;
use crate::groups::{BOMB_PLAYER_STATE, OWNER_EXCLUSIVE_PLAYER_INFO};
use crate::wire::{Observation, RewardWrite, Route, RouteCounts, TrackedRewards, Value};

/// The main-stream parent row of a reward update. For a given actor,
/// timestamp ties are resolved by packet, then physical field order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub struct RewardPosition {
    pub time_ms: u32,
    pub packet_id: u32,
    pub parent_row_ordinal: u64,
}

/// Which observation ended a reward's life in its slot, if any.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum RewardEnd {
    /// Still present at the end of the stream.
    Open,
    /// A shorter array removed this index.
    Truncated(RewardPosition),
    /// A different reward name appeared at this index.
    Renamed(RewardPosition),
}

/// A slot from its first explicit write through the last write before a
/// rename, truncation or the end of the replay.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct RewardLife {
    pub info_net_guid: u32,
    /// Unique whole-replay PlayerState sharing a nonzero Owner with this
    /// info actor. Missing or ambiguous evidence yields no link.
    pub player_state_net_guid: Option<u32>,
    pub first: RewardPosition,
    pub last: RewardPosition,
    pub end: RewardEnd,
    /// Last observed values at this index. Omitted members survive a
    /// rename. Unknown members stay absent, even in a completed replay.
    pub values: RewardWrite,
}

/// Main-stream reward lifetimes, grouped by info actor in order of first
/// appearance. Closed lives precede the remaining open slots of each actor.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct RewardLedger {
    pub lives: Vec<RewardLife>,
    pub windows: u64,
    pub info_actors: u64,
    pub linked_actors: u64,
    verified: BTreeMap<u32, u32>,
    /// Resized away without any observation at the index.
    pub unobserved_slots_truncated: u64,
}

#[derive(Default)]
pub(super) struct Builder {
    info_owners: BTreeMap<u32, BTreeSet<u32>>,
    owner_states: BTreeMap<u32, BTreeSet<u32>>,
    windows: BTreeMap<u32, Vec<(RewardPosition, TrackedRewards)>>,
}

impl Builder {
    pub fn owner(&mut self, field: &FieldRecord) -> Result<(), MatchError> {
        let group = vrf_decode::canonical_group(&field.group_path);
        if !matches!(group, OWNER_EXCLUSIVE_PLAYER_INFO | BOMB_PLAYER_STATE) {
            return Ok(());
        }
        let actor = field.actor_net_guid;
        let error = MatchError::Field("Owner");
        if actor == 0
            || field.object_net_guid.is_some()
            || field.handle != 11
            || field.compatible_checksum != Some(1_022_089_157)
        {
            return Err(error);
        }
        let owner = checked_guid(field).map_err(|_| error)?;
        if owner == actor {
            return Err(error);
        }
        if owner == 0 {
            return Ok(());
        }
        if group == OWNER_EXCLUSIVE_PLAYER_INFO {
            self.info_owners.entry(actor).or_default().insert(owner);
        } else {
            self.owner_states.entry(owner).or_default().insert(actor);
        }
        Ok(())
    }

    pub fn observe(
        &mut self,
        fields: &[FieldRecord],
        values: &[Observation],
        first_row: u64,
    ) -> Result<(), MatchError> {
        for obs in values.iter().filter(|v| v.route == Route::TrackedRewards) {
            let (Some([field]), Ok(Value::TrackedRewards(delta))) =
                (obs.source(fields), &obs.value)
            else {
                return Err(MatchError::Rewards);
            };
            if field.actor_net_guid == 0
                || field.object_net_guid.is_some()
                || field.group_path.as_ref() != OWNER_EXCLUSIVE_PLAYER_INFO
                || field.field_name.as_deref() != Some("TrackedRewards")
            {
                return Err(MatchError::Rewards);
            }
            let position = RewardPosition {
                time_ms: field.time_ms,
                packet_id: field.packet_id,
                parent_row_ordinal: first_row + obs.fields.start as u64,
            };
            self.windows
                .entry(field.actor_net_guid)
                .or_default()
                .push((position, delta.clone()));
        }
        Ok(())
    }

    // Propagate competing claims even from actors without reward windows.
    // Collapse per controller first to avoid a many-to-many expansion.
    fn claims(&self) -> BTreeMap<u32, Option<u32>> {
        fn claim(table: &mut BTreeMap<u32, Option<u32>>, key: u32, info: Option<u32>) {
            let prior = table.entry(key).or_insert(info);
            if *prior != info {
                *prior = None;
            }
        }

        let mut controllers = BTreeMap::new();
        for (&info, owners) in &self.info_owners {
            for &owner in owners {
                claim(&mut controllers, owner, Some(info));
            }
        }
        let mut claims = BTreeMap::new();
        for (owner, info) in controllers {
            if let Some(states) = self.owner_states.get(&owner) {
                for &state in states {
                    claim(&mut claims, state, info);
                }
            }
        }
        claims
    }

    fn player(&self, info: u32) -> Option<(u32, bool)> {
        let mut joined = None;
        let mut complete = true;
        for owner in self.info_owners.get(&info)? {
            if let Some(states) = self.owner_states.get(owner) {
                let &candidate = states.first()?;
                if candidate == info
                    || states.len() != 1
                    || joined.is_some_and(|prior| prior != candidate)
                {
                    return None;
                }
                joined = Some(candidate);
            } else {
                complete = false;
            }
        }
        joined.map(|state| (state, complete))
    }

    pub fn finish(mut self, counts: &RouteCounts) -> Result<RewardLedger, MatchError> {
        let mut result = RewardLedger::default();
        let claims = self.claims();
        let mut actors: Vec<_> = std::mem::take(&mut self.windows).into_iter().collect();
        actors.sort_unstable_by_key(|(_, rows)| rows.first().map(|(at, _)| at.parent_row_ordinal));
        for (info, mut windows) in actors {
            let player = self.player(info).map(|(state, complete)| {
                if complete && claims.get(&state) == Some(&Some(info)) {
                    result.verified.insert(info, state);
                }
                state
            });
            result.info_actors += 1;
            result.linked_actors += u64::from(player.is_some());
            result.windows += windows.len() as u64;
            windows.sort_unstable_by_key(|(position, _)| *position);
            let mut slots = Vec::new();
            for (at, delta) in windows {
                result.apply(&mut slots, info, player, at, delta)?;
            }
            result.lives.extend(slots.into_iter().flatten());
        }
        if counts.observed != result.windows || counts.decoded != result.windows {
            return Err(MatchError::Incomplete);
        }
        Ok(result)
    }
}

impl RewardLedger {
    /// A stricter whole-replay link for an info actor with reward windows.
    /// Every nonzero owner must identify the same PlayerState and no other
    /// info actor may claim that state, even indirectly. The v1
    /// [shared-owner link](RewardLife::player_state_net_guid) stays available.
    #[must_use]
    pub fn verified_player_state(&self, info_net_guid: u32) -> Option<u32> {
        self.verified.get(&info_net_guid).copied()
    }

    /// Verified (info actor, PlayerState) pairs in info actor order.
    pub fn verified_links(&self) -> impl ExactSizeIterator<Item = (u32, u32)> + '_ {
        self.verified.iter().map(|(&info, &player)| (info, player))
    }

    fn apply(
        &mut self,
        slots: &mut Vec<Option<RewardLife>>,
        info: u32,
        player: Option<u32>,
        at: RewardPosition,
        delta: TrackedRewards,
    ) -> Result<(), MatchError> {
        let len = usize::from(delta.capacity);
        while slots.len() > len {
            if let Some(mut life) = slots.pop().flatten() {
                life.end = RewardEnd::Truncated(at);
                self.lives.push(life);
            } else {
                self.unobserved_slots_truncated += 1;
            }
        }
        slots.resize_with(len, || None);
        for values in delta.writes {
            let slot = slots
                .get_mut(usize::from(values.index))
                .ok_or(MatchError::Rewards)?;
            if let Some(life) = slot {
                if values.name.is_some() && values.name != life.values.name {
                    self.lives.push(RewardLife {
                        end: RewardEnd::Renamed(at),
                        ..life.clone()
                    });
                    life.first = at;
                }
                life.last = at;
                merge(&mut life.values, values);
            } else {
                *slot = Some(RewardLife {
                    info_net_guid: info,
                    player_state_net_guid: player,
                    first: at,
                    last: at,
                    end: RewardEnd::Open,
                    values,
                });
            }
        }
        Ok(())
    }
}

pub(in crate::gameplay) fn merge(old: &mut RewardWrite, new: RewardWrite) {
    for (word, next) in old.words.iter_mut().zip(new.words) {
        *word = next.or(*word);
    }
    old.name = new.name.or(old.name.take());
    old.localized_name = new.localized_name.or(old.localized_name.take());
    old.instances = new.instances.or(old.instances);
    old.grant_strategy = new.grant_strategy.or(old.grant_strategy);
    old.source = new.source.or(old.source);
}
