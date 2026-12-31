#![forbid(unsafe_code)]

//! Native deaths retain their own identities. A hit supplies visual detail
//! only when the nearest window is unambiguous in both directions.

use crate::{
    actors::{Classes, Players},
    add,
    model::{Activity, Impact, Timeline},
    motion::point,
};
use smallvec::SmallVec;
use vrf_game::{Death, DeathIdentity, DeathLedger, DeathRound, IdentityStatus, scores};
use vrf_records::{FxHashMap, FxHashSet};

#[derive(PartialEq, Eq, Hash)]
struct Duel {
    start: u32,
    attacker: (u32, u32),
    target: (u32, u32),
}

type At = (u32, usize);

#[derive(Default)]
struct Window {
    hits: SmallVec<[At; 1]>,
    kills: SmallVec<[At; 1]>,
}

fn neighbors(rows: &[At], ms: u32) -> &[At] {
    let begin = rows.partition_point(|&(t, _)| t < ms.saturating_sub(100));
    let end = rows.partition_point(|&(t, _)| t <= ms.saturating_add(100));
    &rows[begin..end]
}

impl Window {
    fn attach(mut self, timeline: &mut Timeline) -> usize {
        self.hits.sort_unstable();
        self.kills.sort_unstable();
        let mut linked = 0;
        for &(time, row) in &self.kills {
            let source = match neighbors(&self.hits, time) {
                [] => continue,
                &[(t, i)] if neighbors(&self.kills, t).len() == 1 => i,
                _ => {
                    timeline.note("ambiguousKillDamage");
                    continue;
                }
            };
            if let Activity::Damage { impact: detail, .. } = timeline.events[source].action {
                if let Activity::Kill { impact, .. } = &mut timeline.events[row].action {
                    *impact = detail;
                    linked += 1;
                }
            }
        }
        linked
    }
}

fn confirmed_kills(score: &scores::History) -> FxHashSet<usize> {
    let mut confirmed = FxHashSet::default();
    for balance in &score.intervals {
        if balance.counter != scores::Counter::Kills
            || balance.observed_delta.is_none_or(|d| d <= 0)
        {
            continue;
        }
        let owner = balance.player_state_net_guid();
        for term in &balance.terms {
            if !matches!(term.kind, scores::Kind::Kill { .. }) {
                continue;
            }
            let Some(hit) = score.hits.get(term.hit) else {
                continue;
            };
            if hit.damage.damager_player_state == owner
                && hit
                    .damage
                    .kill_credit_player_state
                    .is_none_or(|p| p == owner)
                && hit.position.source.time_ms == balance.write.position.source.time_ms
            {
                confirmed.insert(term.hit);
            }
        }
    }
    confirmed
}

impl Timeline {
    fn combat_round(&self, time: u32) -> Option<u32> {
        let native = self.rounds[self.round_index(time)?].declared?;
        (native < time).then_some(native)
    }

    fn participant(&mut self, players: &Players, who: &DeathIdentity) -> Option<u32> {
        if who.status != IdentityStatus::Resolved {
            self.note(who.status.as_str());
            return None;
        }
        let id = who
            .player_state_net_guid
            .and_then(|state| players.pair(state, who.pawn.net_guid));
        if id.is_none() {
            self.note("unresolvedDeathRoster");
        }
        id
    }

    fn damage(
        &mut self,
        hit: &scores::Hit,
        players: &Players,
        classes: &Classes,
        duels: &mut FxHashMap<Duel, Window>,
    ) {
        let data = &hit.damage;
        let Some(target) = players.pair(hit.victim_player_state, data.character) else {
            self.note("unresolvedVictim");
            return;
        };
        let t = hit.position.source.time_ms;
        if data.killed_target {
            if let Some(start) = self.combat_round(t) {
                let duel = Duel {
                    start,
                    attacker: (data.event_instigator_pawn, data.damager_player_state),
                    target: (data.character, hit.victim_player_state),
                };
                duels
                    .entry(duel)
                    .or_default()
                    .hits
                    .push((t, self.events.len()));
            }
        }
        let attacker = players.state(data.damager_player_state);
        let credit = data
            .kill_credit_player_state
            .and_then(|s| players.state(s))
            .filter(|&p| data.killed_target && Some(p) != attacker);
        let weapon = if hit.bomb_explosion {
            Some("Spike")
        } else {
            classes
                .asset(data.equippable_used, t)
                .and_then(|a| a.weapon())
        };
        let contact = data.point.as_ref();
        let impact = Impact {
            at: contact.and_then(|p| point(p.impact_location.to_array())),
            weapon,
            region: ["normal", "head", "legs"]
                .get(usize::from(data.regional_damage))
                .copied(),
            zoomed: Some(data.equippable_used_zoomed),
            wallbang: contact.map(|p| p.wall_penetration),
        };
        self.emit(
            t,
            hit.fields.start,
            attacker,
            Activity::Damage {
                target,
                impact,
                amount: f64::from(data.damage_dealt),
                taken: (data.damage_taken >= 0.).then(|| f64::from(data.damage_taken)),
                credit,
                lethal: data.killed_target,
            },
        );
    }

    // A late positive kill balance can account for a missing or self killer.
    // Require one victim hit in [death, death + 50] and exactly one death
    // in the corresponding backward interval. It cannot supply hit flags.
    fn corrected_killer(
        &self,
        death: &Death,
        players: &Players,
        ledger: &DeathLedger,
        score: &scores::History,
        confirmed: &FxHashSet<usize>,
    ) -> Option<u32> {
        let DeathRound::Resolved(round) = death.round else {
            return None;
        };
        if self.combat_round(death.time_ms) != Some(round.time_ms) {
            return None;
        }
        let victim = death.victim.player_state_net_guid?;
        let mut candidates = score.hits.iter().enumerate().filter(|(_, hit)| {
            let t = hit.position.source.time_ms;
            hit.damage.killed_target
                && hit.victim_player_state == victim
                && hit.damage.character == death.victim.pawn.net_guid
                && t.checked_sub(death.time_ms).is_some_and(|n| n <= 50)
                && self.combat_round(t) == Some(round.time_ms)
        });
        let (index, hit) = candidates.next()?;
        if !confirmed.contains(&index) || candidates.next().is_some() {
            return None;
        }
        let clock = hit.position.source.time_ms;
        if ledger
            .deaths
            .iter()
            .filter(|d| {
                d.round == death.round
                    && d.victim.pawn.net_guid == death.victim.pawn.net_guid
                    && clock.checked_sub(d.time_ms).is_some_and(|n| n <= 50)
            })
            .nth(1)
            .is_some()
        {
            return None;
        }
        players.state(hit.damage.damager_player_state)
    }

    pub fn combat(
        &mut self,
        players: &Players,
        classes: &Classes,
        score: &scores::History,
        ledger: &DeathLedger,
    ) {
        // Each kill belongs to just one duel. Attaching hits changes only
        // that duel's existing events and adds to the diagnostic totals.
        let mut duels = FxHashMap::<Duel, Window>::default();
        if score.coverage.without_player != 0 {
            add(
                &mut self.diagnostics,
                "damageWithoutPlayer",
                score.coverage.without_player,
            );
        }
        for hit in &score.hits {
            self.damage(hit, players, classes, &mut duels);
        }
        let mut confirmed = None;
        for death in &ledger.deaths {
            let mut killer = self.participant(players, &death.killer);
            let target = self.participant(players, &death.victim);
            if killer.is_none() {
                self.note("unresolvedDeathKiller");
            }
            if target.is_none() {
                self.note("unresolvedDeathVictim");
            }
            if let (DeathRound::Resolved(round), Some(a), Some(b)) = (
                death.round,
                killer.and(death.killer.player_state_net_guid),
                target.and(death.victim.player_state_net_guid),
            ) {
                if self.combat_round(death.time_ms) == Some(round.time_ms) {
                    let duel = Duel {
                        start: round.time_ms,
                        attacker: (death.killer.pawn.net_guid, a),
                        target: (death.victim.pawn.net_guid, b),
                    };
                    duels
                        .entry(duel)
                        .or_default()
                        .kills
                        .push((death.time_ms, self.events.len()));
                }
            }
            if target.is_some() && (killer.is_none() || killer == target) {
                let confirmed = confirmed.get_or_insert_with(|| confirmed_kills(score));
                if let Some(id) = self
                    .corrected_killer(death, players, ledger, score, confirmed)
                    .filter(|&id| Some(id) != target)
                {
                    killer = Some(id);
                }
            }
            self.emit(
                death.time_ms,
                death.event_row_ordinal,
                killer,
                Activity::Kill {
                    target,
                    impact: Impact::default(),
                },
            );
        }
        let linked: usize = duels.into_values().map(|window| window.attach(self)).sum();
        if linked < ledger.deaths.len() {
            add(
                &mut self.diagnostics,
                "unmatchedKillDamage",
                (ledger.deaths.len() - linked) as u64,
            );
        }
    }
}

#[cfg(test)]
mod tests;
