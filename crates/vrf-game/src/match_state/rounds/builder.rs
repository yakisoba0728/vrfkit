#![forbid(unsafe_code)]

use super::{
    AresRoundOutcome, PhaseTransition, PlayedRound, RoundTable, RoundWin, Unique, locate, skirmish,
};
use crate::{
    MatchError, RoundPhase, events::decode_phase, groups, identity::checked_guid, spike_summary,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use vrf_engine::ReplayRecords;
use vrf_records::{ActorRecord, FieldRecord};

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
            skirmish::results(rows, index, branch.ok_or(MatchError::Incomplete)?)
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
                    RoundMode::Skirmish => skirmish::phase(row)?,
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
