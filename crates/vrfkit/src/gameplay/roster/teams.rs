//! Direct participant-team pairs from complete combat-report parents.
//! A team belongs to the participant, never to the reporting actor.

use std::collections::{BTreeMap, btree_map::Entry};
use std::sync::Arc;

use vrf_decode::{DecodedValue, FieldType, decode_field};

use super::{Player, RosterError, Subject, read_account};
use crate::gameplay::{RecordProvenance, Team, records::split_index};
use crate::groups::OWNER_EXCLUSIVE_PLAYER_INFO;
use crate::{ActorRecord, FieldRecord};

/// One adjacent subject and team write in the same combat interaction.
/// The team is the next physical field row after the subject. Indices name
/// sparse array slots and confer no round number or event identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct TeamReport {
    pub team: Team,
    pub source: RecordProvenance,
    pub subject_row_ordinal: u64,
    pub parent_row_ordinal: u64,
    pub round_index: usize,
    pub report_index: usize,
    pub interaction_index: usize,
}

/// Main-stream combat evidence before any PlayerState join.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct TeamCoverage {
    /// An interaction layout was measured on this branch. This alone
    /// tells us nothing about a particular match or player.
    pub supported: bool,
    /// Complete pairs, including repeats and contradictions.
    pub pairs: u64,
    /// Pairs whose subject was absent from the roster.
    pub unmatched_pairs: u64,
    /// Individual subject or team fields without an adjacent counterpart
    /// at the same path in a checked parent.
    pub unpaired_fields: u64,
}

impl Player {
    /// The observed account team, only when every report agrees.
    #[must_use]
    pub fn team(&self) -> Option<Team> {
        let team = self.team_reports.first()?.team;
        self.team_reports
            .iter()
            .all(|r| r.team == team)
            .then_some(team)
    }

    /// Number of exact pairs for one team. A missing team can mean a
    /// conflict, even if one name occurs more often than the other.
    #[must_use]
    pub fn reports_for(&self, team: Team) -> usize {
        self.team_reports.iter().filter(|r| r.team == team).count()
    }
}

#[derive(Debug)]
struct Reporter {
    packet: u32,
    time: u32,
    channel: u32,
    dormant: bool,
    closed: Option<(u32, u32)>,
}

impl Reporter {
    fn matches(&self, row: &FieldRecord) -> bool {
        self.packet <= row.packet_id
            && self.time <= row.time_ms
            && self.channel == row.channel_index
            && self.before_close(row.packet_id, row.time_ms)
    }

    fn before_close(&self, packet: u32, time: u32) -> bool {
        self.closed
            .is_none_or(|(end, ms)| packet <= end && time <= ms)
    }
}

#[derive(Debug, Default)]
pub(super) struct Builder {
    pub coverage: TeamCoverage,
    reporters: BTreeMap<u32, Option<Reporter>>,
    reports: BTreeMap<Subject, Vec<TeamReport>>,
}

impl Builder {
    // The reader emits one packet at a time. A close in the same packet
    // can follow the report. A second open requires a same-class wake.
    pub fn actor(&mut self, row: &ActorRecord) {
        let guid = row.actor_net_guid;
        if guid == 0 || guid & 1 != 0 {
            return;
        }
        let opened = || {
            (row.class_path.as_deref() == Some(OWNER_EXCLUSIVE_PLAYER_INFO)).then_some(Reporter {
                packet: row.packet_id,
                time: row.time_ms,
                channel: row.channel_index,
                dormant: false,
                closed: None,
            })
        };
        let entry = match self.reporters.entry(guid) {
            Entry::Vacant(slot) => {
                slot.insert(if row.event == "open" { opened() } else { None });
                return;
            }
            Entry::Occupied(slot) => slot.into_mut(),
        };
        let Some(actor) = entry else { return };
        match row.event {
            "dormant" if actor.closed.is_none() => actor.dormant = true,
            "open"
                if actor.dormant
                    && actor.closed.is_none()
                    && actor.packet <= row.packet_id
                    && actor.time <= row.time_ms =>
            {
                *entry = opened()
            }
            "close" if actor.closed.is_none() && actor.channel == row.channel_index => {
                actor.closed = Some((row.packet_id, row.time_ms));
            }
            _ => *entry = None,
        }
    }

    // The checked sink requires unique indices and handles, complete
    // framing and live declarations before emitting these child rows.
    pub fn parent(&mut self, rows: &[FieldRecord], ordinal: u64) -> Result<(), RosterError> {
        let Some((parent, children)) = rows.split_last() else {
            return Err(RosterError::Team);
        };
        let mut pending = None;
        for (index, row) in children.iter().enumerate() {
            let previous = pending.take();
            if !matches!(row.handle, 11 | 12) {
                continue;
            }
            if row.compatible_checksum.is_some() {
                return Err(RosterError::Team);
            }
            self.coverage.unpaired_fields += 1;
            let (path, name) = interaction(row).ok_or(RosterError::Team)?;
            match (row.handle, name) {
                (11, "ParticipantSubject") => {
                    let subject = read_account(row).ok_or(RosterError::Team)?;
                    pending = Some((path, subject));
                }
                (12, "ParticipantTeamName") => {
                    let team = team_name(row).ok_or(RosterError::Team)?;
                    let Some((_, subject)) = previous.filter(|(key, _)| *key == path) else {
                        continue;
                    };
                    if !self.valid_parent(parent) {
                        return Err(RosterError::Team);
                    }
                    self.reports.entry(subject).or_default().push(TeamReport {
                        team,
                        source: RecordProvenance::of(parent),
                        subject_row_ordinal: ordinal - (children.len() - index + 1) as u64,
                        parent_row_ordinal: ordinal,
                        round_index: path[0],
                        report_index: path[1],
                        interaction_index: path[2],
                    });
                    self.coverage.pairs += 1;
                    self.coverage.unpaired_fields -= 2;
                }
                _ => return Err(RosterError::Team),
            }
        }
        Ok(())
    }

    fn valid_parent(&self, parent: &FieldRecord) -> bool {
        let actor = parent.actor_net_guid;
        parent.handle == 2
            && parent.compatible_checksum == Some(3_363_157_907)
            && parent.value.is_none()
            && parent.raw_bits.is_some()
            && parent
                .object_net_guid
                .is_some_and(|obj| obj != 0 && obj != actor && obj & 1 == 0)
            && self
                .reporters
                .get(&actor)
                .and_then(Option::as_ref)
                .is_some_and(|r| r.matches(parent))
    }

    pub fn finish(
        mut self,
        players: &mut BTreeMap<u32, Player>,
    ) -> Result<TeamCoverage, RosterError> {
        // Reject a later contradictory actor open or close. Share reports
        // across duplicate PlayerStates without multiplying the pair count.
        let mut by_subject = BTreeMap::new();
        for (subject, rows) in self.reports {
            if rows
                .iter()
                .any(|r| !matches!(self.reporters.get(&r.source.actor_net_guid), Some(Some(actor)) if actor.before_close(r.source.packet_id, r.source.time_ms)))
            {
                return Err(RosterError::Team);
            }
            by_subject.insert(subject, (Arc::<[_]>::from(rows), false));
        }
        for player in players.values_mut() {
            if let Some((rows, matched)) =
                player.subject.as_ref().and_then(|s| by_subject.get_mut(s))
            {
                *matched = true;
                player.team_reports = rows.clone();
            }
        }
        self.coverage.unmatched_pairs = by_subject
            .values()
            .filter(|(_, matched)| !matched)
            .map(|(rows, _)| rows.len() as u64)
            .sum();
        Ok(self.coverage)
    }
}

fn interaction(row: &FieldRecord) -> Option<([usize; 3], &str)> {
    let (round, rest) = split_index(row.field_name.as_deref()?.strip_prefix("Rounds")?)?;
    let (report, rest) = split_index(rest.strip_prefix("Reports")?)?;
    let (interaction, name) = split_index(rest.strip_prefix("Interactions")?)?;
    Some(([round, report, interaction], name))
}

fn team_name(row: &FieldRecord) -> Option<Team> {
    let label = row.value_str()?;
    let team = Team::from_label(label)?;
    let raw = row.raw_bits.as_deref()?;
    // Non-hardcoded narrow FName, NUL included, with instance number zero.
    if row.bit_count != 73 + 8 * label.len() as u32
        || raw.len() != (row.bit_count as usize).div_ceil(8)
        || raw.last() != Some(&0)
    {
        return None;
    }
    match decode_field(FieldType::FName, raw, row.bit_count) {
        Ok(DecodedValue::Str(name)) if name == label => Some(team),
        _ => None,
    }
}
