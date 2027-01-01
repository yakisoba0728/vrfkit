#![forbid(unsafe_code)]

//! Sparse reward slots are scoped to a single information actor. A rename
//! ends one life but retains values omitted from the replacement write.
use crate::{MatchError, groups, identity::checked_guid};
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
};
use vrf_decode::{Observation, Route, RouteCounts, Value, replicated::RewardWrite};
use vrf_records::FieldRecord;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub struct RewardPosition {
    pub time_ms: u32,
    pub packet_id: u32,
    pub parent_row_ordinal: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum RewardEnd {
    Open,
    Truncated(RewardPosition),
    Renamed(RewardPosition),
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct RewardLife {
    pub info_net_guid: u32,
    pub player_state_net_guid: Option<u32>,
    pub first: RewardPosition,
    pub last: RewardPosition,
    pub end: RewardEnd,
    pub values: RewardWrite,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct RewardLedger {
    pub lives: Vec<RewardLife>,
    pub windows: u64,
    pub info_actors: u64,
    pub linked_actors: u64,
    pub unobserved_slots_truncated: u64,
    verified: BTreeMap<u32, u32>,
}

impl RewardLedger {
    pub fn verified_player_state(&self, info_net_guid: u32) -> Option<u32> {
        self.verified.get(&info_net_guid).copied()
    }
    pub fn verified_links(&self) -> impl ExactSizeIterator<Item = (u32, u32)> + '_ {
        self.verified.iter().map(|(&actor, &state)| (actor, state))
    }

    fn fold(
        &mut self,
        info: u32,
        player: Option<u32>,
        mut windows: Vec<Window>,
        writes: &mut [RewardWrite],
    ) -> Result<(), MatchError> {
        self.info_actors += 1;
        self.linked_actors += u64::from(player.is_some());
        self.windows += windows.len() as u64;
        windows.sort_unstable_by_key(|window| window.at);
        let mut slots: Vec<Option<RewardLife>> = Vec::new();
        for Window {
            at,
            capacity,
            edits,
        } in windows
        {
            let capacity = usize::from(capacity);
            if capacity < slots.len() {
                for slot in slots.drain(capacity..).rev() {
                    if let Some(mut life) = slot {
                        life.end = RewardEnd::Truncated(at);
                        self.lives.push(life);
                    } else {
                        self.unobserved_slots_truncated += 1;
                    }
                }
            }
            slots.resize_with(capacity, || None);
            for write in &mut writes[edits] {
                let edit = std::mem::take(write);
                let slot = slots
                    .get_mut(usize::from(edit.index))
                    .ok_or(MatchError::Rewards)?;
                match slot {
                    None => {
                        *slot = Some(RewardLife {
                            info_net_guid: info,
                            player_state_net_guid: player,
                            first: at,
                            last: at,
                            end: RewardEnd::Open,
                            values: edit,
                        })
                    }
                    Some(life) => {
                        if edit.name.is_some() && edit.name != life.values.name {
                            // The new name replaces the old one. Only retain a
                            // second text tree when the edit inherits it.
                            let values = RewardWrite {
                                name: life.values.name.take(),
                                localized_name: if edit.localized_name.is_some() {
                                    life.values.localized_name.take()
                                } else {
                                    life.values.localized_name.clone()
                                },
                                ..life.values
                            };
                            self.lives.push(RewardLife {
                                end: RewardEnd::Renamed(at),
                                values,
                                ..*life
                            });
                            life.first = at;
                        }
                        life.last = at;
                        merge(&mut life.values, edit);
                    }
                }
            }
        }
        self.lives.extend(slots.into_iter().flatten());
        Ok(())
    }
}

pub(crate) fn merge(slot: &mut RewardWrite, edit: RewardWrite) {
    for (i, word) in edit.words.into_iter().enumerate() {
        if word.is_some() {
            slot.words[i] = word;
        }
    }
    if edit.name.is_some() {
        slot.name = edit.name;
    }
    if edit.localized_name.is_some() {
        slot.localized_name = edit.localized_name;
    }
    if edit.instances.is_some() {
        slot.instances = edit.instances;
    }
    if edit.grant_strategy.is_some() {
        slot.grant_strategy = edit.grant_strategy;
    }
    if edit.source.is_some() {
        slot.source = edit.source;
    }
}

// The borrowed observations expire after each packet. Keep one contiguous
// copy of the edits and sort only their windows. Each range is consumed once.
struct Window {
    at: RewardPosition,
    capacity: u8,
    edits: Range<usize>,
}

#[derive(Default)]
pub(crate) struct Rewards {
    controllers: BTreeMap<u32, BTreeSet<u32>>,
    states: BTreeMap<u32, BTreeSet<u32>>,
    windows: BTreeMap<u32, Vec<Window>>,
    writes: Vec<RewardWrite>,
}

impl Rewards {
    pub fn owner(&mut self, row: &FieldRecord) -> Result<(), MatchError> {
        let path = vrf_decode::canonical_group(&row.group_path);
        if !matches!(path, groups::PLAYER | groups::INFO) {
            return Ok(());
        }
        let bad = MatchError::Field("Owner");
        let actor = row.actor_net_guid;
        if actor == 0
            || row.handle != 11
            || row.compatible_checksum != Some(1_022_089_157)
            || row.object_net_guid.is_some()
        {
            return Err(bad);
        }
        let controller = checked_guid(row).map_err(|_| bad)?;
        if controller == actor {
            return Err(bad);
        }
        if controller != 0 {
            if path == groups::INFO {
                self.controllers
                    .entry(actor)
                    .or_default()
                    .insert(controller);
            } else {
                self.states.entry(controller).or_default().insert(actor);
            }
        }
        Ok(())
    }

    pub fn record(
        &mut self,
        fields: &[FieldRecord],
        values: &[Observation],
        base: u64,
    ) -> Result<(), MatchError> {
        for obs in values.iter().filter(|o| o.route == Route::TrackedRewards) {
            let (Some([row]), Ok(Value::TrackedRewards(delta))) = (obs.source(fields), &obs.value)
            else {
                return Err(MatchError::Rewards);
            };
            if row.group_path.as_ref() != groups::INFO
                || row.actor_net_guid == 0
                || row.object_net_guid.is_some()
                || row.field_name.as_deref() != Some("TrackedRewards")
            {
                return Err(MatchError::Rewards);
            }
            let pos = RewardPosition {
                time_ms: row.time_ms,
                packet_id: row.packet_id,
                parent_row_ordinal: base + obs.fields.start as u64,
            };
            let start = self.writes.len();
            self.writes.extend_from_slice(&delta.writes);
            self.windows
                .entry(row.actor_net_guid)
                .or_default()
                .push(Window {
                    at: pos,
                    capacity: delta.capacity,
                    edits: start..self.writes.len(),
                });
        }
        Ok(())
    }

    fn link(&self, info: u32) -> Option<(u32, bool)> {
        let mut join = None;
        let mut complete = true;
        for controller in self.controllers.get(&info)? {
            let Some(states) = self.states.get(controller) else {
                complete = false;
                continue;
            };
            let &id = states.first()?;
            if states.len() > 1 || id == info || join.get_or_insert(id) != &id {
                return None;
            }
        }
        Some((join?, complete))
    }

    pub fn finish(mut self, counts: &RouteCounts) -> Result<RewardLedger, MatchError> {
        // A state reached from two different information actors cannot be
        // independently verified, even if only one actor sent slot writes.
        let mut claims = BTreeMap::new();
        for (&info, owners) in &self.controllers {
            for state in owners
                .iter()
                .filter_map(|owner| self.states.get(owner))
                .flatten()
            {
                let claim = claims.entry(*state).or_insert(Some(info));
                if *claim != Some(info) {
                    *claim = None;
                }
            }
        }
        let mut actors: Vec<_> = std::mem::take(&mut self.windows).into_iter().collect();
        actors.sort_unstable_by_key(|(_, windows)| windows[0].at.parent_row_ordinal);
        let mut ledger = RewardLedger {
            lives: Vec::with_capacity(self.writes.len().min(2048)),
            ..RewardLedger::default()
        };
        for (info, windows) in actors {
            let linked = self.link(info);
            if let Some((player, true)) = linked {
                if claims.get(&player) == Some(&Some(info)) {
                    ledger.verified.insert(info, player);
                }
            }
            ledger.fold(info, linked.map(|pair| pair.0), windows, &mut self.writes)?;
        }
        if ledger.windows != counts.observed || ledger.windows != counts.decoded {
            return Err(MatchError::Incomplete);
        }
        Ok(ledger)
    }
}
