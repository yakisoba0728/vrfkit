//! Independent native deaths and component-local KillData. A match requires
//! mutual uniqueness in the measured 0..=50 ms replication window.

mod identity;
pub use identity::{DeathIdentity, IdentityStatus};

use std::collections::BTreeMap;

use super::{MatchError, RoundStart};
use crate::gameplay::{ActorReference, KillEvent, kill_events, records::KILL_DATA_GROUP};
use crate::{ActorRecord, FieldRecord};

const MAX_LAG_MS: u32 = 50;

/// Last strictly earlier native start. Equal timestamps do not establish order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum DeathRound {
    NoPriorRound,
    Boundary,
    Ambiguous,
    Resolved(RoundStart),
}

impl DeathRound {
    pub(super) fn at(starts: &[RoundStart], time: u32) -> Self {
        let end = starts.partition_point(|start| start.time_ms <= time);
        let Some(&last) = starts[..end].last() else {
            return Self::NoPriorRound;
        };
        if last.time_ms == time {
            Self::Boundary
        } else if end >= 2 && starts[end - 2].time_ms == last.time_ms {
            Self::Ambiguous
        } else {
            Self::Resolved(last)
        }
    }
}

/// Link to the one complete component observation that also has this death
/// as its only candidate. A partial finisher update is never a candidate.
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

/// One strict native declaration, including unmatched and null references.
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

/// One main-stream KillData element, in physical parent and element order.
/// The source actor is the credited PlayerState on the component. The native
/// killer may disagree. Unmatched observations are retained.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct KillObservation {
    pub parent_row_ordinal: u64,
    pub update: KillEvent,
    /// Some only for a finisher revision of a preceding complete observation.
    pub revises: Option<usize>,
    pub candidate_deaths: usize,
    /// Index in [`DeathLedger::deaths`] of a mutually unique match.
    pub matched_death: Option<usize>,
}

/// The two evidence streams remain separate, including their unmatched rows.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct DeathLedger {
    /// Whether the branch has a measured route. Even a supported branch may
    /// carry no KillData declaration or updates in a particular recording.
    pub kill_data_supported: bool,
    pub kill_data_parents: u64,
    pub actor_wakes: u64,
    pub deaths: Vec<Death>,
    pub observations: Vec<KillObservation>,
}

impl DeathLedger {
    /// Number corroborated in both directions.
    #[must_use]
    pub fn matched(&self) -> usize {
        self.deaths
            .iter()
            .filter(|d| matches!(d.corroboration, KillMatch::Matched { .. }))
            .count()
    }

    /// Full observations with no mutually unique native match.
    pub fn unmatched(&self) -> impl Iterator<Item = &KillObservation> {
        self.observations
            .iter()
            .filter(|row| row.revises.is_none() && row.matched_death.is_none())
    }

    /// Inspect a disagreement without awarding kill credit. Scans native
    /// deaths for the same resolved victim, round and delay, but a different
    /// resolved killer. Results are in physical Event order.
    pub fn different_killers(&self, row: &KillObservation) -> impl Iterator<Item = &Death> {
        let key = observation_key(row);
        let at = row.update.source.time_ms;
        self.deaths.iter().filter(move |death| {
            let Some(((killer, victim, round), (other, target, number))) =
                key.zip(death_key(death))
            else {
                return false;
            };
            killer != other
                && victim == target
                && round == number
                && at
                    .checked_sub(death.time_ms)
                    .is_some_and(|lag| lag <= MAX_LAG_MS)
        })
    }
}

#[derive(Default)]
pub(super) struct Builder {
    actors: BTreeMap<u32, identity::History>,
    wakes: u64,
    deaths: Vec<(u64, u32, ActorReference, ActorReference)>,
    parents: u64,
    owners: BTreeMap<u32, u32>,
    bases: BTreeMap<(u32, usize), usize>,
    observations: Vec<KillObservation>,
}

impl Builder {
    pub fn actor(&mut self, row: &ActorRecord, ordinal: u64) -> Result<(), MatchError> {
        let history = self.actors.entry(row.actor_net_guid).or_default();
        self.wakes += u64::from(history.actor(row, ordinal)?);
        Ok(())
    }

    pub fn mapping(&mut self, row: &FieldRecord, ordinal: u64) -> Result<(), MatchError> {
        if row.object_net_guid.is_none() && row.group_path.starts_with("/Game/Characters/") {
            self.actors
                .entry(row.actor_net_guid)
                .or_default()
                .mapping(row, ordinal)?;
        }
        Ok(())
    }

    pub fn death(
        &mut self,
        ordinal: u64,
        time: u32,
        killer: ActorReference,
        victim: ActorReference,
    ) {
        self.deaths.push((ordinal, time, killer, victim));
    }

    pub fn kills(&mut self, fields: &[FieldRecord], ordinal: u64) -> Result<(), MatchError> {
        let row = fields.last().ok_or(MatchError::KillData)?;
        let object = row
            .object_net_guid
            .filter(|&id| id != 0 && id != row.actor_net_guid)
            .ok_or(MatchError::KillData)?;
        if row.group_path.as_ref() != KILL_DATA_GROUP
            || row.handle != 2
            || row.compatible_checksum != Some(1_493_759_848)
            || row.actor_net_guid == 0
            || *self.owners.entry(object).or_insert(row.actor_net_guid) != row.actor_net_guid
        {
            return Err(MatchError::KillData);
        }
        self.parents += 1;
        // The sink publishes all children of an assist array together, or
        // just the raw container on failure. Only the first case provides
        // evidence for a complete observation in the measured layouts.
        if fields
            .windows(2)
            .any(|pair| pair[0].handle == 6 && pair[1].handle != 7)
        {
            return Err(MatchError::KillData);
        }
        let updates = kill_events(fields);
        if updates.parents_without_elements != 0 || updates.refused != 0 {
            return Err(MatchError::KillData);
        }
        for update in updates.items {
            let key = (object, update.index);
            let revises = if only_finisher(&update) {
                Some(*self.bases.get(&key).ok_or(MatchError::KillData)?)
            } else {
                if !complete(&update) || self.bases.insert(key, self.observations.len()).is_some() {
                    return Err(MatchError::KillData);
                }
                None
            };
            self.observations.push(KillObservation {
                parent_row_ordinal: ordinal,
                update,
                revises,
                candidate_deaths: 0,
                matched_death: None,
            });
        }
        Ok(())
    }

    pub fn finish(
        mut self,
        starts: &[RoundStart],
        supported: bool,
    ) -> Result<DeathLedger, MatchError> {
        if !supported && self.parents != 0 {
            return Err(MatchError::KillData);
        }
        let mut deaths = Vec::with_capacity(self.deaths.len());
        for (event_row_ordinal, time_ms, killer, victim) in self.deaths {
            let mut identity = |pawn: ActorReference| {
                self.actors
                    .entry(pawn.net_guid)
                    .or_default()
                    .identity(pawn, time_ms)
            };
            deaths.push(Death {
                event_row_ordinal,
                time_ms,
                killer: identity(killer),
                victim: identity(victim),
                round: DeathRound::at(starts, time_ms),
                corroboration: KillMatch::NoCandidate,
            });
        }
        corroborate(&mut deaths, &mut self.observations);
        Ok(DeathLedger {
            kill_data_supported: supported,
            kill_data_parents: self.parents,
            actor_wakes: self.wakes,
            deaths,
            observations: self.observations,
        })
    }
}

fn only_finisher(update: &KillEvent) -> bool {
    update.triggered_finisher.is_some()
        && update.victim.is_none()
        && update.damage_region.is_none()
        && update.damage_taken.is_none()
        && update.damage_type.is_none()
        && update.killing_equippable_class.is_none()
        && update.round_number.is_none()
        && update.round_timestamp.is_none()
        && update.game_time_elapsed.is_none()
        && update.weapon_theme.is_none()
        && update.assisting_players.is_empty()
}

fn complete(update: &KillEvent) -> bool {
    update.triggered_finisher.is_some()
        && update.victim.is_some()
        && update.damage_region.is_some()
        && update.damage_taken.is_some_and(f64::is_finite)
        && update.damage_type.is_some()
        && update.killing_equippable_class.is_some()
        && update.round_number.is_some()
        && update.round_timestamp.is_some_and(f64::is_finite)
        && update.game_time_elapsed.is_some_and(f64::is_finite)
        && update.weapon_theme.is_some()
}

// Two sorted ranges suffice for mutual uniqueness. Never allocate a candidate
// graph quadratic in the number of equal-time events and observations.
type Key = (u32, u32, u32);
type Entry = (Key, u32, usize);

fn death_key(d: &Death) -> Option<Key> {
    let DeathRound::Resolved(round) = d.round else {
        return None;
    };
    Some((
        d.killer.player_state_net_guid?,
        d.victim.player_state_net_guid?,
        round.round_number,
    ))
}

fn observation_key(o: &KillObservation) -> Option<Key> {
    let k = &o.update;
    Some((
        k.source.actor_net_guid,
        k.victim?.net_guid,
        u32::try_from(k.round_number?).ok()?,
    ))
}

fn candidates(index: &[Entry], key: Key, min: u32, max: u32) -> &[Entry] {
    let start = index.partition_point(|&(k, t, _)| (k, t) < (key, min));
    let end = index.partition_point(|&(k, t, _)| (k, t) <= (key, max));
    &index[start..end]
}

fn corroborate(deaths: &mut [Death], observations: &mut [KillObservation]) {
    let mut native: Vec<_> = deaths
        .iter()
        .enumerate()
        .filter_map(|(i, d)| Some((death_key(d)?, d.time_ms, i)))
        .collect();
    native.sort_unstable();
    let mut updates = Vec::new();
    for (i, observation) in observations.iter_mut().enumerate() {
        if let Some(key) = observation_key(observation) {
            let time = observation.update.source.time_ms;
            observation.candidate_deaths =
                candidates(&native, key, time.saturating_sub(MAX_LAG_MS), time).len();
            updates.push((key, time, i));
        }
    }
    updates.sort_unstable();
    for (key, time, death) in native {
        let options = candidates(&updates, key, time, time.saturating_add(MAX_LAG_MS));
        deaths[death].corroboration = match options {
            [] => KillMatch::NoCandidate,
            &[(_, at, i)] if observations[i].candidate_deaths == 1 => {
                observations[i].matched_death = Some(death);
                KillMatch::Matched {
                    observation_index: i,
                    replication_lag_ms: at - time,
                }
            }
            _ => KillMatch::Ambiguous {
                candidates: options.len(),
            },
        };
    }
}
