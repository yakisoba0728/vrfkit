//! Check three independent candidate graphs before comparing instigators,
//! amounts, damage regions or assist codes. Keep failed joins inspectable.
use super::{
    Agreement, Assist, Association, Cause, Context, Direction, Fatal, History, Interaction, Issue,
    MatchSummary, Report, Side, Source, Tuple, lives,
    reports::Reports,
    scores::{self, Hit, Suppression},
    signals::Signals,
};
use crate::{
    PacketSchema,
    gameplay::{
        DeathRound, IdentityStatus, KillObservation, RoundStart, review::Cursor,
        summary::association::associate,
    },
};
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn volume(schema: PacketSchema<'_>, id: u32) -> bool {
    fn registered(schema: PacketSchema<'_>, id: u32) -> Option<()> {
        let (name, Some(level)) = schema.guid(id)? else {
            return None;
        };
        let ("PersistentLevel", Some(world)) = schema.guid(level)? else {
            return None;
        };
        let (map, Some(package)) = schema.guid(world)? else {
            return None;
        };
        let (path, None) = schema.guid(package)? else {
            return None;
        };
        (name.starts_with("BP_PlayerKillVolume_InfinityFallDamage")
            && [id, level, world, package].into_iter().all(|v| v & 1 == 1)
            && !map.is_empty()
            && path.starts_with("/Game/"))
        .then_some(())
    }
    registered(schema, id).is_some()
}

fn eligible(hit: &Hit) -> bool {
    hit.victim_spawn.is_some() && hit.damage.killed_target && hit.damage.damage_type != 0
}

fn round(starts: &[RoundStart], time: u32) -> Option<u32> {
    match DeathRound::at(starts, time) {
        DeathRound::Resolved(r) => Some(r.round_number),
        _ => None,
    }
}

fn relation(hit: &Hit) -> Side {
    let dealer = hit.damage.damager_player_state;
    if dealer == 0 {
        return Side::Null;
    }
    match hit.prior_opposition {
        Some(true) if dealer != hit.victim_player_state => Side::Opposed,
        Some(false) if dealer == hit.victim_player_state => Side::SamePlayer,
        Some(false) => Side::Friendly,
        _ => Side::Unknown,
    }
}

fn cause(hit: &Hit, volumes: &BTreeSet<(u32, u32)>) -> Cause {
    if hit.bomb_explosion {
        return Cause::Blast;
    }
    if hit.suppression != Some(Suppression::FallDamage) {
        return Cause::Other;
    }
    match hit.damage.damage_causer {
        0 => Cause::FallNull,
        id if volumes.contains(&(hit.position.source.packet_id, id)) => Cause::FallVolume,
        _ => Cause::FallOther,
    }
}

fn credit(hit: &Hit) -> u32 {
    hit.damage
        .kill_credit_player_state
        .unwrap_or(hit.damage.damager_player_state)
}

fn compare_assisters(mut rpc: Vec<u32>, mut array: Vec<u32>) -> Option<Issue> {
    if rpc == array {
        return None;
    }
    rpc.sort_unstable();
    array.sort_unstable();
    Some(if rpc == array {
        Issue::AssisterOrder
    } else {
        Issue::AssisterMembership
    })
}

fn compare(hit: &Hit, death: &mut Fatal, observation: Option<&KillObservation>) {
    let Some(obs) = observation else {
        if death.claim != Association::Missing && death.claim != Association::Ineligible
            || death.side == Side::Opposed
        {
            death.checks.push(Issue::MissingElement);
        }
        return;
    };
    let row = &obs.update;
    let d = &hit.damage;
    if death.claim.index().is_none() {
        death.checks.push(Issue::AmbiguousClaim);
    } else if death.claim.index() != death.victim_join.index() {
        death.checks.push(Issue::DifferentElement);
    }
    let owner = row.source.actor_net_guid;
    death.owner = Some(owner);
    if owner == 0 || owner != death.dealer || owner != credit(hit) {
        death.checks.push(Issue::Owner);
    }
    if row.source.time_ms != hit.position.source.time_ms
        || row.source.packet_id <= hit.position.source.packet_id
        || obs.parent_row_ordinal < hit.fields.end
        || row.damage_type.map(|r| r.net_guid) != Some(d.damage_type)
        || row.victim.map(|r| r.net_guid) != Some(death.victim)
        || row.round_number != death.round_number.map(i64::from)
    {
        death.checks.push(Issue::Coordinates);
    }
    if row.damage_taken != Some(f64::from(d.damage_taken))
        || row.damage_region != Some(i64::from(d.regional_damage))
    {
        death.checks.push(Issue::Damage);
    }
    if let Some(issue) = compare_assisters(
        d.assists
            .iter()
            .flatten()
            .map(|a| a.values.player_state_net_guid)
            .collect(),
        row.assisting_players.iter().map(|a| a.net_guid).collect(),
    ) {
        death.checks.push(issue);
    }
}

type Key = (u32, u32, u32, u32);
type Pair = (u32, u32, u32);
type ReportIndex = (usize, usize);
type Flags = BTreeMap<(u32, Pair, Direction), Vec<(u64, u32, bool)>>;

#[derive(Default)]
struct Index {
    flags: Flags,
    tuples: BTreeMap<Key, Vec<ReportIndex>>,
    histories: BTreeMap<Pair, Vec<ReportIndex>>,
    parents: BTreeMap<u32, Vec<usize>>,
    deaths: BTreeMap<(u32, u32), usize>,
    by_round: BTreeMap<Key, usize>,
    marks: BTreeMap<(u32, Key), usize>,
    calls: BTreeMap<(u32, u32), Vec<usize>>,
    broken: Vec<u64>,
}

impl Index {
    fn new(history: &History, starts: &[RoundStart]) -> Self {
        let mut index = Self {
            broken: history.refused_reports.clone(),
            ..Self::default()
        };
        for (n, report) in history.reports.iter().enumerate() {
            let at = report.position;
            let Some(who) = report.reporter else {
                index.broken.push(at.field_row_ordinal);
                continue;
            };
            index.parents.entry(who).or_default().push(n);
            for (j, pair) in report.interactions.iter().enumerate() {
                let Some(number) = pair.round_number else {
                    index.broken.push(at.field_row_ordinal);
                    continue;
                };
                let Some(peer) = pair.participant else {
                    continue;
                };
                let key = (who, peer, number);
                index.histories.entry(key).or_default().push((n, j));
                for (direction, flag) in [
                    (Direction::Dealt, pair.dealt),
                    (Direction::Received, pair.received),
                ] {
                    if let Some(flag) = flag.filter(|v| v.rising) {
                        index
                            .flags
                            .entry((at.source.time_ms, key, direction))
                            .or_default()
                            .push((at.field_row_ordinal, at.source.packet_id, flag.flag_only));
                    }
                }
                if let Some((_, killer)) = pair.assist() {
                    index
                        .tuples
                        .entry((who, peer, number, killer))
                        .or_default()
                        .push((n, j));
                }
            }
        }
        for hit in history.scores.hits.iter().filter(|h| eligible(h)) {
            let time = hit.position.source.time_ms;
            let Some(number) = round(starts, time) else {
                continue;
            };
            let target = hit.victim_player_state;
            *index.deaths.entry((target, number)).or_default() += 1;
            for item in hit.damage.assists.iter().flatten() {
                let key = (
                    item.values.player_state_net_guid,
                    target,
                    number,
                    credit(hit),
                );
                *index.by_round.entry(key).or_default() += 1;
                *index.marks.entry((time, key)).or_default() += 1;
            }
        }
        for (i, call) in history.notifications.iter().enumerate() {
            index
                .calls
                .entry((call.position.source.time_ms, call.victim_net_guid))
                .or_default()
                .push(i);
        }
        index
    }

    fn paired(&self, hit: &Hit, number: u32) -> bool {
        let flag = |who, target, side| {
            let key = (hit.position.source.time_ms, (who, target, number), side);
            self.flags.get(&key).is_some_and(|v|matches!(v.as_slice(),
                [(row,packet,true)] if *row>=hit.fields.end && *packet>hit.position.source.packet_id))
        };
        let (dealer, victim) = (hit.damage.damager_player_state, hit.victim_player_state);
        flag(dealer, victim, Direction::Dealt) && flag(victim, dealer, Direction::Received)
    }

    fn notification(&self, cursor: &Cursor<'_>, hit: &Hit, history: &History) -> Option<usize> {
        let at = hit.position.source;
        let &[index] = self
            .calls
            .get(&(at.time_ms, hit.damage.character))?
            .as_slice()
        else {
            return None;
        };
        let call = &history.notifications[index];
        let source = cursor.source(call.position.source.actor_net_guid, at);
        (call.fields.end <= hit.fields.start
            && source == call.source
            && source.player() == Some(hit.damage.damager_player_state))
        .then_some(index)
    }
}

fn tuple(reports: &[Report], (i, j): ReportIndex, time: u32) -> Option<Tuple> {
    let report = &reports[i];
    let (code, _) = report.interactions[j].assist()?;
    Some(Tuple {
        report: i,
        interaction: j,
        parent_row: report.position.field_row_ordinal,
        code,
        delay_ms: report.position.source.time_ms.checked_sub(time)?,
    })
}

fn slot(entry: &Interaction) -> (u32, u32, u32, Option<u64>) {
    (
        entry.round_index,
        entry.report_index,
        entry.interaction_index,
        entry.participant_row,
    )
}

struct Evidence<'a> {
    history: &'a History,
    game: &'a MatchSummary,
    lives: &'a lives::History,
    context: &'a Context,
    index: &'a Index,
}

impl Evidence<'_> {
    fn delayed(&self, hit: &Hit, key: Key) -> Option<Tuple> {
        let (who, target, number, killer) = key;
        if killer == 0
            || self.index.by_round.get(&key) != Some(&1)
            || self.index.deaths.get(&(target, number)) != Some(&1)
        {
            return None;
        }
        let &[link @ (n, j)] = self.index.tuples.get(&key)?.as_slice() else {
            return None;
        };
        let reports = &self.history.reports;
        let report = &reports[n];
        let at = report.position;
        let start = hit.fields.end;
        if at.field_row_ordinal < start
            || at.source.packet_id <= hit.position.source.packet_id
            || at.source.time_ms <= hit.position.source.time_ms
            || round(&self.game.rounds.starts, at.source.time_ms) != Some(number)
        {
            return None;
        }
        let history = self.index.histories.get(&(who, target, number))?;
        let at_hit =
            history.partition_point(|&(i, _)| reports[i].position.field_row_ordinal < start);
        let &(old, k) = history.get(at_hit.checked_sub(1)?)?;
        let earlier = &reports[old];
        if earlier.position.source.actor_net_guid != at.source.actor_net_guid
            || earlier.position.source.object_net_guid != at.source.object_net_guid
            || slot(&earlier.interactions[k]) != slot(&report.interactions[j])
            || self
                .index
                .broken
                .iter()
                .any(|&i| i > earlier.position.field_row_ordinal && i <= at.field_row_ordinal)
        {
            return None;
        }
        let parents = self.index.parents.get(&who)?;
        if parents.get(parents.partition_point(|&i| reports[i].position.field_row_ordinal < start))
            != Some(&n)
        {
            return None;
        }
        let roles = [who, target, killer];
        let during = start..at.field_row_ordinal;
        if self.history.scores.hits.iter().any(|h| {
            during.contains(&h.fields.start)
                && (roles.contains(&h.victim_player_state)
                    || roles.contains(&h.damage.damager_player_state))
        }) || self.lives.calls().iter().any(|c| {
            during.contains(&c.position.field_row_ordinal)
                && c.target
                    .is_none_or(|target| roles.contains(&target.player_state_net_guid))
        }) {
            return None;
        }
        tuple(reports, link, hit.position.source.time_ms)
    }

    fn assistant(&self, hit: &Hit, death: &Fatal, who: u32, code: u8) -> Assist {
        let at = hit.position.source;
        let side = |id| {
            let side = self.history.scores.sides.get(&id)?;
            (side.position.field_row_ordinal < hit.fields.start
                && side.position.precedes(hit.position)
                && self.context.actors().get(id)?.active(at))
            .then_some(side.team)
        };
        let opposed = side(who).zip(side(death.victim)).map(|(a, b)| a != b);
        let mut result = Assist {
            player_state: who,
            rpc_type: code,
            opposed_credit: opposed,
            report: Agreement::Missing,
            delayed: None,
        };
        let Some(number) = death.round_number else {
            return result;
        };
        let key = (who, death.victim, number, credit(hit));
        let reports = &self.history.reports;
        let mut matching = self
            .index
            .tuples
            .get(&key)
            .into_iter()
            .flatten()
            .copied()
            .filter(|&(n, _)| reports[n].position.source.time_ms == at.time_ms);
        if let Some(link) = matching.next() {
            let candidate = tuple(reports, link, at.time_ms);
            result.report = match candidate {
                Some(t)
                    if matching.next().is_none()
                        && self.index.marks.get(&(at.time_ms, key)) == Some(&1)
                        && t.parent_row >= hit.fields.end
                        && reports[t.report].position.source.packet_id > at.packet_id =>
                {
                    if t.code == code {
                        Agreement::Agrees(t)
                    } else {
                        Agreement::Conflict(t)
                    }
                }
                _ => Agreement::Ambiguous,
            };
        } else if death.verified_owner.is_some() && opposed == Some(true) {
            result.delayed = self.delayed(hit, key);
        }
        result
    }
}

impl Evidence<'_> {
    fn check(&self, cursor: &Cursor<'_>, death: &mut Fatal) {
        let hit = &self.history.scores.hits[death.hit];
        let d = &hit.damage;
        let event = death.native.index().map(|i| &self.game.ledger.deaths[i]);
        if event.is_none_or(|e|e.victim.pawn.net_guid!=d.character || e.killer.pawn.net_guid!=d.event_instigator_pawn
            || e.victim.status!=IdentityStatus::Resolved || e.victim.player_state_net_guid!=Some(death.victim)
            || !matches!(e.round,DeathRound::Resolved(start) if Some(start.round_number)==death.round_number)) {
            death.checks.push(Issue::Native);
        }
        if credit(hit) != death.dealer {
            death.checks.push(Issue::Credit);
        }
        if death.side == Side::Unknown
            || (death.victim_join.index().is_some() && death.side != Side::Opposed)
        {
            death.checks.push(Issue::Opposition);
        }
        let source = death.source.player();
        if matches!(death.source, Source::Unresolved { .. })
            || (d.event_instigator_pawn == 0 && death.dealer != 0)
            || cursor
                .body(death.victim, hit.position.source)
                .is_none_or(|body| body.character_net_guid != d.character)
        {
            death.checks.push(Issue::Source);
        } else if d.event_instigator_pawn != 0 && source != Some(death.dealer) {
            let valid = matches!(death.cause, Cause::FallVolume | Cause::FallNull)
                && d.point.is_none()
                && matches!(death.source, Source::Body(_))
                && d.event_instigator_pawn == d.character
                && source == Some(death.victim)
                && event.is_some_and(|e| {
                    e.killer.status == IdentityStatus::Resolved
                        && e.killer.player_state_net_guid == Some(death.victim)
                })
                && death
                    .victim_controller
                    .is_some_and(|v| v.controller_net_guid == d.event_instigator)
                && death
                    .dealer_controller
                    .is_some_and(|v| v.controller_net_guid != d.event_instigator)
                && (death.side == Side::Friendly
                    || death.side == Side::Opposed && death.pair_flags);
            if !valid {
                death.checks.push(Issue::Fall);
            }
        }
        compare(
            hit,
            death,
            death
                .victim_join
                .index()
                .map(|i| &self.game.ledger.observations[i]),
        );
        // An order-only discrepancy on an identical multiset remains visible
        // and cannot create or remove the separately proven owner.
        if death
            .checks
            .iter()
            .all(|issue| *issue == Issue::AssisterOrder)
        {
            death.verified_owner = death.owner;
        }
        death.assists = d
            .assists
            .iter()
            .flatten()
            .map(|a| {
                self.assistant(
                    hit,
                    death,
                    a.values.player_state_net_guid,
                    a.values.assist_type,
                )
            })
            .collect();
    }

    fn deaths(&self, volumes: &BTreeSet<(u32, u32)>) -> Vec<Fatal> {
        let mut cursor = self.context.cursor();
        let mut earlier = BTreeMap::new();
        let mut fatalities = Vec::new();
        for (i, hit) in self
            .history
            .scores
            .hits
            .iter()
            .enumerate()
            .filter(|(_, h)| eligible(h))
        {
            cursor.before(hit.fields.start);
            let d = &hit.damage;
            let at = hit.position.source;
            let number = round(&self.game.rounds.starts, at.time_ms);
            let native = self.history.native_hits.reverse[i];
            let dealer = d.damager_player_state;
            let victim = hit.victim_player_state;
            let dealer_died_earlier = number.filter(|_| dealer != 0).map(|n| {
                earlier.get(&(dealer, n)).is_some_and(|&start| {
                    !self.lives.calls().iter().any(|call| {
                        (start..hit.fields.start).contains(&call.position.field_row_ordinal)
                            && call
                                .target
                                .is_some_and(|target| target.player_state_net_guid == dealer)
                    })
                })
            });
            if let Some(n) = number {
                earlier.insert((victim, n), hit.fields.end);
            }
            let mut death = Fatal {
                hit: i,
                position: hit.position,
                round_number: number,
                native,
                strict: native
                    .index()
                    .map(|j| self.game.ledger.deaths[j].corroboration),
                victim_join: native
                    .index()
                    .map(|j| self.history.victim_matches.forward[j])
                    .unwrap_or_default(),
                claim: self.history.claims.forward[i],
                victim,
                source: cursor.source(d.event_instigator_pawn, at),
                dealer,
                explicit_credit: d.kill_credit_player_state,
                owner: None,
                side: relation(hit),
                cause: cause(hit, volumes),
                checks: Vec::new(),
                pair_flags: number.is_some_and(|n| self.index.paired(hit, n)),
                verified_owner: None,
                death_credit: !hit.bomb_explosion,
                assists: Vec::new(),
                victim_controller: cursor.controller(victim, at),
                dealer_controller: cursor.controller(dealer, at),
                dealer_died_earlier,
                notification: self.index.notification(&cursor, hit, self.history),
            };
            self.check(&cursor, &mut death);
            fatalities.push(death);
        }
        fatalities
    }
}

pub(super) fn build(
    context: &Context,
    game: &MatchSummary,
    scores: scores::History,
    lives: &lives::History,
    signals: Signals,
    reports: Reports,
    volumes: &BTreeSet<(u32, u32)>,
) -> History {
    let ledger = &game.ledger;
    let native_hits = associate(
        ledger
            .deaths
            .iter()
            .map(|d| (d.victim.pawn.net_guid != 0).then_some((d.victim.pawn.net_guid, d.time_ms))),
        scores
            .hits
            .iter()
            .map(|h| eligible(h).then_some((h.damage.character, h.position.source.time_ms))),
        50,
    );
    let victim_matches = ledger.victim_matches();
    let claims = associate(
        scores.hits.iter().map(|h| {
            (eligible(h) && credit(h) != 0).then_some((
                (credit(h), h.victim_player_state, h.damage.damage_type),
                h.position.source.time_ms,
            ))
        }),
        ledger.observations.iter().map(|o| {
            if o.revises.is_some() {
                return None;
            }
            let r = &o.update;
            Some((
                (
                    r.source.actor_net_guid,
                    r.victim?.net_guid,
                    r.damage_type?.net_guid,
                ),
                r.source.time_ms,
            ))
        }),
        0,
    );
    let mut history = History {
        scores,
        native_hits,
        victim_matches,
        claims,
        deaths: Vec::new(),
        spotting: signals.alarms,
        notifications: signals.calls,
        reports: reports.updates,
        refused_reports: reports.refused,
        refused_signals: signals.refused,
    };
    let index = Index::new(&history, &game.rounds.starts);
    history.deaths = Evidence {
        history: &history,
        game,
        lives,
        context,
        index: &index,
    }
    .deaths(volumes);
    history
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn order_and_duplicate_membership_are_different_failures() {
        assert_eq!(
            compare_assisters(vec![2, 4], vec![4, 2]),
            Some(Issue::AssisterOrder)
        );
        assert_eq!(
            compare_assisters(vec![2, 2, 4], vec![2, 4, 4]),
            Some(Issue::AssisterMembership)
        );
        assert!(compare_assisters(vec![4], vec![4]).is_none());
    }

    #[test]
    fn blast_exclusion_and_different_fall_causers() {
        let mut hit = crate::gameplay::scores::example_hit(4, 10.0, 1, 3);
        hit.suppression = Some(Suppression::FallDamage);
        hit.damage.damage_causer = 0;
        let registry = BTreeSet::from([(hit.position.source.packet_id, 7)]);
        assert_eq!(cause(&hit, &registry), Cause::FallNull);
        hit.damage.damage_causer = 5;
        assert_eq!(cause(&hit, &registry), Cause::FallOther);
        hit.damage.damage_causer = 7;
        assert_eq!(cause(&hit, &registry), Cause::FallVolume);
        hit.bomb_explosion = true;
        assert_eq!(cause(&hit, &registry), Cause::Blast);
    }
}
