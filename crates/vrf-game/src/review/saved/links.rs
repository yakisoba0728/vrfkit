#![forbid(unsafe_code)]

//! Link two independently verified populations using only unique writes
//! at the checkpoint clock. A duplicate (even an equal one) is ambiguous.
use super::{History, Pair, Report, Reports};
use crate::{
    Subject, combat,
    context::Context,
    counters::player,
    health::{EvidenceKind, EvidenceValue},
    projection::one,
};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Identity {
    pub player: u32,
    pub identity_row: u64,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Ownership {
    pub player: u32,
    pub controller: u32,
    pub owner_row: u64,
    pub state_owner_row: u64,
}

type Index<K, V> = BTreeMap<(u32, K), Option<V>>;
fn insert<K: Ord, V>(index: &mut Index<K, V>, time: u32, key: K, value: Option<V>) {
    index
        .entry((time, key))
        .and_modify(|prior| *prior = None)
        .or_insert(value);
}
#[derive(Default)]
struct Links<'a> {
    accounts: Index<u32, u64>,
    identities: Index<&'a Subject, Identity>,
    owners: Index<u32, (u32, u64)>,
    states: Index<u32, u32>,
}

impl<'a> Links<'a> {
    fn read(ctx: &'a Context) -> Self {
        let mut links = Self::default();
        let actors = ctx.actors();
        for (at, account) in &ctx.accounts {
            let time = at.source.time_ms;
            let player = at.source.actor_net_guid;
            let identity_row = at.field_row_ordinal;
            insert(&mut links.accounts, time, player, Some(identity_row));
            if let Some(id) = account.as_ref().filter(|_| actors.consistent(at.source)) {
                insert(
                    &mut links.identities,
                    time,
                    id,
                    Some(Identity {
                        player,
                        identity_row,
                    }),
                );
            }
        }
        for e in ctx
            .bindings
            .iter()
            .filter(|v| v.kind == EvidenceKind::Owner)
        {
            let actor = e.source.actor_net_guid;
            let time = e.source.time_ms;
            let value = match e.value {
                Some(EvidenceValue::Reference(id))
                    if id != 0 && id % 2 == 0 && id != actor && actors.consistent(e.source) =>
                {
                    Some((id, e.row_ordinal))
                }
                _ => None,
            };
            insert(&mut links.owners, time, actor, value);
            if let Some((controller, _)) =
                value.filter(|_| actors.get(actor).is_some_and(|s| player(&s.class)))
            {
                insert(&mut links.states, time, controller, Some(actor));
            }
        }
        links
    }
    fn participant(&self, time: u32, id: &Subject) -> Option<Identity> {
        let identity = self.identities.get(&(time, id)).copied().flatten()?;
        (self.accounts.get(&(time, identity.player))? == &Some(identity.identity_row))
            .then_some(identity)
    }
    fn reporter(&self, time: u32, actor: u32) -> Option<Ownership> {
        let (controller, owner_row) = (*self.owners.get(&(time, actor))?)?;
        let player = (*self.states.get(&(time, controller))?)?;
        let (other, state_owner_row) = (*self.owners.get(&(time, player))?)?;
        (player != actor && controller == other).then_some(Ownership {
            player,
            controller,
            owner_row,
            state_owner_row,
        })
    }
    fn window(&self, window: combat::Report, source: &combat::Reports) -> Report {
        let combat::Report {
            position,
            fields,
            reporter,
            interactions,
        } = window;
        let time = position.source.time_ms;
        let same_time_reporter = self.reporter(time, position.source.actor_net_guid);
        let pairs = interactions
            .into_iter()
            .map(|p| {
                let same_time_participant = p
                    .participant_row
                    .filter(|row| fields.contains(row))
                    .and_then(|row| source.participant_subject(row))
                    .and_then(|id| self.participant(time, id));
                let dealt_regions = p
                    .regions
                    .iter()
                    .filter(|r| r.direction == combat::Direction::Dealt)
                    .count();
                Pair {
                    round_index: p.round_index,
                    report_index: p.report_index,
                    interaction_index: p.interaction_index,
                    round_number: p.round_number,
                    participant_row: p.participant_row,
                    participant: p.participant,
                    same_time_participant,
                    dealt_regions,
                    received_regions: p.regions.len() - dealt_regions,
                    assist_type: p.assist_type,
                    killer: p.killer,
                }
            })
            .collect();
        Report {
            fields,
            position,
            reporter,
            same_time_reporter,
            pairs,
        }
    }
}
impl Reports {
    pub(super) fn resolve(mut b: combat::Reports, ctx: &Context) -> Self {
        b.resolve(ctx);
        let links = Links::read(ctx);
        let windows = std::mem::take(&mut b.updates)
            .into_iter()
            .map(|report| links.window(report, &b))
            .collect();
        Self {
            windows,
            refused: b.refused,
        }
    }
}

impl History {
    /// Locate checkpoint copies only for an unambiguous component and
    /// interaction slot with both identities corroborated at the snapshot.
    pub fn pairs_for<'a>(
        &'a self,
        report: &'a combat::Report,
        interaction: usize,
    ) -> impl Iterator<Item = (u32, &'a Report, &'a Pair)> + 'a {
        let main = report.position.source;
        let item = report.interactions.get(interaction);
        self.checkpoints.iter().filter_map(move |cp| {
            let p = item?;
            let reporter = report.reporter?;
            let player = p.participant?;
            let round = p.round_number?;
            let saved = one(cp.reports.as_ref()?.windows.iter().filter(|w| {
                let row = w.position.source;
                row.actor_net_guid == main.actor_net_guid
                    && row.object_net_guid == main.object_net_guid
            }))?;
            if saved.same_time_reporter?.player != reporter
                || saved.reporter.is_some_and(|state| state != reporter)
            {
                return None;
            }
            let pair = one(saved.pairs.iter().filter(|candidate| {
                (
                    candidate.round_index,
                    candidate.report_index,
                    candidate.interaction_index,
                ) == (p.round_index, p.report_index, p.interaction_index)
            }))?;
            (pair.round_number == Some(round)
                && pair.same_time_participant?.player == player
                && pair.participant.is_none_or(|state| state == player))
            .then_some((cp.index, saved, pair))
        })
    }
}
