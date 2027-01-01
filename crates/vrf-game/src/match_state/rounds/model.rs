#![forbid(unsafe_code)]

use crate::{MatchError, RecordProvenance, RoundPhase, RoundResultEvent, Spike, Team, TeamResult};
pub use vrf_decode::structs::{AresRoundOutcome, AresTeamRole, EliminatedTeam};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct RoundStart {
    pub event_row_ordinal: u64,
    pub time_ms: u32,
    pub round_number: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct RoundWin {
    pub round_number: u32,
    pub source: RecordProvenance,
    pub previous_sources: Vec<RecordProvenance>,
    pub winning_team: Team,
    pub winning_role: AresTeamRole,
    pub result: AresRoundOutcome,
    pub winning_team_mode: Option<u8>,
    pub teams: Vec<TeamResult>,
    pub eliminated_teams: Option<Vec<EliminatedTeam>>,
}

fn playing_role(label: Option<&str>) -> Option<AresTeamRole> {
    AresTeamRole::from_label(label?)
        .filter(|role| matches!(role, AresTeamRole::Attacker | AresTeamRole::Defender))
}

impl RoundWin {
    pub fn attacker_team(&self) -> Option<Team> {
        match self.winning_role {
            AresTeamRole::Attacker => Some(self.winning_team),
            AresTeamRole::Defender => Some(self.winning_team.other()),
            _ => None,
        }
    }

    pub(super) fn from_edit(row: RoundResultEvent) -> Option<Self> {
        use AresRoundOutcome::*;
        let round_number = u32::try_from(row.round_number?).ok()?;
        let winning_team = Team::from_label(row.winning_team.as_deref()?)?;
        let winning_role = playing_role(row.winning_team_role.as_deref())?;
        let result = AresRoundOutcome::from_label(row.result.as_deref()?)?;
        if round_number as usize != row.index
            || !matches!(row.winning_team_mode, None | Some(1))
            || !matches!(
                result,
                Elimination | Defuse | Detonate | TimeExpired | Surrendered
            )
        {
            return None;
        }
        let mut seen = [false; 2];
        for detail in &row.teams {
            let name = Team::from_label(detail.team_name.as_deref()?)?;
            let role = playing_role(detail.team_role.as_deref())?;
            let winner = name == winning_team;
            let slot = usize::from(!winner);
            let team_id = if name == Team::Blue { 1 } else { 2 };
            if seen[slot]
                || winner != (role == winning_role)
                || detail.team_number.is_some_and(|id| id != team_id)
                || detail.team_outcome.is_some_and(|o| o != 1 + slot as i64)
            {
                return None;
            }
            seen[slot] = true;
        }
        if seen == [false, true] {
            return None;
        }
        Some(Self {
            round_number,
            winning_team,
            winning_role,
            result,
            source: row.source,
            previous_sources: Vec::new(),
            winning_team_mode: row.winning_team_mode.map(|_| 1),
            teams: row.teams,
            eliminated_teams: row.eliminated_teams,
        })
    }

    pub(super) fn replace(&mut self, next: Self) -> Result<(), MatchError> {
        if self.winning_team != next.winning_team
            || self.winning_role != next.winning_role
            || self.result != next.result
            || self.winning_team_mode != next.winning_team_mode
            || self.eliminated_teams != next.eliminated_teams
            || next.winning_team_mode.is_some() && self.teams != next.teams
        {
            return Err(MatchError::Result);
        }
        self.previous_sources.push(self.source);
        self.source = next.source;
        self.teams = next.teams;
        Ok(())
    }
}

#[derive(Default, Debug, Clone, PartialEq)]
pub struct PlayedRound {
    pub round_ordinal: usize,
    pub open_ms: u32,
    pub next_open_ms: Option<u32>,
    pub reset_ms: Option<u32>,
    pub start_ms: Option<u32>,
    pub buy_end_ms: Option<u32>,
    pub post_round_ms: Option<u32>,
    pub side_switch_ms: Option<u32>,
    pub declaration: Option<RoundStart>,
    pub win: Option<RoundWin>,
    pub spike: Spike,
    pub ceremony: Option<String>,
    pub ultimates_used: Option<u64>,
    pub switch_events: u64,
}

impl PlayedRound {
    pub fn round_number(&self) -> Option<u32> {
        Some(self.declaration?.round_number)
    }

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

    pub(super) fn write(&mut self, phase: RoundPhase, time: u32) -> bool {
        let column = match phase {
            RoundPhase::Reset => &mut self.reset_ms,
            RoundPhase::RoundStart => &mut self.start_ms,
            RoundPhase::BuyPhaseEnd => &mut self.buy_end_ms,
            RoundPhase::UnnamedPostRound => &mut self.post_round_ms,
            RoundPhase::SideSwitch => &mut self.side_switch_ms,
            RoundPhase::Unknown(_) => return false,
        };
        if column.is_some() {
            return false;
        }
        *column = Some(time);
        if self.reset_ms.is_none() {
            self.open_ms = time.min(self.open_ms);
        }
        true
    }
}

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct PhaseTransition {
    pub field_row_ordinal: u64,
    pub time_ms: u32,
    pub phase: RoundPhase,
}

#[derive(Debug, Clone, Default, PartialEq)]
#[non_exhaustive]
pub struct RoundTable {
    pub played: Vec<PlayedRound>,
    pub transitions: Vec<PhaseTransition>,
    pub awarded: Vec<RoundWin>,
    pub starts: Vec<RoundStart>,
    pub counts: RoundCounts,
}

impl RoundTable {
    pub fn at(&self, time_ms: u32) -> Option<&PlayedRound> {
        self.played.get(locate(&self.played, time_ms)?)
    }
    pub fn by_number(&self, number: u32) -> Option<&PlayedRound> {
        let mut same = self
            .played
            .iter()
            .filter(|r| r.round_number() == Some(number));
        let first = same.next()?;
        same.next().is_none().then_some(first)
    }
    pub fn phase_at(&self, time_ms: u32) -> Option<PhaseTransition> {
        self.transitions
            .iter()
            .filter(|row| row.time_ms <= time_ms)
            .max_by_key(|row| (row.time_ms, row.field_row_ordinal))
            .copied()
    }
    pub fn phase_before(&self, ordinal: u64) -> Option<PhaseTransition> {
        let end = self
            .transitions
            .partition_point(|p| p.field_row_ordinal < ordinal);
        self.transitions[..end].last().copied()
    }
    pub fn completed(&self) -> impl Iterator<Item = &PlayedRound> {
        self.played.iter().filter(|r| {
            r.win
                .as_ref()
                .is_some_and(|w| w.result != AresRoundOutcome::Surrendered)
        })
    }
    pub fn results(&self) -> impl Iterator<Item = &RoundWin> {
        self.played
            .iter()
            .filter_map(|r| r.win.as_ref())
            .chain(&self.awarded)
    }
    pub fn surrender_awards(&self) -> impl Iterator<Item = &RoundWin> {
        self.results()
            .filter(|w| w.result == AresRoundOutcome::Surrendered)
    }
    pub fn wins(&self, team: Team) -> usize {
        self.results().filter(|w| w.winning_team == team).count()
    }
}

pub(crate) fn locate(rounds: &[PlayedRound], time: u32) -> Option<usize> {
    let i = rounds
        .partition_point(|r| r.open_ms <= time)
        .checked_sub(1)?;
    rounds[i]
        .next_open_ms
        .is_none_or(|next| time < next)
        .then_some(i)
}

/// Exactly one write, two or more writes, and no write are distinct outcomes.
/// Count the second occurrence once even if more evidence arrives later.
#[derive(Default, Clone, Copy)]
pub(crate) enum Unique<T> {
    #[default]
    Absent,
    One(T),
    Multiple,
}

impl<T: Copy> Unique<T> {
    pub fn push(&mut self, value: T, duplicates: &mut u64) {
        match self {
            Self::Absent => *self = Self::One(value),
            Self::One(_) => {
                *self = Self::Multiple;
                *duplicates += 1;
            }
            Self::Multiple => {}
        }
    }
    pub fn get(self) -> Option<T> {
        if let Self::One(v) = self {
            Some(v)
        } else {
            None
        }
    }
}
