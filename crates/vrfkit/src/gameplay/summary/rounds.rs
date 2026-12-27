//! Round placement matching the physical field and native Event clocks in
//! tools/extract_rounds.py. Only the corroborated phases open intervals.

use std::collections::{BTreeMap, BTreeSet};

pub use vrf_decode::structs::{AresRoundOutcome, AresTeamRole};

use super::{MatchError, Spike, spike};
use crate::gameplay::{
    GameplayKind, PHASE_FIELD, PHASE_GROUP, PHASE_SWIFT_PLAY_GROUP, Projection, RecordProvenance,
    RoundPhase, RoundResultEvent, TeamResult, identity::checked_guid, round_phase_event,
};
use crate::groups::BOMB_GAME_STATE;
use crate::{ActorRecord, FieldRecord};

/// A validated native declaration, independent of the phase clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct RoundStart {
    pub event_row_ordinal: u64,
    pub time_ms: u32,
    pub round_number: u32,
}

/// Measured Bomb team names. Side switches change roles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Team {
    Blue,
    Red,
}

impl Team {
    /// Parse only the two measured team names, case-sensitive.
    #[must_use]
    pub fn from_label(label: &str) -> Option<Self> {
        match label {
            "Blue" => Some(Self::Blue),
            "Red" => Some(Self::Red),
            _ => None,
        }
    }

    /// Resolve a dynamic component from an eliminated-team list or a legacy
    /// TeamEconomy entry. Pass the game-state actor and its packet's registry.
    #[must_use]
    pub fn from_component(
        schema: crate::PacketSchema<'_>,
        game_state: u32,
        component: u32,
    ) -> Option<Self> {
        let (name, outer) = schema.guid(component)?;
        if game_state == 0
            || component == 0
            || component == game_state
            || component & 1 != 0
            || outer != Some(game_state)
        {
            return None;
        }
        Self::from_label(name.strip_suffix("Team")?)
    }

    /// The exact TeamName / WinningTeam spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Blue => "Blue",
            Self::Red => "Red",
        }
    }
}

/// One complete result keyed by its replicated array index. A result can
/// exist for a round awarded by surrender that was never played.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct RoundWin {
    pub round_number: u32,
    /// The last corroborated update.
    pub source: RecordProvenance,
    /// Earlier agreeing updates in physical order. Each win counts once.
    pub previous_sources: Vec<RecordProvenance>,
    pub winning_team: Team,
    pub winning_role: AresTeamRole,
    pub result: AresRoundOutcome,
    pub winning_team_mode: Option<u8>,
    pub teams: Vec<TeamResult>,
    /// Explicit component references in transmitted order. Requires the
    /// RoundResults companion, selected by [`super::read_path`].
    pub eliminated_teams: Option<Vec<crate::wire::EliminatedTeam>>,
}

impl RoundWin {
    /// Opposing roles are defined only for the two-sided game.
    #[must_use]
    pub fn attacker_team(&self) -> Option<Team> {
        match (self.winning_role, self.winning_team) {
            (AresTeamRole::Attacker, team) => Some(team),
            (AresTeamRole::Defender, Team::Blue) => Some(Team::Red),
            (AresTeamRole::Defender, Team::Red) => Some(Team::Blue),
            _ => None,
        }
    }

    fn project(row: RoundResultEvent) -> Option<Self> {
        let round_number = u32::try_from(row.round_number?).ok()?;
        if round_number as usize != row.index {
            return None;
        }
        let winning_team = Team::from_label(row.winning_team.as_deref()?)?;
        let winning_role = AresTeamRole::from_label(row.winning_team_role.as_deref()?)?;
        let result = AresRoundOutcome::from_label(row.result.as_deref()?)?;
        let winning_team_mode = row.winning_team_mode.map(u8::try_from).transpose().ok()?;
        if !matches!(
            winning_role,
            AresTeamRole::Attacker | AresTeamRole::Defender
        ) || !matches!(
            result,
            AresRoundOutcome::Elimination
                | AresRoundOutcome::Defuse
                | AresRoundOutcome::Detonate
                | AresRoundOutcome::TimeExpired
                | AresRoundOutcome::Surrendered
        ) || winning_team_mode.is_some_and(|mode| mode != 1)
        {
            return None;
        }
        let (mut winner, mut opponent) = (false, false);
        for team in &row.teams {
            let name = Team::from_label(team.team_name.as_deref()?)?;
            let role = AresTeamRole::from_label(team.team_role.as_deref()?)?;
            let won = name == winning_team;
            let number = match name {
                Team::Blue => 1,
                Team::Red => 2,
            };
            let outcome = if won { 1 } else { 2 };
            let seen = if won { &mut winner } else { &mut opponent };
            if *seen
                || team.team_number.is_some_and(|n| n != number)
                || team.team_outcome.is_some_and(|n| n != outcome)
                || !matches!(role, AresTeamRole::Attacker | AresTeamRole::Defender)
                || won != (role == winning_role)
            {
                return None;
            }
            *seen = true;
        }
        if opponent && !winner {
            return None;
        }
        Some(Self {
            round_number,
            source: row.source,
            previous_sources: Vec::new(),
            winning_team,
            winning_role,
            result,
            winning_team_mode,
            teams: row.teams,
            eliminated_teams: row.eliminated_teams,
        })
    }
}

/// A half-open phase interval in replication order. Missing observations are
/// never filled from the round ordinal, scoreboard or subsequent round.
#[derive(Debug, Clone, Default, PartialEq)]
#[non_exhaustive]
pub struct PlayedRound {
    pub round_ordinal: usize,
    pub open_ms: u32,
    /// The next reset, including a final reset that opened no played round.
    pub next_open_ms: Option<u32>,
    pub reset_ms: Option<u32>,
    pub start_ms: Option<u32>,
    pub buy_end_ms: Option<u32>,
    pub post_round_ms: Option<u32>,
    pub side_switch_ms: Option<u32>,
    /// Only a unique native roundStarted declaration provides a number.
    pub declaration: Option<RoundStart>,
    /// Joined only when the native number and replicated result index agree.
    pub win: Option<RoundWin>,
    pub spike: Spike,
    pub ceremony: Option<String>,
    /// None if there is no characterUltimateUsed event in the entire replay.
    pub ultimates_used: Option<u64>,
    pub switch_events: u64,
}

impl PlayedRound {
    /// The server's round number, independent of the ordinal.
    #[must_use]
    pub fn round_number(&self) -> Option<u32> {
        self.declaration.map(|declaration| declaration.round_number)
    }

    /// First transition into the specified phase in this round.
    #[must_use]
    pub fn phase_time(&self, phase: RoundPhase) -> Option<u32> {
        match phase {
            RoundPhase::Reset => self.reset_ms,
            RoundPhase::RoundStart => self.start_ms,
            RoundPhase::BuyPhaseEnd => self.buy_end_ms,
            RoundPhase::UnnamedPostRound => self.post_round_ms,
            RoundPhase::SideSwitch => self.side_switch_ms,
            RoundPhase::Unknown(_) => None,
        }
    }

    fn phase_mut(&mut self, phase: RoundPhase) -> &mut Option<u32> {
        match phase {
            RoundPhase::Reset => &mut self.reset_ms,
            RoundPhase::RoundStart => &mut self.start_ms,
            RoundPhase::BuyPhaseEnd => &mut self.buy_end_ms,
            RoundPhase::UnnamedPostRound => &mut self.post_round_ms,
            RoundPhase::SideSwitch => &mut self.side_switch_ms,
            RoundPhase::Unknown(_) => unreachable!("unknown phases have no column"),
        }
    }
}

/// Diagnostics for round formation, including explicit zeroes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct RoundCounts {
    pub unknown_phases: u64,
    pub repeated_phases: u64,
    pub repeated_named_rpcs: u64,
    pub unstarted_final_rounds: u64,
    pub unplaced_starts: u64,
    pub repeated_starts: u64,
    pub repeated_ceremonies: u64,
    pub unresolved_ceremonies: u64,
    pub unplaced_spike_events: u64,
    pub repeated_spike_values: u64,
    pub recovered_defuse_taps: u64,
    pub truncated_plant_calls: u64,
}

/// One observed phase field, including repeats and unknown codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct PhaseTransition {
    pub field_row_ordinal: u64,
    pub time_ms: u32,
    pub phase: RoundPhase,
}

/// Phase intervals and native round declarations. The two streams have
/// different clocks and are kept independently available for lookups.
#[derive(Debug, Clone, Default, PartialEq)]
#[non_exhaustive]
pub struct RoundTable {
    pub played: Vec<PlayedRound>,
    /// Physical order, including a trailing reset with no played round.
    pub transitions: Vec<PhaseTransition>,
    /// Unjoined surrendered results, sorted by round number.
    pub awarded: Vec<RoundWin>,
    /// All declarations in timestamp order with physical order breaking ties.
    pub starts: Vec<RoundStart>,
    pub counts: RoundCounts,
}

impl RoundTable {
    /// A unique played round joined to this server-declared number.
    #[must_use]
    pub fn by_number(&self, number: u32) -> Option<&PlayedRound> {
        let mut candidates = self
            .played
            .iter()
            .filter(|r| r.round_number() == Some(number));
        let round = candidates.next()?;
        candidates.next().is_none().then_some(round)
    }

    /// Latest phase through the entire millisecond. Physical order breaks ties.
    #[must_use]
    pub fn phase_at(&self, time_ms: u32) -> Option<PhaseTransition> {
        self.transitions
            .iter()
            .filter(|p| p.time_ms <= time_ms)
            .max_by_key(|p| (p.time_ms, p.field_row_ordinal))
            .copied()
    }

    /// Last phase strictly before the supplied main-stream field ordinal.
    #[must_use]
    pub fn phase_before(&self, ordinal: u64) -> Option<PhaseTransition> {
        let end = self
            .transitions
            .partition_point(|p| p.field_row_ordinal < ordinal);
        self.transitions[..end].last().copied()
    }

    /// Joined non-surrender results in phase order. A final start can share
    /// its index with the first surrender award.
    pub fn completed(&self) -> impl Iterator<Item = &PlayedRound> {
        self.played.iter().filter(|r| {
            r.win
                .as_ref()
                .is_some_and(|w| w.result != AresRoundOutcome::Surrendered)
        })
    }

    /// All wins in phase order followed by the unjoined awards.
    pub fn results(&self) -> impl Iterator<Item = &RoundWin> {
        self.played
            .iter()
            .filter_map(|r| r.win.as_ref())
            .chain(&self.awarded)
    }

    /// All surrender awards, including the one joined to a final start.
    pub fn surrender_awards(&self) -> impl Iterator<Item = &RoundWin> {
        self.results()
            .filter(|win| win.result == AresRoundOutcome::Surrendered)
    }

    /// Number of observed wins for a side, including surrender awards.
    #[must_use]
    pub fn wins(&self, team: Team) -> usize {
        self.results()
            .filter(|win| win.winning_team == team)
            .count()
    }

    /// Match a time in milliseconds against inclusive phase openings. A
    /// trailing unstarted reset ends the last interval even though it has no row.
    #[must_use]
    pub fn at(&self, time_ms: u32) -> Option<&PlayedRound> {
        Some(&self.played[locate(&self.played, time_ms)?])
    }
}

pub(super) fn locate(rounds: &[PlayedRound], time: u32) -> Option<usize> {
    let index = rounds
        .partition_point(|r| r.open_ms <= time)
        .checked_sub(1)?;
    rounds[index]
        .next_open_ms
        .is_none_or(|end| time < end)
        .then_some(index)
}

const NAMED: [(RoundPhase, &str, u32); 4] = [
    (RoundPhase::Reset, "ClientResetRound", 13),
    (RoundPhase::RoundStart, "ClientRoundStart", 1),
    (RoundPhase::BuyPhaseEnd, "ClientBuyPhaseEnd", 0),
    (RoundPhase::SideSwitch, "Multicast Side Switch Event", 2),
];

#[derive(Default)]
pub(super) struct Builder {
    pub starts: Vec<RoundStart>,
    pub spike: spike::Builder,
    counts: RoundCounts,
    played: Vec<PlayedRound>,
    transitions: Vec<PhaseTransition>,
    results: BTreeMap<u32, RoundWin>,
    game: Option<u32>,
    named: [Vec<u32>; NAMED.len()],
    ceremonies: Vec<(u32, u32)>,
    classes: BTreeMap<u32, Option<String>>,
    ultimates: Vec<u32>,
    switches: Vec<u32>,
}

impl Builder {
    pub fn actor(&mut self, row: &ActorRecord) {
        let Some(path) = row
            .class_path
            .as_deref()
            .filter(|s| s.ends_with("Ceremony_C"))
        else {
            return;
        };
        self.classes
            .entry(row.actor_net_guid)
            .and_modify(|seen| {
                if seen.as_deref() != Some(path) {
                    *seen = None;
                }
            })
            .or_insert_with(|| Some(path.to_owned()));
    }

    pub fn activity(&mut self, time: u32, switch: bool) {
        if switch {
            self.switches.push(time);
        } else {
            self.ultimates.push(time);
        }
    }

    fn game_state(&mut self, field: &FieldRecord, rpc: bool) -> Result<(), MatchError> {
        let group = field.group_path.as_ref();
        if field.actor_net_guid == 0
            || field.object_net_guid.is_some()
            || *self.game.get_or_insert(field.actor_net_guid) != field.actor_net_guid
            || if rpc {
                !matches!(group, PHASE_GROUP | PHASE_SWIFT_PLAY_GROUP)
            } else {
                vrf_decode::canonical_group(group) != BOMB_GAME_STATE
            }
        {
            return Err(MatchError::Field("BombGameState"));
        }
        Ok(())
    }

    pub fn results(
        &mut self,
        parent: &FieldRecord,
        updates: Projection<RoundResultEvent>,
    ) -> Result<(), MatchError> {
        self.game_state(parent, false)?;
        if parent.compatible_checksum != Some(1_690_573_007) {
            return Err(MatchError::Result);
        }
        if updates.refused != 0 || updates.parents_without_elements != 0 || updates.items.is_empty()
        {
            return Err(MatchError::Result);
        }
        for row in updates.items {
            let mut win = RoundWin::project(row).ok_or(MatchError::Result)?;
            if let Some(prior) = self.results.get_mut(&win.round_number) {
                if prior.winning_team != win.winning_team
                    || prior.winning_role != win.winning_role
                    || prior.result != win.result
                    || prior.winning_team_mode != win.winning_team_mode
                    || prior.eliminated_teams != win.eliminated_teams
                    || (win.winning_team_mode.is_some() && prior.teams != win.teams)
                {
                    return Err(MatchError::Result);
                }
                win.previous_sources = std::mem::take(&mut prior.previous_sources);
                win.previous_sources.push(prior.source);
            }
            self.results.insert(win.round_number, win);
        }
        Ok(())
    }

    pub fn field(
        &mut self,
        field: &FieldRecord,
        name: &str,
        previous: Option<&FieldRecord>,
        field_row_ordinal: u64,
    ) -> Result<(), MatchError> {
        let time = field.time_ms;
        if name == PHASE_FIELD {
            self.game_state(field, true)?;
            if let Some(event) = round_phase_event(field)? {
                if let GameplayKind::RoundPhaseObserved(phase) = event.kind {
                    self.transitions.push(PhaseTransition {
                        field_row_ordinal,
                        time_ms: time,
                        phase,
                    });
                    self.phase(phase, time);
                }
            }
        } else if name == "ChosenCeremonyForRound" {
            self.game_state(field, false)?;
            let err = MatchError::Field("ChosenCeremonyForRound");
            if field.compatible_checksum != Some(821_289_304) {
                return Err(err);
            }
            let guid = checked_guid(field).map_err(|_| err)?;
            if guid != 0 {
                self.ceremonies.push((time, guid));
            }
        } else if let Some(index) = NAMED.iter().position(|(_, rpc, _)| *rpc == name) {
            self.game_state(field, true)?;
            let (_, rpc, handle) = NAMED[index];
            if field.handle != handle || field.bit_count != 0 || field.compatible_checksum.is_some()
            {
                return Err(MatchError::Field(rpc));
            }
            if self.named[index].last() == Some(&time) {
                self.counts.repeated_named_rpcs += 1;
            } else {
                self.named[index].push(time);
            }
        } else {
            self.spike.field(field, name, previous)?;
        }
        Ok(())
    }

    fn phase(&mut self, phase: RoundPhase, time: u32) {
        if matches!(phase, RoundPhase::Unknown(_)) {
            self.counts.unknown_phases += 1;
            return;
        }
        if phase == RoundPhase::Reset || self.played.is_empty() {
            self.played.push(PlayedRound {
                round_ordinal: self.played.len(),
                open_ms: time,
                ..PlayedRound::default()
            });
        }
        let round = self
            .played
            .last_mut()
            .expect("the phase opened an interval");
        let slot = round.phase_mut(phase);
        if slot.is_some() {
            self.counts.repeated_phases += 1;
            return;
        }
        *slot = Some(time);
        if round.reset_ms.is_none() {
            round.open_ms = round.open_ms.min(time);
        }
    }

    fn boundaries(&mut self) -> Result<(), MatchError> {
        for ((phase, rpc, _), sent) in NAMED.iter().zip(&self.named) {
            if !self
                .played
                .iter()
                .filter_map(|round| round.phase_time(*phase))
                .eq(sent.iter().copied())
            {
                return Err(MatchError::Phase(rpc));
            }
        }
        for i in 1..self.played.len() {
            let next = self.played[i].open_ms;
            if self.played[i - 1].open_ms >= next {
                return Err(MatchError::OpeningOrder);
            }
            self.played[i - 1].next_open_ms = Some(next);
        }
        if self.played.last().is_some_and(|r| r.start_ms.is_none()) {
            self.played.pop();
            self.counts.unstarted_final_rounds = 1;
        }
        Ok(())
    }

    fn declarations(&mut self) -> Result<(), MatchError> {
        self.starts.sort_by_key(|row| row.time_ms);
        let mut named = BTreeSet::new();
        for &start in &self.starts {
            let time = start.time_ms;
            // A recording can begin without a reset, exactly 1 ms after
            // the corresponding native round-start clock.
            let index = locate(&self.played, time).or_else(|| {
                let first = self.played.first()?;
                (first.reset_ms.is_none() && first.start_ms == Some(time.checked_add(1)?))
                    .then_some(0)
            });
            let Some(i) = index else {
                self.counts.unplaced_starts += 1;
                continue;
            };
            let round = &mut self.played[i];
            if named.insert(i) {
                round.declaration = Some(start);
            } else if round.declaration.take().is_some() {
                self.counts.repeated_starts += 1;
            }
        }
        let mut joined = BTreeSet::new();
        for round in &mut self.played {
            if let Some(number) = round.round_number() {
                if !joined.insert(number) {
                    return Err(MatchError::Result);
                }
                round.win = self.results.remove(&number);
            }
        }
        if self
            .results
            .values()
            .any(|win| win.result != AresRoundOutcome::Surrendered)
        {
            return Err(MatchError::Result);
        }
        Ok(())
    }

    fn activities(&mut self) {
        if !self.ultimates.is_empty() {
            for r in &mut self.played {
                r.ultimates_used = Some(0);
            }
            for &time in &self.ultimates {
                if let Some(i) = locate(&self.played, time) {
                    *self.played[i].ultimates_used.get_or_insert(0) += 1;
                }
            }
        }
        for &time in &self.switches {
            if let Some(i) = locate(&self.played, time) {
                self.played[i].switch_events += 1;
            }
        }
        let mut placed = BTreeMap::new();
        for &(time, guid) in &self.ceremonies {
            if let Some(i) = locate(&self.played, time) {
                placed
                    .entry(i)
                    .and_modify(|previous| {
                        if Option::take(previous).is_some() {
                            self.counts.repeated_ceremonies += 1;
                        }
                    })
                    .or_insert(Some(guid));
            }
        }
        for (i, guid) in placed {
            if let Some(guid) = guid {
                let name = self
                    .classes
                    .get(&guid)
                    .and_then(Option::as_deref)
                    .and_then(|path| path.rsplit('.').next());
                self.counts.unresolved_ceremonies += u64::from(name.is_none());
                self.played[i].ceremony = name.map(str::to_owned);
            }
        }
    }

    pub fn finish(mut self) -> Result<RoundTable, MatchError> {
        self.boundaries()?;
        self.declarations()?;
        self.activities();
        self.spike.finish(&mut self.played, &mut self.counts)?;
        Ok(RoundTable {
            played: self.played,
            transitions: self.transitions,
            awarded: self.results.into_values().collect(),
            starts: self.starts,
            counts: self.counts,
        })
    }
}
