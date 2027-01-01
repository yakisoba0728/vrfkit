#![forbid(unsafe_code)]

//! Round windows open at resets, or at the first observed phase of an
//! already-running round. Native starts are joined only after these windows
//! have been checked against their named RPCs.
use crate::{
    MatchError, Projection, RecordProvenance, RoundPhase, RoundResultEvent, Spike, Team,
    TeamResult, events::decode_phase, groups, identity::checked_guid, spike_summary,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use vrf_data::{BuildId, Scope};
pub use vrf_decode::structs::{AresRoundOutcome, AresTeamRole, EliminatedTeam};
use vrf_decode::{Route, structs::RoundResultLayout};
use vrf_engine::ReplayRecords;
use vrf_records::{ActorRecord, FieldRecord};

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

    fn from_edit(row: RoundResultEvent) -> Option<Self> {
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

    fn replace(&mut self, next: Self) -> Result<(), MatchError> {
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

    fn write(&mut self, phase: RoundPhase, time: u32) -> bool {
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

#[derive(Clone, Copy)]
pub(crate) enum RoundField {
    Phase,
    Ceremony,
    Call(Marker),
}

/// Each marker has one slot in PHASE_CALLS and in Rounds::calls.
#[derive(Clone, Copy)]
pub(crate) enum Marker {
    Reset,
    Start,
    BuyEnd,
    Switch,
}

const PHASE_CALLS: [(RoundPhase, &str, u32); 4] = [
    (RoundPhase::Reset, "ClientResetRound", 13),
    (RoundPhase::RoundStart, "ClientRoundStart", 1),
    (RoundPhase::BuyPhaseEnd, "ClientBuyPhaseEnd", 0),
    (RoundPhase::SideSwitch, "Multicast Side Switch Event", 2),
];

// Skirmish inherits the expanded team array but is not a receiver in the
// Bomb wire route. Verify its live declarations before decoding the parent.
fn skirmish_results(
    rows: ReplayRecords<'_>,
    index: usize,
    branch: &str,
) -> Option<Projection<RoundResultEvent>> {
    let row = &rows.fields[index];
    let build = BuildId::for_branch(branch)?;
    let layout = RoundResultLayout::from(build);
    if build.version() != "13.11"
        || row.handle != layout.parent()
        || !row.value.is_none()
        || crate::records::parent(rows.fields, index, "RoundResults").len() != 1
    {
        return None;
    }
    if rows.wire_routes.contains(Route::RoundResults) {
        // Only the missing receiver declaration is expected. A refused
        // payload or a competing expansion must never be reinterpreted.
        let obs = rows.wire_at(index)?;
        if obs.route != Route::RoundResults
            || obs.fields != (index..index + 1)
            || !matches!(obs.value, Err(vrf_decode::Error::Declaration))
        {
            return None;
        }
    }
    let profile = Route::RoundResults.admission(build, Scope::Main);
    let declared = |requirements: &[vrf_data::routes::Requirement]| {
        requirements
            .iter()
            .filter(|r| r.group.matches(groups::STATE))
            .all(|r| rows.schema.field(groups::SKIRMISH_STATE, r.handle) == Some((r.name, r.crc)))
    };
    if !profile.enabled || !declared(profile.required) {
        return None;
    }
    let writes = layout
        .decode(row.raw_bits.as_deref()?, row.bit_count)
        .ok()?;
    let mut edits = Projection::default();
    for write in writes {
        let result = write.result;
        if let Some(removed) = &write.eliminated_teams {
            let winner = Team::from_label(result.winning_team.as_deref()?)?;
            if !declared(profile.watch)
                || removed.len() != 1
                || Team::from_component(
                    rows.schema,
                    row.actor_net_guid,
                    removed[0].component_net_guid,
                ) != Some(winner.other())
            {
                return None;
            }
        }
        edits.items.push(RoundResultEvent {
            source: RecordProvenance::of(row),
            index: result.round_number as usize,
            round_number: Some(result.round_number.into()),
            result: result.round_result.map(|r| r.as_str().into()),
            winning_team: result.winning_team,
            winning_team_role: result.winning_team_role.map(|r| r.as_str().into()),
            winning_team_mode: result.winning_team_mode.map(i64::from),
            teams: result
                .team_results?
                .into_iter()
                .map(|side| TeamResult {
                    index: side.index as usize,
                    team_name: side.team_name,
                    team_number: side.team_number.map(i64::from),
                    team_role: side.team_role.map(|r| r.as_str().into()),
                    team_outcome: side.team_outcome.map(i64::from),
                })
                .collect(),
            eliminated_teams: write.eliminated_teams,
        });
    }
    Some(edits)
}

fn skirmish_phase(row: &FieldRecord) -> Result<RoundPhase, crate::GameplayError> {
    use crate::GameplayError;
    if row.handle != 22 || row.compatible_checksum != Some(3_954_716_686) {
        return Err(GameplayError::PhaseIdentity);
    }
    let code = row
        .value_i64()
        .and_then(|n| u8::try_from(n).ok())
        .ok_or(GameplayError::PhaseValue)?;
    if row.bit_count != 8 || row.raw_bits.as_deref() != Some(&[code][..]) {
        return Err(GameplayError::PhaseRawValue);
    }
    Ok(RoundPhase::from_wire(code))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RoundMode {
    Bomb,
    Skirmish,
}

#[derive(Default)]
pub(crate) struct Rounds {
    pub table: RoundTable,
    pub spike: spike_summary::Signals,
    game: Option<(u32, RoundMode)>,
    results: BTreeMap<u32, RoundWin>,
    calls: [Vec<u32>; 4],
    ceremonies: Vec<(u32, u32)>,
    classes: BTreeMap<u32, Option<Arc<str>>>,
    pub switches: Vec<u32>,
    pub ultimates: Vec<u32>,
}

impl Rounds {
    pub fn actor(&mut self, row: &ActorRecord) {
        if let Some(class) = row
            .class_path
            .as_ref()
            .filter(|p| p.ends_with("Ceremony_C"))
        {
            let prior = self
                .classes
                .entry(row.actor_net_guid)
                .or_insert_with(|| Some(class.clone()));
            if prior.as_ref() != Some(class) {
                *prior = None;
            }
        }
    }

    fn bind(&mut self, row: &FieldRecord, rpc: bool) -> Result<RoundMode, MatchError> {
        let mode = match (rpc, vrf_decode::canonical_group(&row.group_path)) {
            (true, groups::STATE_RPC | groups::SWIFT_RPC) | (false, groups::STATE) => {
                RoundMode::Bomb
            }
            (true, groups::SKIRMISH_RPC) | (false, groups::SKIRMISH_STATE) => RoundMode::Skirmish,
            _ => return Err(MatchError::Field("BombGameState")),
        };
        let game = (row.actor_net_guid, mode);
        if row.object_net_guid.is_some()
            || row.actor_net_guid == 0
            || *self.game.get_or_insert(game) != game
        {
            return Err(MatchError::Field("BombGameState"));
        }
        Ok(mode)
    }

    pub fn results(
        &mut self,
        rows: ReplayRecords<'_>,
        index: usize,
        branch: Option<&str>,
    ) -> Result<(), MatchError> {
        let row = &rows.fields[index];
        let edits = if row.group_path.as_ref() == groups::SKIRMISH_STATE {
            skirmish_results(rows, index, branch.ok_or(MatchError::Incomplete)?)
        } else {
            crate::round_result_update(rows, index)
        }
        .ok_or(MatchError::Result)?;
        self.bind(row, false)?;
        if row.compatible_checksum != Some(1_690_573_007)
            || edits.items.is_empty()
            || edits.refused != 0
            || edits.parents_without_elements != 0
        {
            return Err(MatchError::Result);
        }
        for edit in edits.items {
            let win = RoundWin::from_edit(edit).ok_or(MatchError::Result)?;
            if let Some(old) = self.results.get_mut(&win.round_number) {
                old.replace(win)?;
            } else {
                self.results.insert(win.round_number, win);
            }
        }
        Ok(())
    }

    pub fn field(
        &mut self,
        row: &FieldRecord,
        field: RoundField,
        ordinal: u64,
    ) -> Result<(), MatchError> {
        let time = row.time_ms;
        match field {
            RoundField::Phase => {
                let phase = match self.bind(row, true)? {
                    RoundMode::Bomb => decode_phase(row)?,
                    RoundMode::Skirmish => skirmish_phase(row)?,
                };
                self.phase(PhaseTransition {
                    phase,
                    time_ms: time,
                    field_row_ordinal: ordinal,
                });
            }
            RoundField::Ceremony => {
                self.bind(row, false)?;
                let err = MatchError::Field("ChosenCeremonyForRound");
                if row.compatible_checksum != Some(821_289_304) {
                    return Err(err);
                }
                let ceremony = checked_guid(row).map_err(|_| err)?;
                if ceremony != 0 {
                    self.ceremonies.push((time, ceremony));
                }
            }
            RoundField::Call(marker) => {
                let i = marker as usize;
                let (_, rpc, bomb_handle) = PHASE_CALLS[i];
                let handle = match (self.bind(row, true)?, marker) {
                    (RoundMode::Bomb, _) => bomb_handle,
                    (RoundMode::Skirmish, Marker::Reset) => 10,
                    (RoundMode::Skirmish, _) => return Err(MatchError::Field(rpc)),
                };
                if row.handle != handle || row.bit_count != 0 || row.compatible_checksum.is_some() {
                    return Err(MatchError::Field(rpc));
                }
                let writes = &mut self.calls[i];
                if writes.last() == Some(&time) {
                    self.table.counts.repeated_named_rpcs += 1;
                } else {
                    writes.push(time);
                }
            }
        }
        Ok(())
    }

    fn phase(&mut self, transition: PhaseTransition) {
        let PhaseTransition { phase, time_ms, .. } = transition;
        self.table.transitions.push(transition);
        if matches!(phase, RoundPhase::Unknown(_)) {
            self.table.counts.unknown_phases += 1;
            return;
        }
        let rounds = &mut self.table.played;
        if rounds.is_empty() || phase == RoundPhase::Reset {
            rounds.push(PlayedRound {
                round_ordinal: rounds.len(),
                open_ms: time_ms,
                ..Default::default()
            });
        }
        if !rounds.last_mut().unwrap().write(phase, time_ms) {
            self.table.counts.repeated_phases += 1;
        }
    }

    fn boundaries(&mut self) -> Result<(), MatchError> {
        let played = &mut self.table.played;
        for ((phase, name, _), calls) in PHASE_CALLS.into_iter().zip(&self.calls) {
            // Skirmish only declares ClientResetRound. Start and buy end
            // come directly from MulticastSetPhase, without named mirrors.
            if matches!(self.game, Some((_, RoundMode::Skirmish))) && phase != RoundPhase::Reset {
                continue;
            }
            if !played
                .iter()
                .filter_map(|r| r.phase_time(phase))
                .eq(calls.iter().copied())
            {
                return Err(MatchError::Phase(name));
            }
        }
        let mut next = None;
        for round in played.iter_mut().rev() {
            if next.is_some_and(|end| end <= round.open_ms) {
                return Err(MatchError::OpeningOrder);
            }
            round.next_open_ms = next;
            next = Some(round.open_ms);
        }
        if played.last().is_some_and(|r| r.start_ms.is_none()) {
            played.pop();
            self.table.counts.unstarted_final_rounds += 1;
        }
        Ok(())
    }

    fn join(&mut self) -> Result<(), MatchError> {
        let RoundTable {
            played,
            counts,
            starts,
            ..
        } = &mut self.table;
        starts.sort_by_key(|s| s.time_ms);
        let mut assigned = vec![Unique::Absent; played.len()];
        for &start in starts.iter() {
            let at = start.time_ms;
            let index = locate(played, at).or_else(|| {
                let first = played.first()?;
                (first.reset_ms.is_none() && first.start_ms == Some(at.checked_add(1)?))
                    .then_some(0)
            });
            if let Some(i) = index {
                assigned[i].push(start, &mut counts.repeated_starts);
            } else {
                counts.unplaced_starts += 1;
            }
        }
        let mut seen = BTreeSet::new();
        for (round, entry) in played.iter_mut().zip(assigned) {
            round.declaration = entry.get();
            if let Some(number) = round.round_number() {
                if !seen.insert(number) {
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

    pub fn finish(mut self) -> Result<RoundTable, MatchError> {
        self.boundaries()?;
        self.join()?;
        let RoundTable { played, counts, .. } = &mut self.table;
        if !self.ultimates.is_empty() {
            for r in &mut *played {
                r.ultimates_used = Some(0);
            }
            for time in self.ultimates {
                if let Some(i) = locate(played, time) {
                    *played[i].ultimates_used.get_or_insert(0) += 1;
                }
            }
        }
        for time in self.switches {
            if let Some(i) = locate(played, time) {
                played[i].switch_events += 1;
            }
        }
        let mut selected = vec![Unique::Absent; played.len()];
        for (time, actor) in self.ceremonies {
            if let Some(i) = locate(played, time) {
                selected[i].push(actor, &mut counts.repeated_ceremonies);
            }
        }
        for (round, entry) in played.iter_mut().zip(selected) {
            if let Some(actor) = entry.get() {
                round.ceremony = self
                    .classes
                    .get(&actor)
                    .and_then(Option::as_deref)
                    .and_then(|p| p.rsplit('.').next())
                    .map(str::to_owned);
                counts.unresolved_ceremonies += u64::from(round.ceremony.is_none());
            }
        }
        self.spike.finish(played, counts)?;
        self.table.awarded.extend(self.results.into_values());
        Ok(self.table)
    }
}
