//! Native deaths keep their own identities even when a damage event is nearby.

use super::{Classes, Counters, Event, Players, Timeline, count, motion::spatial};
use crate::gameplay::{DeathIdentity, DeathLedger, DeathRound, IdentityStatus, scores};
use std::collections::{BTreeMap, BTreeSet};

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Pair {
    round_start: u32,
    killer: (u32, u32),
    victim: (u32, u32),
}

type Stamp = (u32, usize);

#[derive(Default)]
struct Candidates {
    hits: Vec<Stamp>,
    kills: Vec<Stamp>,
}

fn nearby(rows: &[Stamp], t: u32) -> &[Stamp] {
    let lo = rows.partition_point(|r| r.0 < t.saturating_sub(100));
    let hi = rows.partition_point(|r| r.0 <= t.saturating_add(100));
    &rows[lo..hi]
}

impl Candidates {
    fn attach(mut self, out: &mut Timeline) -> usize {
        self.hits.sort_unstable();
        self.kills.sort_unstable();
        let mut matched = 0;
        for &(t, kill) in &self.kills {
            let hit = match nearby(&self.hits, t) {
                &[(time, i)] if nearby(&self.kills, time).len() == 1 => i,
                [] => continue,
                _ => {
                    count(&mut out.diagnostics, "ambiguousKillDamage", 1);
                    continue;
                }
            };
            // All damage events precede the native kills until the final sort.
            let (before, tail) = out.events.split_at_mut(kill);
            let damage = &before[hit];
            let event = &mut tail[0];
            event.weapon = damage.weapon;
            event.at = damage.at;
            event.head = damage.head;
            event.hit_region = damage.hit_region;
            event.zoomed = damage.zoomed;
            event.wallbang = damage.wallbang;
            matched += 1;
        }
        matched
    }
}

impl Players {
    fn participant(&self, who: &DeathIdentity, diag: &mut Counters) -> Option<u32> {
        if who.status != IdentityStatus::Resolved {
            count(diag, who.status.as_str(), 1);
            return None;
        }
        let p = who.player_state_net_guid.and_then(|s| self.state(s));
        if p.is_none() || p != self.body(who.pawn.net_guid) {
            count(diag, "unresolvedDeathRoster", 1);
            return None;
        }
        p
    }
}

impl Timeline {
    fn combat_round(&self, time: u32) -> Option<u32> {
        let i = self.rounds.partition_point(|r| r.start <= time);
        let round = self.rounds.get(i.checked_sub(1)?)?;
        let native = round.native_start?;
        (native < time && u64::from(time) < round.end).then_some(native)
    }

    pub(super) fn combat(
        &mut self,
        players: &Players,
        classes: &Classes,
        score: &scores::History,
        ledger: &DeathLedger,
    ) {
        let mut pairs = BTreeMap::<Pair, Candidates>::new();
        if score.coverage.without_player > 0 {
            count(
                &mut self.diagnostics,
                "damageWithoutPlayer",
                score.coverage.without_player,
            );
        }
        for hit in &score.hits {
            let d = &hit.damage;
            let Some(target) = players
                .body(d.character)
                .filter(|&p| Some(p) == players.state(hit.victim_player_state))
            else {
                count(&mut self.diagnostics, "unresolvedVictim", 1);
                continue;
            };
            let point = d.point.as_ref();
            let t = hit.position.source.time_ms;
            if d.killed_target {
                if let Some(round_start) = self.combat_round(t) {
                    let key = Pair {
                        round_start,
                        killer: (d.event_instigator_pawn, d.damager_player_state),
                        victim: (d.character, hit.victim_player_state),
                    };
                    pairs
                        .entry(key)
                        .or_default()
                        .hits
                        .push((t, self.events.len()));
                }
            }
            let p = players.state(d.damager_player_state);
            let credit = d
                .kill_credit_player_state
                .and_then(|s| players.state(s))
                .filter(|&who| d.killed_target && Some(who) != p);
            // Regional damage distinguishes head and normal hits even on the same bone.
            let hit_region = ["normal", "head", "legs"]
                .get(usize::from(d.regional_damage))
                .copied();
            self.events.push(Event {
                kind: "damage",
                p,
                credit,
                target: Some(target),
                ordinal: hit.fields.start,
                t,
                weapon: if hit.bomb_explosion {
                    Some("Spike")
                } else {
                    classes.weapon(d.equippable_used, t)
                },
                amount: Some(d.damage_dealt.into()),
                taken: (d.damage_taken >= 0.).then_some(d.damage_taken.into()),
                zoomed: Some(d.equippable_used_zoomed),
                lethal: Some(d.killed_target),
                at: point
                    .map(|p| p.impact_location.to_array())
                    .filter(|a| a.iter().copied().all(spatial)),
                wallbang: point.map(|p| p.wall_penetration),
                head: hit_region.map(|label| label == "head"),
                hit_region,
                ..Default::default()
            });
        }
        let matched_credits: BTreeSet<usize> = score
            .intervals
            .iter()
            .filter(|i| {
                i.counter == scores::Counter::Kills && i.observed_delta.is_some_and(|d| d > 0)
            })
            .flat_map(|i| {
                let source = i.player_state_net_guid();
                i.terms.iter().filter_map(move |term| {
                    let scores::Kind::Kill { .. } = term.kind else {
                        return None;
                    };
                    let hit = score.hits.get(term.hit)?;
                    (hit.damage.damager_player_state == source
                        && hit.damage.kill_credit_player_state.unwrap_or(source) == source
                        && i.write.position.source.time_ms == hit.position.source.time_ms)
                        .then_some(term.hit)
                })
            })
            .collect();
        let first_kill = self.events.len();
        for d in &ledger.deaths {
            let p = players.participant(&d.killer, &mut self.diagnostics);
            let target = players.participant(&d.victim, &mut self.diagnostics);
            if p.is_none() {
                count(&mut self.diagnostics, "unresolvedDeathKiller", 1);
            }
            if target.is_none() {
                count(&mut self.diagnostics, "unresolvedDeathVictim", 1);
            }
            if let (DeathRound::Resolved(round), Some(killer), Some(victim)) = (
                d.round,
                p.and(d.killer.player_state_net_guid),
                target.and(d.victim.player_state_net_guid),
            ) {
                if self.combat_round(d.time_ms) == Some(round.time_ms) {
                    let key = Pair {
                        round_start: round.time_ms,
                        killer: (d.killer.pawn.net_guid, killer),
                        victim: (d.victim.pawn.net_guid, victim),
                    };
                    pairs
                        .entry(key)
                        .or_default()
                        .kills
                        .push((d.time_ms, self.events.len()));
                }
            }
            self.events.push(Event {
                kind: "kill",
                p,
                target,
                t: d.time_ms,
                ordinal: d.event_row_ordinal,
                ..Default::default()
            });
        }
        for (index, d) in ledger.deaths.iter().enumerate() {
            let event = &self.events[first_kill + index];
            if event.target.is_none() || (event.p.is_some() && event.p != event.target) {
                continue;
            }
            let Some(victim) = d.victim.player_state_net_guid else {
                continue;
            };
            let DeathRound::Resolved(round) = d.round else {
                continue;
            };
            if self.combat_round(d.time_ms) != Some(round.time_ms) {
                continue;
            }
            let hits: Vec<_> = score
                .hits
                .iter()
                .enumerate()
                .filter(|(_, h)| {
                    let stamp = h.position.source.time_ms;
                    h.damage.killed_target
                        && h.damage.character == d.victim.pawn.net_guid
                        && h.victim_player_state == victim
                        && stamp >= d.time_ms
                        && stamp - d.time_ms <= 50
                        && self.combat_round(stamp) == Some(round.time_ms)
                })
                .collect();
            let &[(id, hit)] = hits.as_slice() else {
                continue;
            };
            if !matched_credits.contains(&id) {
                continue;
            }
            let stamp = hit.position.source.time_ms;
            let deaths = ledger
                .deaths
                .iter()
                .filter(|other| {
                    other.round == d.round
                        && other.victim.pawn.net_guid == d.victim.pawn.net_guid
                        && other.time_ms <= stamp
                        && stamp - other.time_ms <= 50
                })
                .count();
            if deaths != 1 {
                continue;
            }
            let Some(actor) = players.state(hit.damage.damager_player_state) else {
                continue;
            };
            if Some(actor) != event.target {
                self.events[first_kill + index].p = Some(actor);
            }
        }
        let matched: usize = pairs.into_values().map(|c| c.attach(self)).sum();
        if matched < ledger.deaths.len() {
            count(
                &mut self.diagnostics,
                "unmatchedKillDamage",
                (ledger.deaths.len() - matched) as u64,
            );
        }
    }
}
