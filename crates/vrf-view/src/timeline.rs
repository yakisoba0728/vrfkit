#![forbid(unsafe_code)]

//! Half-open round intervals and public events derived from completed
//! histories. Missing phases do not create a synthetic live clock.

use crate::{
    ViewError,
    actors::Players,
    add,
    model::{Activity, Change, Round, Shot, Timeline},
    motion::point,
};
use vrf_decode::wire::{EffectError, Error as WireError, Route};
use vrf_game::{
    AresRoundOutcome, PlayedRound, RoundTable, Team, abilities, blinds, economy, firing, lives,
    scores, ultimates,
};

#[cfg(test)]
mod shots;

fn opening(round: &PlayedRound) -> u32 {
    let start = round.declaration.map(|d| d.time_ms).or(round.start_ms);
    match (round.reset_ms, start) {
        (Some(reset), Some(start)) if reset <= start => reset,
        (_, Some(start)) => start,
        (reset, None) => reset.unwrap_or(round.open_ms),
    }
}

impl Timeline {
    pub fn rounds(
        &mut self,
        table: &RoundTable,
        players: &Players,
        first: u32,
        final_end: u64,
    ) -> Result<(), ViewError> {
        if table.played.is_empty() && table.starts.is_empty() {
            self.note("unsegmented");
            self.rounds.push(Round {
                number: 1,
                start: first,
                end: final_end.max(u64::from(first) + 1),
                ..Round::default()
            });
            return Ok(());
        }
        let native: Vec<_>;
        let played = if table.played.is_empty() {
            self.note("missingRoundPhases");
            native = table
                .starts
                .iter()
                .map(|&declaration| PlayedRound {
                    declaration: Some(declaration),
                    open_ms: declaration.time_ms,
                    ..PlayedRound::default()
                })
                .collect();
            &native
        } else {
            &table.played
        };
        for (index, round) in played.iter().enumerate() {
            let start = opening(round);
            let end = played.get(index + 1).map_or_else(
                || final_end.max(u64::from(start) + 1),
                |next| u64::from(opening(next)),
            );
            let declared = round.declaration.map(|d| d.time_ms);
            if u64::from(start) >= end || declared.is_some_and(|t| u64::from(t) >= end) {
                return Err(ViewError::Rounds);
            }
            let within = |t: &u32| *t >= start && u64::from(*t) < end;
            let live = round.buy_end_ms.filter(within);
            let post = round
                .post_round_ms
                .filter(|t| within(t) && *t >= live.unwrap_or(start));
            if (live, post) != (round.buy_end_ms, round.post_round_ms) {
                self.note("invalidPhaseOrder");
            }
            let win = round.win.as_ref();
            let award = win.map(|w| w.result == AresRoundOutcome::Surrendered);
            let result = win.map(|w| match w.result {
                AresRoundOutcome::Detonate => "detonation",
                other => other.as_str(),
            });
            self.rounds.push(Round {
                number: index + 1,
                source_number: round.round_number(),
                declared,
                start,
                end,
                live,
                post,
                attack: win.and_then(|w| w.attacker_team()).map(Team::as_str),
                winner: win.map(|w| w.winning_team.as_str()),
                result,
                score_award: award,
                has_played_result: award.map(|v| !v),
                loadouts: vec![],
            });
            self.spike(&round.spike, players);
        }
        add(
            &mut self.diagnostics,
            "unplayedAwards",
            table.awarded.len() as u64,
        );
        Ok(())
    }

    pub fn round_index(&self, t: u32) -> Option<usize> {
        let i = self
            .rounds
            .partition_point(|r| r.start <= t)
            .checked_sub(1)?;
        (u64::from(t) < self.rounds[i].end).then_some(i)
    }

    pub fn revivals(&mut self, players: &Players, history: &lives::History) {
        for (route, key) in [
            (Route::Resurrect, "unknownRevive"),
            (Route::ResetForRespawn, "unknownReset"),
        ] {
            let counts = history.wire.get(route);
            if counts.observed > counts.decoded {
                add(&mut self.diagnostics, key, counts.observed - counts.decoded);
            }
        }
        for call in history.calls() {
            let lives::Event::Resurrect { caster, .. } = call.event else {
                continue;
            };
            let t = call.position.source.time_ms;
            let Some(id) = call.target.and_then(|body| players.bound(body)) else {
                self.uncertain.push(t);
                self.note("unknownRevive");
                continue;
            };
            let caster = caster.and_then(|body| players.bound(body));
            if caster.is_none() {
                self.note("unknownReviver");
            }
            self.emit(
                t,
                call.position.field_row_ordinal,
                Some(id),
                Activity::Revive { caster },
            );
        }
    }

    pub fn counters(
        &mut self,
        players: &Players,
        score: &scores::History,
        money: &economy::History,
        ultimates: &ultimates::History,
    ) {
        for row in money
            .writes()
            .filter(|w| w.credit == economy::Credit::Money)
        {
            if let Some(id) = players.state(row.source.actor_net_guid) {
                self.state(
                    row.source.time_ms,
                    row.field_row_ordinal,
                    id,
                    Change::Credits(row.value),
                );
            }
        }
        for interval in score
            .intervals
            .iter()
            .filter(|i| i.counter == scores::Counter::Assists)
        {
            if let Some(id) = players.state(interval.player_state_net_guid()) {
                let row = interval.write;
                self.state(
                    row.position.source.time_ms,
                    row.position.field_row_ordinal,
                    id,
                    Change::Assists(row.value),
                );
            }
        }
        add(
            &mut self.diagnostics,
            "ultimateMarkers",
            ultimates.uses.len() as u64,
        );
        for (&state, history) in &ultimates.players {
            let Some(id) = players.state(state) else {
                continue;
            };
            for step in history.steps() {
                if let Some(row) = step.held {
                    self.state(
                        step.time_ms,
                        row.position.field_row_ordinal,
                        id,
                        Change::Ult(row.value),
                    );
                }
            }
            let mut active = None;
            for flag in history.flags() {
                let t = flag.position.source.time_ms;
                match (flag.active, active) {
                    (true, None) => {
                        active = Some(self.events.len());
                        self.emit(
                            t,
                            flag.position.field_row_ordinal,
                            Some(id),
                            Activity::Ultimate(None),
                        );
                    }
                    (false, Some(i)) => {
                        self.events[i].action = Activity::Ultimate(Some(t));
                        active = None;
                    }
                    _ => {}
                }
            }
        }
    }

    pub fn blinds(&mut self, players: &Players, history: &blinds::History) {
        if history.updates().is_empty() {
            self.note("missingBlindUpdates");
        }
        for blind in history.lifetimes() {
            let Some(target) = players.body(blind.first.source.actor_net_guid) else {
                self.note("unassignedBlind");
                continue;
            };
            let agent = blind
                .causing_class
                .and_then(|class| class.ability)
                .map(|a| a.agent.codename());
            let end = blind.end.map(|e| e.source.time_ms);
            if agent.is_none() {
                self.note("unknownBlindClass");
            }
            if end.is_none() {
                self.note("openBlind");
            }
            self.emit(
                blind.first.source.time_ms,
                blind.first.field_row_ordinal,
                None,
                Activity::Blind { target, agent, end },
            );
        }
    }

    pub fn shots(&mut self, players: &Players, history: firing::History) {
        if !history.supported || history.plays.observed == 0 {
            self.note("missingLocationPlays");
        }
        for refused in history.refusals() {
            self.note(match refused.reason {
                firing::Reason::Actor => "unresolvedShooter",
                firing::Reason::Wire(WireError::ContinuousEffect(EffectError::LocationProfile)) => {
                    "unmeasuredLocationProfile"
                }
                _ => "refusedLocationPlay",
            });
        }
        for row in history.into_shots() {
            let params = row.parameters;
            let Some(id) = players.pair(params.player_state_net_guid, params.character_net_guid)
            else {
                self.note("unresolvedShooter");
                continue;
            };
            add(
                &mut self.diagnostics,
                "projectiles",
                row.vectors.len() as u64,
            );
            let shot = Shot {
                at: point(row.location.to_array()),
                vectors: row.vectors,
                count: params.projectile_count,
                ammo: params.ammo_remaining,
                burst: params.burst_shot_number,
                weapon: row.weapon,
            };
            self.emit(
                row.position.source.time_ms,
                row.position.field_row_ordinal,
                Some(id),
                Activity::Shot(Box::new(shot)),
            );
        }
    }

    pub fn casts(&mut self, players: &Players, history: &abilities::History, table: &RoundTable) {
        for (index, cast) in history.casts().iter().enumerate() {
            let frame = &history.frames()[cast.first];
            let player = frame
                .source
                .and_then(|s| players.state(s.player_state_net_guid));
            let placement = player.and_then(|id| {
                let clock = history.cast_clock(index, table)?;
                self.cast_time(clock).map(|t| (id, t))
            });
            if let Some((id, t)) = placement {
                let values = &frame.values;
                let action = Activity::Ability {
                    at: point(values.location.value.to_array()),
                    slot: values.slot.value,
                };
                self.emit(t, values.cast_time.ordinal, Some(id), action);
                self.note("estimatedCastTime");
            } else {
                self.note("unplacedCast");
            }
        }
    }

    fn cast_time(&mut self, clock: abilities::CastClock) -> Option<u32> {
        let Some(t) = clock.agreed_ms() else {
            self.note(match (clock.reported, clock.buy_end) {
                (Some(a), Some(b)) if a.origin_ms != b.origin_ms => "ambiguousCastClock",
                (Some(_), Some(_)) => "invalidCastOffset",
                _ => "missingCastTransition",
            });
            return None;
        };
        let round = self.rounds.get(clock.round_ordinal)?;
        (round.source_number == Some(clock.round_number)
            && round.live == Some(clock.buy_end?.origin_ms)
            && t >= round.start
            && u64::from(t) < round.end)
            .then_some(t)
    }
}

#[cfg(test)]
mod tests;
