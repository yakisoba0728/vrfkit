#![forbid(unsafe_code)]

//! Native deaths and independently replicated KillData. A candidate must be
//! unique in both directions before the ledger assigns a match.
mod identity;
pub(crate) use identity::{ActorChange, Edge};
pub use identity::{DeathIdentity, IdentityStatus};

use crate::{
    ActorReference, KillEvent, MatchError, Projection, RoundStart,
    records::{KILLS, append_kills},
};
use vrf_records::{FieldRecord, FxHashMap};

const MAX_LAG: u32 = 50;
type Key = (u32, u32, u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum DeathRound {
    NoPriorRound,
    Boundary,
    Ambiguous,
    Resolved(RoundStart),
}

impl DeathRound {
    pub fn at(starts: &[RoundStart], time: u32) -> Self {
        let end = starts.partition_point(|s| s.time_ms <= time);
        match starts[..end] {
            [] => Self::NoPriorRound,
            [.., last] if last.time_ms == time => Self::Boundary,
            [.., prior, last] if prior.time_ms == last.time_ms => Self::Ambiguous,
            [.., last] => Self::Resolved(last),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum KillMatch {
    NoCandidate,
    Ambiguous {
        candidates: usize,
    },
    Matched {
        observation_index: usize,
        replication_lag_ms: u32,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Death {
    pub event_row_ordinal: u64,
    pub time_ms: u32,
    pub killer: DeathIdentity,
    pub victim: DeathIdentity,
    pub round: DeathRound,
    pub corroboration: KillMatch,
}

impl Death {
    fn key(&self) -> Option<Key> {
        let DeathRound::Resolved(start) = self.round else {
            return None;
        };
        Some((
            self.killer.player_state_net_guid?,
            self.victim.player_state_net_guid?,
            start.round_number,
        ))
    }
}

#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct KillObservation {
    pub parent_row_ordinal: u64,
    pub update: KillEvent,
    pub revises: Option<usize>,
    pub candidate_deaths: usize,
    pub matched_death: Option<usize>,
}

impl KillObservation {
    fn key(&self) -> Option<Key> {
        let row = &self.update;
        Some((
            row.source.actor_net_guid,
            row.victim?.net_guid,
            row.round_number?.try_into().ok()?,
        ))
    }
}

#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct DeathLedger {
    pub kill_data_supported: bool,
    pub kill_data_parents: u64,
    pub actor_wakes: u64,
    pub deaths: Vec<Death>,
    pub observations: Vec<KillObservation>,
}

impl DeathLedger {
    pub fn matched(&self) -> usize {
        self.deaths
            .iter()
            .filter(|d| matches!(d.corroboration, KillMatch::Matched { .. }))
            .count()
    }
    pub fn unmatched(&self) -> impl Iterator<Item = &KillObservation> {
        self.observations
            .iter()
            .filter(|obs| obs.revises.is_none() && obs.matched_death.is_none())
    }
    pub fn different_killers(&self, row: &KillObservation) -> impl Iterator<Item = &Death> {
        let key = row.key();
        let time = row.update.source.time_ms;
        self.deaths.iter().filter(move |death| {
            key.zip(death.key())
                .is_some_and(|((a, v, r), (b, target, round))| {
                    a != b
                        && v == target
                        && r == round
                        && time
                            .checked_sub(death.time_ms)
                            .is_some_and(|d| d <= MAX_LAG)
                })
        })
    }
}

#[derive(Default)]
pub(crate) struct Ledger {
    pub links: identity::Links,
    native: Vec<(u64, u32, ActorReference, ActorReference)>,
    objects: FxHashMap<u32, u32>,
    first: FxHashMap<(u32, usize), usize>,
    // Drain after each validated parent and reuse the projection capacity.
    pending: Projection<KillEvent>,
    writes: Vec<KillObservation>,
    parents: u64,
}

impl Ledger {
    pub fn death(
        &mut self,
        ordinal: u64,
        time: u32,
        killer: ActorReference,
        victim: ActorReference,
    ) {
        self.links.consider(killer);
        self.links.consider(victim);
        self.native.push((ordinal, time, killer, victim));
    }

    pub fn record(&mut self, rows: &[FieldRecord], ordinal: u64) -> Result<(), MatchError> {
        let err = MatchError::KillData;
        let row = rows.last().ok_or(err)?;
        let actor = row.actor_net_guid;
        let object = row
            .object_net_guid
            .filter(|&n| n != 0 && n != actor)
            .ok_or(err)?;
        if row.group_path.as_ref() != KILLS
            || actor == 0
            || row.handle != 2
            || row.compatible_checksum != Some(1_493_759_848)
            || self.objects.entry(object).or_insert(actor) != &actor
            || rows
                .windows(2)
                .any(|r| r[0].handle == 6 && r[1].handle != 7)
        {
            return Err(err);
        }
        self.parents += 1;
        append_kills(&mut self.pending, rows);
        if self.pending.refused != 0 || self.pending.parents_without_elements != 0 {
            return Err(err);
        }
        for update in self.pending.items.drain(..) {
            let key = (object, update.index);
            let fields = [
                update.victim.is_some(),
                update.damage_region.is_some(),
                update.damage_taken.is_some(),
                update.damage_type.is_some(),
                update.killing_equippable_class.is_some(),
                update.round_number.is_some(),
                update.round_timestamp.is_some(),
                update.game_time_elapsed.is_some(),
                update.weapon_theme.is_some(),
            ];
            if update.triggered_finisher.is_none() {
                return Err(err);
            }
            let revises = if fields == [false; 9] && update.assisting_players.is_empty() {
                Some(*self.first.get(&key).ok_or(err)?)
            } else {
                if fields != [true; 9]
                    || [
                        update.damage_taken,
                        update.round_timestamp,
                        update.game_time_elapsed,
                    ]
                    .into_iter()
                    .flatten()
                    .any(|v| !v.is_finite())
                    || self.first.insert(key, self.writes.len()).is_some()
                {
                    return Err(err);
                }
                None
            };
            self.writes.push(KillObservation {
                update,
                revises,
                parent_row_ordinal: ordinal,
                candidate_deaths: 0,
                matched_death: None,
            });
        }
        Ok(())
    }

    pub fn finish(
        mut self,
        actors: &[ActorChange],
        starts: &[RoundStart],
        supported: bool,
    ) -> Result<DeathLedger, MatchError> {
        if !supported && self.parents != 0 {
            return Err(MatchError::KillData);
        }
        let actor_wakes = self.links.index(actors);
        let mut deaths: Vec<_> = self
            .native
            .into_iter()
            .map(|(event_row_ordinal, time_ms, killer, victim)| Death {
                event_row_ordinal,
                time_ms,
                killer: self.links.identify(killer, time_ms, actors),
                victim: self.links.identify(victim, time_ms, actors),
                round: DeathRound::at(starts, time_ms),
                corroboration: KillMatch::NoCandidate,
            })
            .collect();
        pair(&mut deaths, &mut self.writes);
        Ok(DeathLedger {
            kill_data_supported: supported,
            kill_data_parents: self.parents,
            actor_wakes,
            deaths,
            observations: self.writes,
        })
    }
}

// Sort two flat indexes once. Equal times remain distinct candidates and
// the physical row index keeps both public vectors in their original order.
type Entry = (Key, u32, usize);

fn within(index: &[Entry], key: Key, from: u32, through: u32) -> &[Entry] {
    let start = index.partition_point(|&(k, t, _)| (k, t) < (key, from));
    let tail = &index[start..];
    &tail[..tail.partition_point(|&(k, t, _)| (k, t) <= (key, through))]
}

fn pair(deaths: &mut [Death], writes: &mut [KillObservation]) {
    if deaths.is_empty() || writes.is_empty() {
        return;
    }
    let mut events = Vec::with_capacity(deaths.len());
    for (i, death) in deaths.iter().enumerate() {
        if let Some(key) = death.key() {
            events.push((key, death.time_ms, i));
        }
    }
    events.sort_unstable();
    let mut updates = Vec::with_capacity(writes.len());
    for (i, write) in writes.iter_mut().enumerate() {
        let Some(key) = write.key() else { continue };
        let t = write.update.source.time_ms;
        write.candidate_deaths = within(&events, key, t.saturating_sub(MAX_LAG), t).len();
        updates.push((key, t, i));
    }
    updates.sort_unstable();
    for (key, t, i) in events {
        deaths[i].corroboration = match within(&updates, key, t, t.saturating_add(MAX_LAG)) {
            [] => KillMatch::NoCandidate,
            &[(_, at, j)] if writes[j].candidate_deaths == 1 => {
                writes[j].matched_death = Some(i);
                KillMatch::Matched {
                    observation_index: j,
                    replication_lag_ms: at - t,
                }
            }
            options => KillMatch::Ambiguous {
                candidates: options.len(),
            },
        };
    }
}
