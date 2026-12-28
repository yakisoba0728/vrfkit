//! Same-time snapshot bindings. Later observations are never used as
//! preceding evidence or sent to any timed score or combat reader.

#[cfg(test)]
mod tests;

use super::{History, Pair, Report};
use crate::gameplay::{
    Subject, combat,
    counters::player,
    health::{EvidenceKind, EvidenceValue},
    review::Context,
};
use std::collections::BTreeMap;

/// A unique account declaration in the same checkpoint millisecond.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Identity {
    pub player: u32,
    pub identity_row: u64,
}

/// Distinct reporting actor and player state with the same unique Owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Ownership {
    pub player: u32,
    pub controller: u32,
    pub owner_row: u64,
    pub state_owner_row: u64,
}

fn unique<K: Ord, V>(map: &mut BTreeMap<K, Option<V>>, key: K, value: Option<V>) {
    map.entry(key).and_modify(|v| *v = None).or_insert(value);
}

type ClockActor = (u32, u32);

#[derive(Default)]
pub(super) struct Links {
    accounts: BTreeMap<ClockActor, Option<u64>>,
    identities: BTreeMap<(u32, Subject), Option<Identity>>,
    owners: BTreeMap<ClockActor, Option<(u32, u64)>>,
    players: BTreeMap<ClockActor, Option<u32>>,
}

impl Links {
    pub fn new(context: &Context) -> Self {
        let mut links = Self::default();
        for (at, subject) in &context.accounts {
            let source = at.source;
            let player = source.actor_net_guid;
            let time = source.time_ms;
            unique(
                &mut links.accounts,
                (time, player),
                Some(at.field_row_ordinal),
            );
            if let Some(id) = subject
                .as_ref()
                .filter(|_| context.actors().consistent(source))
            {
                unique(
                    &mut links.identities,
                    (time, id.clone()),
                    Some(Identity {
                        player,
                        identity_row: at.field_row_ordinal,
                    }),
                );
            }
        }
        for write in &context.bindings {
            if write.kind != EvidenceKind::Owner {
                continue;
            }
            let source = write.source;
            let actor = source.actor_net_guid;
            let time = source.time_ms;
            let owner = match write.value {
                Some(EvidenceValue::Reference(id))
                    if id != 0
                        && id != actor
                        && id & 1 == 0
                        && context.actors().consistent(source) =>
                {
                    Some((id, write.row_ordinal))
                }
                _ => None,
            };
            unique(&mut links.owners, (time, actor), owner);
            if let Some((id, _)) = owner {
                if context
                    .actors()
                    .get(actor)
                    .is_some_and(|a| player(&a.class))
                {
                    unique(&mut links.players, (time, id), Some(actor));
                }
            }
        }
        links
    }

    fn identity(&self, time: u32, subject: &Subject) -> Option<Identity> {
        let binding = (*self.identities.get(&(time, subject.clone()))?)?;
        (self.accounts.get(&(time, binding.player))? == &Some(binding.identity_row))
            .then_some(binding)
    }

    fn owner(&self, time: u32, actor: u32) -> Option<Ownership> {
        let (controller, owner_row) = (*self.owners.get(&(time, actor))?)?;
        let player = (*self.players.get(&(time, controller))?)?;
        let (owner, state_owner_row) = (*self.owners.get(&(time, player))?)?;
        (owner == controller && player != actor).then_some(Ownership {
            player,
            controller,
            owner_row,
            state_owner_row,
        })
    }

    pub fn window(&self, report: combat::Report, source: &combat::Reports) -> Report {
        let time = report.position.source.time_ms;
        let pairs = report
            .interactions
            .into_iter()
            .map(|p| {
                let dealt_regions = p
                    .regions
                    .iter()
                    .filter(|r| r.direction == combat::Direction::Dealt)
                    .count();
                let same_time_participant = p
                    .participant_row
                    .filter(|i| report.fields.contains(i))
                    .and_then(|i| source.participant_subject(i))
                    .and_then(|id| self.identity(time, id));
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
            fields: report.fields,
            position: report.position,
            reporter: report.reporter,
            same_time_reporter: self.owner(time, report.position.source.actor_net_guid),
            pairs,
        }
    }
}

impl History {
    /// Retrieve the same component, round, report and interaction slot in
    /// each checkpoint with an independently confirmed reporter and peer.
    /// Require a unique observation before comparing either role. Values
    /// may differ, and a later saved value never sets a main event time.
    pub fn pairs_for<'a>(
        &'a self,
        report: &'a combat::Report,
        interaction: usize,
    ) -> impl Iterator<Item = (u32, &'a Report, &'a Pair)> + 'a {
        let main = report.interactions.get(interaction);
        let actor = report.position.source;
        self.checkpoints.iter().filter_map(move |cp| {
            let item = main?;
            let reporter = report.reporter?;
            let participant = item.participant?;
            let number = item.round_number?;
            let mut windows = cp.reports.as_ref()?.windows.iter().filter(|w| {
                let at = w.position.source;
                at.actor_net_guid == actor.actor_net_guid
                    && at.object_net_guid == actor.object_net_guid
            });
            let window = windows.next()?;
            if windows.next().is_some()
                || window.same_time_reporter?.player != reporter
                || window.reporter.is_some_and(|id| id != reporter)
            {
                return None;
            }
            let mut pairs = window.pairs.iter().filter(|p| {
                p.round_index == item.round_index
                    && p.report_index == item.report_index
                    && p.interaction_index == item.interaction_index
            });
            let pair = pairs.next()?;
            (pairs.next().is_none()
                && pair.round_number == Some(number)
                && pair.same_time_participant?.player == participant
                && pair.participant.is_none_or(|p| p == participant))
            .then_some((cp.index, window, pair))
        })
    }
}
