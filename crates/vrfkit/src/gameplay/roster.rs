//! A whole-replay roster. Keep this distinct from packet-scoped body queries.

mod teams;
pub use teams::{TeamCoverage, TeamReport};

use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};
use std::sync::Arc;

use thiserror::Error;
pub use vrf_decode::connection_status::Subject;

use super::{IdentityError, spawned_character_observation};
use crate::groups::{BOMB_COMBAT_REPORT, BOMB_PLAYER_STATE};
use crate::sink::ArrayRoutePlan;
use crate::{FieldRecord, ReplayEvent};

/// One actor-level SpawnedCharacter write in packet order, including clears.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct BodyWrite {
    pub time_ms: u32,
    pub packet_id: u32,
    /// A zero reference clears the relation.
    pub character_net_guid: u32,
}

/// Main-stream evidence for a PlayerState. Account identifiers are sensitive.
/// Debug formatting redacts the subject. The gameplay CLI omits it entirely.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Player {
    pub player_state_net_guid: u32,
    pub subject: Option<Subject>,
    /// Main-stream evidence for this subject, including contradictory
    /// observations. No report is inferred from an opponent or a score.
    pub team_reports: Arc<[TeamReport]>,
    /// Every write, including duplicate values and disconnects.
    pub history: Vec<BodyWrite>,
    /// Distinct nonzero bodies in order of their last write.
    pub character_net_guids: Vec<u32>,
}

impl Player {
    /// The last nonzero body, even if a later disconnect cleared the field.
    #[must_use]
    pub fn character_net_guid(&self) -> Option<u32> {
        self.character_net_guids.last().copied()
    }
}

/// Whole-replay evidence for a particular body. A reconnect can give one
/// player multiple unambiguous bodies. Several claims leave a body unassigned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum BodyClaim<'a> {
    Null,
    Unknown,
    Conflict,
    MissingSubject(&'a Player),
    Earlier(&'a Player),
    LastNonzero(&'a Player),
}

/// Complete main-stream roster. Use [`super::MainIdentityTimeline`] for
/// historical packet boundaries. Here even a later write can prove a body.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Roster {
    pub team_coverage: TeamCoverage,
    // Finished projections can own the same immutable histories and joins.
    states: Arc<BTreeMap<u32, Player>>,
    owners: Arc<BTreeMap<u32, Option<u32>>>,
}

impl Roster {
    /// States with a validated account subject, in PlayerState GUID order.
    pub fn players(&self) -> impl Iterator<Item = &Player> {
        self.states().filter(|p| p.subject.is_some())
    }

    /// Players with an agreed team, in the same order as [`Self::players`].
    /// Repeated reports count once per PlayerState. Conflicts stay unassigned.
    pub fn players_with_team(&self) -> impl Iterator<Item = (&Player, super::Team)> {
        self.players()
            .filter_map(|p| p.team().map(|team| (p, team)))
    }

    /// Also includes PlayerStates that wrote a body without a subject.
    pub fn states(&self) -> impl Iterator<Item = &Player> {
        self.states.values()
    }

    /// Look up a PlayerState directly. A missing subject stays explicit.
    #[must_use]
    pub fn state(&self, player_state_net_guid: u32) -> Option<&Player> {
        self.states.get(&player_state_net_guid)
    }

    /// All nonzero bodies claimed by more than one PlayerState, in GUID order.
    pub fn conflicts(&self) -> impl Iterator<Item = u32> + '_ {
        self.owners
            .iter()
            .filter_map(|(&guid, owner)| owner.is_none().then_some(guid))
    }

    /// Only SpawnedCharacter can establish this relation. Owner, possession
    /// and a device's own PlayerState cannot put that device on the roster.
    #[must_use]
    pub fn body(&self, character_net_guid: u32) -> BodyClaim<'_> {
        if character_net_guid == 0 {
            return BodyClaim::Null;
        }
        let player = match self.owners.get(&character_net_guid) {
            None => return BodyClaim::Unknown,
            Some(None) => return BodyClaim::Conflict,
            Some(Some(state)) => &self.states[state],
        };
        if player.subject.is_none() {
            BodyClaim::MissingSubject(player)
        } else if player.character_net_guid() == Some(character_net_guid) {
            BodyClaim::LastNonzero(player)
        } else {
            BodyClaim::Earlier(player)
        }
    }
}

/// A recognized field that cannot support a whole-replay body join.
#[derive(Debug, Clone, Copy, Error, PartialEq, Eq)]
#[non_exhaustive]
pub enum RosterError {
    #[error(transparent)]
    Character(#[from] IdentityError),
    #[error("PlayerState Subject has an invalid declaration or inconsistent raw and typed values")]
    Subject,
    #[error("combat participant evidence has an invalid source, path or value")]
    Team,
    #[error("one PlayerState declared conflicting account subjects")]
    Conflict,
    #[error("SpawnedCharacter writes are out of packet order")]
    Order,
}

/// Collects account, body and direct team evidence. Use a fresh builder for each replay.
/// Call [`Self::observe`] on every notification and [`Self::finish`] only
/// after the reader completes. A refused observation invalidates the builder.
#[derive(Debug, Default)]
pub struct RosterBuilder {
    teams: teams::Builder,
    fields: u64,
    states: BTreeMap<u32, Player>,
    error: Option<RosterError>,
}

impl RosterBuilder {
    /// Collect the main-stream player fields and ignore checkpoint snapshots.
    ///
    /// # Errors
    ///
    /// Returns the first invalid evidence error, including on subsequent calls.
    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), RosterError> {
        checked_observation!(self, self.record(event))
    }

    fn record(&mut self, event: &ReplayEvent<'_>) -> Result<(), RosterError> {
        if let ReplayEvent::Metadata(metadata) = event {
            self.teams.coverage.supported = ArrayRoutePlan::supports_combat_participants(
                &metadata.header.replay_version.branch,
            );
        } else if let ReplayEvent::Records(records) = event {
            if self.teams.coverage.supported {
                for actor in records.actors {
                    self.teams.actor(actor);
                }
            }
            for (index, row) in records.fields.iter().enumerate() {
                if self.teams.coverage.supported
                    && row.field_name.as_deref() == Some("Rounds")
                    && row.group_path.as_ref() == BOMB_COMBAT_REPORT
                {
                    self.teams.parent(
                        super::records::parent(records.fields, index, "Rounds"),
                        self.fields + index as u64,
                    )
                } else {
                    self.field(row)
                }?;
            }
            self.fields += records.fields.len() as u64;
        }
        Ok(())
    }

    fn field(&mut self, row: &FieldRecord) -> Result<(), RosterError> {
        let is_subject = match row.field_name.as_deref() {
            Some("Subject")
                if vrf_decode::canonical_group(&row.group_path) == BOMB_PLAYER_STATE =>
            {
                true
            }
            Some("SpawnedCharacter") => false,
            _ => return Ok(()),
        };
        let state = row.actor_net_guid;
        let player = self.states.entry(state).or_insert_with(|| Player {
            player_state_net_guid: state,
            subject: None,
            team_reports: Arc::default(),
            history: Vec::new(),
            character_net_guids: Vec::new(),
        });
        if is_subject {
            let subject = read_subject(row)?;
            if player.subject.as_ref().is_some_and(|s| *s != subject) {
                return Err(RosterError::Conflict);
            }
            player.subject = Some(subject);
        } else if let Some(write) = spawned_character_observation(row)? {
            if player
                .history
                .last()
                .is_some_and(|prev| prev.packet_id > row.packet_id)
            {
                return Err(RosterError::Order);
            }
            player.history.push(BodyWrite {
                time_ms: row.time_ms,
                packet_id: row.packet_id,
                character_net_guid: write.character.net_guid,
            });
        }
        Ok(())
    }

    /// Resolve ownership once across all observed writes, including claims
    /// by states missing a subject. Duplicate claims by one state are safe.
    ///
    /// # Errors
    ///
    /// A previously refused observation prevents publishing a partial roster.
    pub fn finish(mut self) -> Result<Roster, RosterError> {
        if let Some(error) = self.error {
            return Err(error);
        }
        let mut owners = BTreeMap::new();
        for (&state, player) in &mut self.states {
            // The owner map already identifies repeats until another state
            // claims a body. Only disputed bodies need a per-player set.
            let mut disputed = BTreeSet::new();
            for row in player.history.iter().rev() {
                let guid = row.character_net_guid;
                if guid == 0 {
                    continue;
                }
                match owners.entry(guid) {
                    Entry::Vacant(entry) => {
                        entry.insert(Some(state));
                    }
                    Entry::Occupied(mut entry) => {
                        if *entry.get() == Some(state) || !disputed.insert(guid) {
                            continue;
                        }
                        *entry.get_mut() = None;
                    }
                }
                player.character_net_guids.push(guid);
            }
            player.character_net_guids.reverse();
        }
        Ok(Roster {
            team_coverage: self.teams.finish(&mut self.states)?,
            states: Arc::new(self.states),
            owners: Arc::new(owners),
        })
    }
}

fn read_subject(row: &FieldRecord) -> Result<Subject, RosterError> {
    if row.actor_net_guid == 0
        || row.object_net_guid.is_some()
        || row.handle != 23
        || row.compatible_checksum != Some(739_601_100)
    {
        return Err(RosterError::Subject);
    }
    read_account(row).ok_or(RosterError::Subject)
}

pub(super) fn read_account(row: &FieldRecord) -> Option<Subject> {
    let subject = Subject::from_fstring(row.raw_bits.as_deref()?, row.bit_count).ok()?;
    (row.value_str() == Some(subject.as_str())).then_some(subject)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gameplay::tests::{declaration, subject};

    #[test]
    fn shared_roster_keeps_last_writes_and_conflicts_across_missing_subjects() {
        let mut builder = RosterBuilder::default();
        builder.field(&subject(2, "a")).unwrap();
        for state in [2, 4, 6] {
            for (packet, body) in [20, 30, 20, 0, 30, 40 + state, 20, 0]
                .into_iter()
                .enumerate()
            {
                builder
                    .field(&declaration(packet as u32, state, body))
                    .unwrap();
            }
        }
        let roster = builder.finish().unwrap();
        let shared = roster.clone();
        assert!(Arc::ptr_eq(&roster.states, &shared.states));
        assert!(Arc::ptr_eq(&roster.owners, &shared.owners));
        drop(roster);
        assert_eq!(shared.conflicts().collect::<Vec<_>>(), [20, 30]);
        assert_eq!(shared.players().count(), 1);
        for state in [2, 4, 6] {
            let player = shared.state(state).unwrap();
            assert_eq!(player.history.len(), 8);
            assert_eq!(player.character_net_guids, [30, 40 + state, 20]);
            assert_eq!(shared.body(20), BodyClaim::Conflict);
            let claim = if state == 2 {
                BodyClaim::Earlier(player)
            } else {
                BodyClaim::MissingSubject(player)
            };
            assert_eq!(shared.body(40 + state), claim);
        }
    }
}
