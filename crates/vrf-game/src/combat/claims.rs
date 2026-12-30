#![forbid(unsafe_code)]

//! Corroboration uses three different keys. Victim and native joins are
//! time-windowed. Independent ownership claims require equal timestamps.
use super::{
    Cause, Context, Fatal, History, Issue, Reports, Side, Source,
    assists::{Evidence, Index},
    falls,
    signals::{Links, Signals},
};
use crate::{
    Association, Death, DeathRound, IdentityStatus, KillObservation, MatchSummary, RoundStart,
    association::associate,
    context::Cursor,
    lives,
    scores::{self, Hit, Suppression},
};
use std::collections::{BTreeMap, BTreeSet};
use vrf_records::PacketSchema;

type Volumes = BTreeSet<(u32, u32)>;
pub(super) fn volume(schema: PacketSchema<'_>, id: u32) -> bool {
    let Some((name, Some(level))) = schema.guid(id) else {
        return false;
    };
    let Some(("PersistentLevel", Some(map))) = schema.guid(level) else {
        return false;
    };
    let Some((world, Some(package))) = schema.guid(map) else {
        return false;
    };
    let Some((path, None)) = schema.guid(package) else {
        return false;
    };
    (id & level & map & package & 1) != 0
        && !world.is_empty()
        && path.starts_with("/Game/")
        && name.starts_with("BP_PlayerKillVolume_InfinityFallDamage")
}

pub(super) fn eligible(hit: &Hit) -> bool {
    hit.damage.killed_target && hit.damage.damage_type != 0 && hit.victim_spawn.is_some()
}
pub(super) fn credit(hit: &Hit) -> u32 {
    hit.damage
        .kill_credit_player_state
        .unwrap_or(hit.damage.damager_player_state)
}
pub(super) fn round(starts: &[RoundStart], time: u32) -> Option<u32> {
    match DeathRound::at(starts, time) {
        DeathRound::Resolved(start) => Some(start.round_number),
        _ => None,
    }
}
fn cause(hit: &Hit, volumes: &Volumes) -> Cause {
    let key = (hit.position.source.packet_id, hit.damage.damage_causer);
    if hit.bomb_explosion {
        Cause::Blast
    } else if hit.suppression != Some(Suppression::FallDamage) {
        Cause::Other
    } else if key.1 == 0 {
        Cause::FallNull
    } else if volumes.contains(&key) {
        Cause::FallVolume
    } else {
        Cause::FallOther
    }
}
fn side(hit: &Hit) -> Side {
    let dealer = hit.damage.damager_player_state;
    match (
        dealer,
        hit.prior_opposition,
        dealer == hit.victim_player_state,
    ) {
        (0, _, _) => Side::Null,
        (_, Some(false), true) => Side::SamePlayer,
        (_, Some(false), false) => Side::Friendly,
        (_, Some(true), false) => Side::Opposed,
        _ => Side::Unknown,
    }
}

impl Fatal {
    fn redirected_fall(&self, hit: &Hit, native: Option<&Death>) -> bool {
        let d = &hit.damage;
        matches!(self.cause, Cause::FallVolume | Cause::FallNull)
            && d.point.is_none()
            && matches!(self.source, Source::Body(_))
            && d.event_instigator_pawn == d.character
            && self.source.player() == Some(self.victim)
            && native.is_some_and(|e| {
                e.killer.status == IdentityStatus::Resolved
                    && e.killer.player_state_net_guid == Some(self.victim)
            })
            && self
                .victim_controller
                .is_some_and(|v| v.controller_net_guid == d.event_instigator)
            && self
                .dealer_controller
                .is_some_and(|v| v.controller_net_guid != d.event_instigator)
            && (self.side == Side::Friendly || self.side == Side::Opposed && self.pair_flags)
    }

    fn verify_source(&mut self, hit: &Hit, native: Option<&Death>, cursor: &Cursor<'_>) {
        let d = &hit.damage;
        let agrees = native.is_some_and(|e| {
            e.victim.pawn.net_guid == d.character
                && e.killer.pawn.net_guid == d.event_instigator_pawn
                && e.victim.status == IdentityStatus::Resolved
                && e.victim.player_state_net_guid == Some(self.victim)
                && matches!(e.round, DeathRound::Resolved(r) if Some(r.round_number) == self.round_number)
        });
        if !agrees {
            self.checks.push(Issue::Native);
        }
        if self.dealer != credit(hit) {
            self.checks.push(Issue::Credit);
        }
        if self.side == Side::Unknown
            || (self.victim_join.index().is_some() && self.side != Side::Opposed)
        {
            self.checks.push(Issue::Opposition);
        }
        let victim = cursor.body(self.victim, hit.position.source);
        if matches!(self.source, Source::Unresolved { .. })
            || (d.event_instigator_pawn == 0 && self.dealer != 0)
            || victim.is_none_or(|b| b.character_net_guid != d.character)
        {
            self.checks.push(Issue::Source);
        } else if d.event_instigator_pawn != 0
            && self.source.player() != Some(self.dealer)
            && !self.redirected_fall(hit, native)
        {
            self.checks.push(Issue::Fall);
        }
    }

    fn verify_owner(&mut self, hit: &Hit, observation: Option<&KillObservation>) {
        let Some(obs) = observation else {
            if self.side == Side::Opposed
                || !matches!(self.claim, Association::Missing | Association::Ineligible)
            {
                self.checks.push(Issue::MissingElement);
            }
            return;
        };
        match self.claim.index() {
            None => self.checks.push(Issue::AmbiguousClaim),
            v if v != self.victim_join.index() => self.checks.push(Issue::DifferentElement),
            _ => {}
        }
        let update = &obs.update;
        let source = update.source;
        let owner = source.actor_net_guid;
        self.owner = Some(owner);
        if owner == 0 || owner != self.dealer || owner != credit(hit) {
            self.checks.push(Issue::Owner);
        }
        let d = &hit.damage;
        if source.time_ms != self.position.source.time_ms
            || source.packet_id <= self.position.source.packet_id
            || obs.parent_row_ordinal < hit.fields.end
            || update.damage_type.map(|v| v.net_guid) != Some(d.damage_type)
            || update.victim.map(|v| v.net_guid) != Some(self.victim)
            || update.round_number != self.round_number.map(i64::from)
        {
            self.checks.push(Issue::Coordinates);
        }
        if update.damage_region != Some(i64::from(d.regional_damage))
            || update.damage_taken != Some(f64::from(d.damage_taken))
        {
            self.checks.push(Issue::Damage);
        }
        let rpc = d
            .assists
            .iter()
            .flatten()
            .map(|v| v.values.player_state_net_guid);
        let list = update.assisting_players.iter().map(|v| v.net_guid);
        if !rpc.clone().eq(list.clone()) {
            let mut a = rpc.collect::<Vec<_>>();
            let mut b = list.collect::<Vec<_>>();
            a.sort_unstable();
            b.sort_unstable();
            self.checks.push(if a == b {
                Issue::AssisterOrder
            } else {
                Issue::AssisterMembership
            });
        }
        if self
            .checks
            .iter()
            .all(|issue| *issue == Issue::AssisterOrder)
        {
            self.verified_owner = Some(owner);
        }
    }
}

fn fatalities(
    h: &History,
    ctx: &Context,
    game: &MatchSummary,
    lives: &lives::History,
    volumes: &Volumes,
) -> Vec<Fatal> {
    let starts = &game.rounds.starts;
    let proof = Evidence {
        history: h,
        ctx,
        lives,
        starts,
        index: Index::new(h, starts),
    };
    let mut prior = ctx.cursor();
    let signals = Links::new(h, eligible);
    let mut deaths = BTreeMap::new();
    let mut result = Vec::new();
    for (i, hit) in h
        .scores
        .hits
        .iter()
        .enumerate()
        .filter(|(_, hit)| eligible(hit))
    {
        prior.before(hit.fields.start);
        let d = &hit.damage;
        let at = hit.position.source;
        let dealer = d.damager_player_state;
        let victim = hit.victim_player_state;
        let round_number = round(starts, at.time_ms);
        let dealer_died_earlier = round_number.filter(|_| dealer != 0).map(|n| {
            deaths.get(&(dealer, n)).is_some_and(|&start| {
                !lives.calls().iter().any(|v| {
                    (start..hit.fields.start).contains(&v.position.field_row_ordinal)
                        && v.target.is_some_and(|t| t.player_state_net_guid == dealer)
                })
            })
        });
        if let Some(n) = round_number {
            deaths.insert((victim, n), hit.fields.end);
        }
        let native = h.native_hits.reverse[i];
        let event = native.index().map(|j| &game.ledger.deaths[j]);
        let victim_join = native
            .index()
            .map(|j| h.victim_matches.forward[j])
            .unwrap_or_default();
        let mut fatal = Fatal {
            hit: i,
            position: hit.position,
            round_number,
            native,
            strict: event.map(|e| e.corroboration),
            victim_join,
            claim: h.claims.forward[i],
            victim,
            source: prior.source(d.event_instigator_pawn, at),
            dealer,
            explicit_credit: d.kill_credit_player_state,
            owner: None,
            side: side(hit),
            cause: cause(hit, volumes),
            checks: Vec::new(),
            pair_flags: round_number.is_some_and(|n| proof.index.paired(hit, n)),
            verified_owner: None,
            death_credit: !hit.bomb_explosion,
            assists: Vec::new(),
            victim_controller: prior.controller(victim, at),
            dealer_controller: prior.controller(dealer, at),
            dealer_died_earlier,
            alarm: signals.alarm(h, i, hit),
            notification: signals.notification(h, i, hit, &prior),
        };
        fatal.verify_source(hit, event, &prior);
        fatal.verify_owner(
            hit,
            victim_join.index().map(|j| &game.ledger.observations[j]),
        );
        fatal.assists = d
            .assists
            .iter()
            .flatten()
            .map(|a| {
                proof.assistant(
                    hit,
                    &fatal,
                    a.values.player_state_net_guid,
                    a.values.assist_type,
                )
            })
            .collect();
        result.push(fatal);
    }
    result
}

pub(super) fn assemble(
    game: &MatchSummary,
    ctx: &Context,
    scores: scores::History,
    lives: &lives::History,
    reports: Reports,
    signals: Signals,
    volumes: &Volumes,
) -> History {
    let ledger = &game.ledger;
    let native_hits = associate(
        ledger.deaths.iter().map(|e| {
            let id = e.victim.pawn.net_guid;
            (id != 0).then_some((id, e.time_ms))
        }),
        scores
            .hits
            .iter()
            .map(|h| eligible(h).then_some((h.damage.character, h.position.source.time_ms))),
        50,
    );
    let claims = associate(
        scores.hits.iter().map(|h| {
            let key = (credit(h), h.victim_player_state, h.damage.damage_type);
            (eligible(h) && key.0 != 0).then_some((key, h.position.source.time_ms))
        }),
        ledger.observations.iter().map(|o| {
            if o.revises.is_some() {
                return None;
            }
            let r = &o.update;
            let key = (
                r.source.actor_net_guid,
                r.victim?.net_guid,
                r.damage_type?.net_guid,
            );
            Some((key, r.source.time_ms))
        }),
        0,
    );
    let mut h = History {
        scores,
        native_hits,
        victim_matches: ledger.victim_matches(),
        claims,
        deaths: Vec::new(),
        falls: Vec::new(),
        spotting: signals.alarms,
        notifications: signals.calls,
        reports: reports.updates,
        refused_reports: reports.refused,
        refused_signals: signals.refused,
    };
    h.deaths = fatalities(&h, ctx, game, lives, volumes);
    h.falls = falls::collect(&h, &game.rounds.starts);
    h
}
