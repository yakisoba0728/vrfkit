#![forbid(unsafe_code)]

//! Index report edges by reporter, target and round. Delayed reports
//! require a continuous slot and a quiet interval for all three roles.
use super::{
    Agreement, Assist, Context, Direction, Fatal, History, Interaction, Report, Tuple,
    claims::{credit, eligible, round},
    lives,
};
use crate::{RoundStart, scores::Hit};
use std::collections::{BTreeMap, BTreeSet};

type Pair = (u32, u32, u32);
type Claim = (Pair, u32);
type Link = (usize, usize);
type Rise = (u64, u32, bool);

#[derive(Default)]
pub(super) struct Index {
    // Only a unique rising edge can corroborate a pair.
    flags: BTreeMap<(u32, Pair, Direction), Option<Rise>>,
    tuples: BTreeMap<Claim, Vec<Link>>,
    history: BTreeMap<Pair, Vec<Link>>,
    parents: BTreeMap<u32, Vec<usize>>,
    deaths: BTreeMap<(u32, u32), usize>,
    claims: BTreeMap<Claim, usize>,
    timed: BTreeMap<(u32, Claim), usize>,
    breaks: BTreeSet<u64>,
}

impl Index {
    pub fn new(h: &History, starts: &[RoundStart]) -> Self {
        let mut index = Self::default();
        index.breaks.extend(&h.refused_reports);
        for (r, patch) in h.reports.iter().enumerate() {
            index.report(r, patch);
        }
        for hit in h.scores.hits.iter().filter(|h| eligible(h)) {
            let time = hit.position.source.time_ms;
            let Some(n) = round(starts, time) else {
                continue;
            };
            let victim = hit.victim_player_state;
            *index.deaths.entry((victim, n)).or_default() += 1;
            for item in hit.damage.assists.iter().flatten() {
                let key = ((item.values.player_state_net_guid, victim, n), credit(hit));
                *index.claims.entry(key).or_default() += 1;
                *index.timed.entry((time, key)).or_default() += 1;
            }
        }
        index
    }
    fn report(&mut self, r: usize, patch: &Report) {
        let row = patch.position.field_row_ordinal;
        let at = patch.position.source;
        let Some(author) = patch.reporter else {
            self.breaks.insert(row);
            return;
        };
        self.parents.entry(author).or_default().push(r);
        for (j, pair) in patch.interactions.iter().enumerate() {
            let Some(n) = pair.round_number else {
                self.breaks.insert(row);
                continue;
            };
            let Some(other) = pair.participant else {
                continue;
            };
            let key = (author, other, n);
            self.history.entry(key).or_default().push((r, j));
            for (side, edge) in [
                (Direction::Dealt, pair.dealt),
                (Direction::Received, pair.received),
            ] {
                if let Some(f) = edge.filter(|x| x.rising) {
                    self.flags
                        .entry((at.time_ms, key, side))
                        .and_modify(|v| *v = None)
                        .or_insert(Some((row, at.packet_id, f.flag_only)));
                }
            }
            if let Some((_, killer)) = pair.assist() {
                self.tuples.entry((key, killer)).or_default().push((r, j));
            }
        }
    }
    pub fn paired(&self, hit: &Hit, n: u32) -> bool {
        let at = hit.position.source;
        let edge = |a, b, d| {
            matches!(
                self.flags.get(&(at.time_ms, (a, b, n), d)),
                Some(Some((row, packet, true))) if *row >= hit.fields.end && *packet > at.packet_id
            )
        };
        let victim = hit.victim_player_state;
        let dealer = hit.damage.damager_player_state;
        edge(dealer, victim, Direction::Dealt) && edge(victim, dealer, Direction::Received)
    }
}

fn tuple(reports: &[Report], (report, interaction): Link, time: u32) -> Option<Tuple> {
    let parent = &reports[report];
    let (code, _) = parent.interactions[interaction].assist()?;
    Some(Tuple {
        report,
        interaction,
        code,
        parent_row: parent.position.field_row_ordinal,
        delay_ms: parent.position.source.time_ms.checked_sub(time)?,
    })
}
fn slot(pair: &Interaction) -> (u32, u32, u32, Option<u64>) {
    (
        pair.round_index,
        pair.report_index,
        pair.interaction_index,
        pair.participant_row,
    )
}

pub(super) struct Evidence<'a> {
    pub index: Index,
    pub history: &'a History,
    pub ctx: &'a Context,
    pub lives: &'a lives::History,
    pub starts: &'a [RoundStart],
}

impl Evidence<'_> {
    fn later(&self, hit: &Hit, key: Claim) -> Option<Tuple> {
        let ((player, victim, n), killer) = key;
        let idx = &self.index;
        if killer == 0
            || idx.claims.get(&key) != Some(&1)
            || idx.deaths.get(&(victim, n)) != Some(&1)
        {
            return None;
        }
        let &[link @ (r, j)] = idx.tuples.get(&key)?.as_slice() else {
            return None;
        };
        let reports = &self.history.reports;
        let after = &reports[r];
        let at = after.position;
        let begin = hit.fields.end;
        let end = at.field_row_ordinal;
        let damage = hit.position.source;
        if end < begin
            || at.source.packet_id <= damage.packet_id
            || at.source.time_ms <= damage.time_ms
            || round(self.starts, at.source.time_ms) != Some(n)
        {
            return None;
        }
        let before = |i: usize| reports[i].position.field_row_ordinal < begin;
        let parents = idx.parents.get(&player)?;
        if parents.get(parents.partition_point(|&i| before(i))) != Some(&r) {
            return None;
        }
        let edits = idx.history.get(&key.0)?;
        let pos = edits.partition_point(|&(i, _)| before(i)).checked_sub(1)?;
        let (i, k) = edits[pos];
        let old = &reports[i];
        let prior = old.position;
        if prior.source.actor_net_guid != at.source.actor_net_guid
            || prior.source.object_net_guid != at.source.object_net_guid
            || slot(&old.interactions[k]) != slot(&after.interactions[j])
            || idx
                .breaks
                .range(prior.field_row_ordinal + 1..=end)
                .next()
                .is_some()
        {
            return None;
        }
        let roles = [player, victim, killer];
        let hits = &self.history.scores.hits;
        if hits[hits.partition_point(|h| h.fields.start < begin)..]
            .iter()
            .take_while(|h| h.fields.start < end)
            .any(|h| {
                roles.contains(&h.victim_player_state)
                    || roles.contains(&h.damage.damager_player_state)
            })
        {
            return None;
        }
        let calls = self.lives.calls();
        if calls[calls.partition_point(|c| c.position.field_row_ordinal < begin)..]
            .iter()
            .take_while(|c| c.position.field_row_ordinal < end)
            .any(|c| {
                c.target
                    .is_none_or(|t| roles.contains(&t.player_state_net_guid))
            })
        {
            return None;
        }
        tuple(reports, link, damage.time_ms)
    }
    pub fn assistant(&self, hit: &Hit, death: &Fatal, player: u32, code: u8) -> Assist {
        let at = hit.position.source;
        let team = |id| {
            let side = self.history.scores.sides.get(&id)?;
            (side.position.field_row_ordinal < hit.fields.start
                && side.position.precedes(hit.position)
                && self.ctx.actors().get(id)?.active(at))
            .then_some(side.team)
        };
        let opposed_credit = team(player).zip(team(death.victim)).map(|(a, b)| a != b);
        let mut result = Assist {
            player_state: player,
            rpc_type: code,
            opposed_credit,
            report: Agreement::Missing,
            delayed: None,
        };
        let Some(n) = death.round_number else {
            return result;
        };
        let key = ((player, death.victim, n), credit(hit));
        let reports = &self.history.reports;
        let mut current = self
            .index
            .tuples
            .get(&key)
            .into_iter()
            .flatten()
            .copied()
            .filter(|&(r, _)| reports[r].position.source.time_ms == at.time_ms);
        if let Some(link) = current.next() {
            let candidate = tuple(reports, link, at.time_ms).filter(|t| {
                current.next().is_none()
                    && self.index.timed.get(&(at.time_ms, key)) == Some(&1)
                    && t.parent_row >= hit.fields.end
                    && reports[t.report].position.source.packet_id > at.packet_id
            });
            result.report = match candidate {
                None => Agreement::Ambiguous,
                Some(t) if t.code == code => Agreement::Agrees(t),
                Some(t) => Agreement::Conflict(t),
            };
        } else if death.verified_owner.is_some() && opposed_credit == Some(true) {
            result.delayed = self.later(hit, key);
        }
        result
    }
}
