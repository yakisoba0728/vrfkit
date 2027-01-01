#![forbid(unsafe_code)]

//! Whole-stream ownership. A subject is private and is never serialized in
//! gameplay v1. States without subjects still participate in body conflicts.
use crate::{
    IdentityError, RecordProvenance,
    actors::Actors,
    groups,
    records::{parent, split_index},
    spawned_character_observation,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use thiserror::Error;
use vrf_data::{BuildId, Scope, arrays::ArrayRoute};
pub use vrf_decode::connection_status::Subject;
use vrf_decode::{DecodedValue, FieldType};
use vrf_engine::{ReplayEvent, ReplayVisitor};
use vrf_records::{FieldRecord, PacketSchema};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum Team {
    Blue,
    Red,
}

impl Team {
    pub fn from_label(label: &str) -> Option<Self> {
        match label {
            "Blue" => Some(Self::Blue),
            "Red" => Some(Self::Red),
            _ => None,
        }
    }
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Blue => "Blue",
            Self::Red => "Red",
        }
    }
    pub fn from_component(
        schema: PacketSchema<'_>,
        game_state: u32,
        component: u32,
    ) -> Option<Self> {
        if game_state == 0 || component == 0 || game_state == component || component % 2 != 0 {
            return None;
        }
        let (name, owner) = schema.guid(component)?;
        if owner != Some(game_state) {
            return None;
        }
        Self::from_label(name.strip_suffix("Team")?)
    }
    pub const fn other(self) -> Self {
        match self {
            Self::Blue => Self::Red,
            Self::Red => Self::Blue,
        }
    }
}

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

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct TeamCoverage {
    pub supported: bool,
    pub pairs: u64,
    pub unmatched_pairs: u64,
    pub unpaired_fields: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct BodyWrite {
    pub time_ms: u32,
    pub packet_id: u32,
    pub character_net_guid: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Player {
    pub player_state_net_guid: u32,
    pub subject: Option<Subject>,
    pub team_reports: Arc<[TeamReport]>,
    pub history: Vec<BodyWrite>,
    /// Distinct non-null bodies in order of their last declaration.
    pub character_net_guids: Vec<u32>,
}

impl Player {
    pub fn team(&self) -> Option<Team> {
        let first = self.team_reports.first()?.team;
        self.team_reports
            .iter()
            .all(|report| report.team == first)
            .then_some(first)
    }
    pub fn reports_for(&self, team: Team) -> usize {
        self.team_reports.iter().filter(|e| e.team == team).count()
    }
    pub fn character_net_guid(&self) -> Option<u32> {
        self.character_net_guids.last().copied()
    }
}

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

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Roster {
    pub team_coverage: TeamCoverage,
    entries: Arc<BTreeMap<u32, Player>>,
    bodies: Arc<BTreeMap<u32, Option<u32>>>,
}

impl Roster {
    pub fn states(&self) -> impl ExactSizeIterator<Item = &Player> {
        self.entries.values()
    }
    pub fn players(&self) -> impl Iterator<Item = &Player> {
        self.states().filter(|entry| entry.subject.is_some())
    }
    pub fn players_with_team(&self) -> impl Iterator<Item = (&Player, Team)> {
        self.players().filter_map(|p| Some((p, p.team()?)))
    }
    pub fn state(&self, id: u32) -> Option<&Player> {
        self.entries.get(&id)
    }
    pub fn conflicts(&self) -> impl Iterator<Item = u32> + '_ {
        self.bodies
            .iter()
            .filter_map(|(&key, state)| state.is_none().then_some(key))
    }
    pub fn body(&self, id: u32) -> BodyClaim<'_> {
        match self.bodies.get(&id) {
            _ if id == 0 => BodyClaim::Null,
            None => BodyClaim::Unknown,
            Some(None) => BodyClaim::Conflict,
            Some(Some(state)) => {
                let player = &self.entries[state];
                if player.subject.is_none() {
                    BodyClaim::MissingSubject(player)
                } else if player.character_net_guid() == Some(id) {
                    BodyClaim::LastNonzero(player)
                } else {
                    BodyClaim::Earlier(player)
                }
            }
        }
    }
}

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

pub(crate) fn read_account(row: &FieldRecord) -> Option<Subject> {
    let subject = Subject::from_fstring(row.raw_bits.as_deref()?, row.bit_count).ok()?;
    (row.value_str()? == subject.as_str()).then_some(subject)
}

pub(crate) fn has_combat_rows(branch: &str) -> bool {
    BuildId::for_branch(branch).is_some_and(|id| {
        ArrayRoute::KillData
            .expansion()
            .coverage
            .contains(id, Scope::Main)
    })
}

#[derive(Debug, Default)]
pub struct RosterBuilder {
    coverage: TeamCoverage,
    reporters: Actors,
    skirmish: bool,
    reports: BTreeMap<Subject, Vec<TeamReport>>,
    states: BTreeMap<u32, Player>,
    fields: u64,
    failure: Option<RosterError>,
}

impl ReplayVisitor for RosterBuilder {
    type Error = RosterError;
    fn visit(&mut self, event: ReplayEvent<'_>) -> Result<(), RosterError> {
        self.observe(&event)
    }
}

impl RosterBuilder {
    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), RosterError> {
        if let Some(error) = self.failure {
            return Err(error);
        }
        let result = self.accept(event);
        self.failure = result.err();
        result
    }

    fn accept(&mut self, event: &ReplayEvent<'_>) -> Result<(), RosterError> {
        let rows = match event {
            ReplayEvent::Metadata(preamble) => {
                self.coverage.supported = has_combat_rows(&preamble.header.replay_version.branch);
                return Ok(());
            }
            ReplayEvent::Records(rows) => rows,
            _ => return Ok(()),
        };
        self.actors(rows.actors);
        for i in 0..rows.fields.len() {
            self.field(rows.fields, i, self.fields + i as u64)?;
        }
        self.fields += rows.fields.len() as u64;
        Ok(())
    }

    pub(crate) fn actors(&mut self, actors: &[vrf_records::ActorRecord]) {
        if self.coverage.supported {
            for actor in actors {
                if actor.event == "open"
                    && actor.class_path.as_deref() == Some(groups::SKIRMISH_STATE)
                {
                    self.skirmish = true;
                }
                self.reporters.observe(actor, |name| name == groups::INFO);
            }
        }
    }

    pub(crate) fn field(
        &mut self,
        fields: &[FieldRecord],
        offset: usize,
        ordinal: u64,
    ) -> Result<(), RosterError> {
        let row = &fields[offset];
        let subject = match row.field_name.as_deref() {
            Some("Rounds")
                if self.coverage.supported
                    && (row.group_path.as_ref() == groups::REPORT
                        || self.skirmish && row.group_path.as_ref() == groups::BASE_REPORT) =>
            {
                self.participants(parent(fields, offset, "Rounds"), ordinal)?;
                return Ok(());
            }
            Some("Subject") if groups::player_state(&row.group_path) => true,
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
        if subject {
            if state == 0
                || row.object_net_guid.is_some()
                || row.handle != 23
                || row.compatible_checksum != Some(739_601_100)
            {
                return Err(RosterError::Subject);
            }
            let account = read_account(row).ok_or(RosterError::Subject)?;
            if player.subject.as_ref().is_some_and(|v| v != &account) {
                return Err(RosterError::Conflict);
            }
            player.subject = Some(account);
        } else {
            let body = if row.group_path.as_ref() == groups::SKIRMISH_PLAYER {
                skirmish_spawn(row)?
            } else {
                let Some(body) = spawned_character_observation(row)? else {
                    return Ok(());
                };
                body.character.net_guid
            };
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
                character_net_guid: body,
            });
        }
        Ok(())
    }

    fn participants(&mut self, rows: &[FieldRecord], ordinal: u64) -> Result<(), RosterError> {
        let error = RosterError::Team;
        let (parent, parts) = rows.split_last().ok_or(error)?;
        let mut pending = None;
        for (i, row) in parts.iter().enumerate() {
            let prior = pending.take();
            if !matches!(row.handle, 11 | 12) {
                continue;
            }
            if row.compatible_checksum.is_some() {
                return Err(error);
            }
            self.coverage.unpaired_fields += 1;
            let (indices, label) =
                interaction(row.field_name.as_deref().ok_or(error)?).ok_or(error)?;
            match (row.handle, label) {
                (11, "ParticipantSubject") => {
                    pending = Some((indices, read_account(row).ok_or(error)?))
                }
                (12, "ParticipantTeamName") => {
                    let team = team_value(row).ok_or(error)?;
                    let Some((_, account)) = prior.filter(|pair| pair.0 == indices) else {
                        continue;
                    };
                    if parent.handle != 2
                        || parent.compatible_checksum != Some(3_363_157_907)
                        || !parent.value.is_none()
                        || parent.raw_bits.is_none()
                        || !parent
                            .object_net_guid
                            .is_some_and(|n| n != 0 && n % 2 == 0 && n != parent.actor_net_guid)
                        || self.reporters.class_at(parent).is_none()
                    {
                        return Err(error);
                    }
                    let [round_index, report_index, interaction_index] = indices;
                    self.reports.entry(account).or_default().push(TeamReport {
                        team,
                        source: RecordProvenance::of(parent),
                        subject_row_ordinal: ordinal - (parts.len() + 1 - i) as u64,
                        parent_row_ordinal: ordinal,
                        round_index,
                        report_index,
                        interaction_index,
                    });
                    self.coverage.pairs += 1;
                    self.coverage.unpaired_fields -= 2;
                }
                _ => return Err(error),
            }
        }
        Ok(())
    }

    pub fn finish(mut self) -> Result<Roster, RosterError> {
        if let Some(error) = self.failure {
            return Err(error);
        }
        let mut reports = BTreeMap::new();
        for (subject, rows) in self.reports {
            if !rows.iter().all(|r| self.reporters.consistent(r.source)) {
                return Err(RosterError::Team);
            }
            reports.insert(subject, (Arc::<[TeamReport]>::from(rows), false));
        }
        let mut bodies = BTreeMap::new();
        for (&id, player) in &mut self.states {
            if let Some((rows, matched)) = player.subject.as_ref().and_then(|s| reports.get_mut(s))
            {
                *matched = true;
                player.team_reports = rows.clone();
            }
            let mut seen = BTreeSet::new();
            for write in player.history.iter().rev() {
                let body = write.character_net_guid;
                if body != 0 && seen.insert(body) {
                    bodies
                        .entry(body)
                        .and_modify(|v| *v = None)
                        .or_insert(Some(id));
                    player.character_net_guids.push(body);
                }
            }
            player.character_net_guids.reverse();
        }
        self.coverage.unmatched_pairs = reports
            .values()
            .filter(|(_, matched)| !matched)
            .map(|(v, _)| v.len() as u64)
            .sum();
        Ok(Roster {
            entries: Arc::new(self.states),
            bodies: Arc::new(bodies),
            team_coverage: self.coverage,
        })
    }
}

pub(crate) fn skirmish_spawn(row: &FieldRecord) -> Result<u32, IdentityError> {
    if row.actor_net_guid == 0
        || row.object_net_guid.is_some()
        || row.handle != 198
        || row.compatible_checksum != Some(crate::identity::SPAWN_CHECKSUM)
    {
        return Err(IdentityError::FieldIdentity);
    }
    let body = crate::identity::checked_guid(row)?;
    if body == row.actor_net_guid {
        return Err(IdentityError::FieldIdentity);
    }
    Ok(body)
}

fn interaction(mut text: &str) -> Option<([usize; 3], &str)> {
    let mut path = [0; 3];
    for (index, prefix) in path.iter_mut().zip(["Rounds", "Reports", "Interactions"]) {
        (*index, text) = split_index(text.strip_prefix(prefix)?)?;
    }
    Some((path, text))
}

fn team_value(row: &FieldRecord) -> Option<Team> {
    let label = row.value_str()?;
    let team = Team::from_label(label)?;
    let raw = row.raw_bits.as_deref()?;
    if row.bit_count != 73 + 8 * label.len() as u32
        || raw.len() != row.bit_count.div_ceil(8) as usize
        || raw.last() != Some(&0)
    {
        return None;
    }
    match vrf_decode::decode_field(FieldType::FName, raw, row.bit_count).ok()? {
        DecodedValue::Str(s) if s == label => Some(team),
        _ => None,
    }
}
