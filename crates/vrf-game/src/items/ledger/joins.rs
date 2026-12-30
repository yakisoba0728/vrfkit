#![forbid(unsafe_code)]

//! Global links are evaluated after all per-item transitions. Receipt
//! indexes are remapped into the final chronological order of releases.
use super::*;
use crate::association::associate;
use std::collections::BTreeMap;

pub(super) fn link(
    view: &View<'_>,
    out: &mut History,
    game: Option<&MatchSummary>,
    combat: Option<&combat::History>,
) {
    let mut pending = std::mem::take(&mut out.releases)
        .into_iter()
        .enumerate()
        .collect::<Vec<_>>();
    pending.sort_unstable_by_key(|(_, release)| release.owner.row());
    let mut remap = vec![0; pending.len()];
    let mut dropped = BTreeMap::new();
    for (i, release) in pending {
        remap[i] = out.releases.len();
        dropped.insert(
            (release.item.guid, release.owner.time_ms()),
            release.sender.body,
        );
        out.releases.push(release);
    }
    let mut grounds = BTreeMap::<&str, Vec<&Interval>>::new();
    for item in &out.items {
        grounds
            .entry(item.weapon)
            .or_default()
            .extend(item.intervals.iter().filter(|v| v.kind == Kind::Ground));
    }
    out.receipts.sort_unstable_by_key(|r| r.pickup.first.row());
    for r in &mut out.receipts {
        r.release = remap[r.release];
        let time = r.owner.time_ms();
        if let Some((name, _)) = view.book.guns.get(&r.item.guid) {
            r.same_class_ground = grounds
                .get(name)
                .into_iter()
                .flatten()
                .filter(|v| {
                    v.item != r.item && v.start_ms < time && v.end_ms.is_none_or(|end| end >= time)
                })
                .count();
        }
        if let Some(old) = r.previous_item {
            r.replacement = if dropped.get(&(old, time)) == Some(&r.holder.body) {
                if r.pickup.dropped == Some(true) {
                    Replacement::Explicit
                } else {
                    Replacement::Unmarked
                }
            } else if r.phase == Some(RoundPhase::RoundStart)
                && view.close(old).is_some_and(|c| c.time == time)
            {
                Replacement::OldClose
            } else {
                Replacement::Unconfirmed
            };
        }
    }
    if let (Some(game), Some(combat)) = (game, combat) {
        out.combat_checked = true;
        deaths(view, out, game, combat);
    }
}

struct Evidence {
    pair: (u32, u32),
    time: u32,
    death: Death,
    lethal: bool,
}
fn deaths(view: &View<'_>, out: &mut History, game: &MatchSummary, combat: &combat::History) {
    let deaths = combat
        .deaths
        .iter()
        .filter_map(|row| {
            let hit = combat.scores.hits.get(row.hit)?;
            let native = game.ledger.deaths.get(row.native.index()?)?;
            let at = hit.position.source;
            let pawn = at.actor_net_guid;
            let section = one(hit.damage.life_changes.iter().flatten().filter(|s| {
                view.book
                    .health
                    .contains(&(at.packet_id, pawn, s.component_net_guid))
            }));
            let death = Death {
                event_row: native.event_row_ordinal,
                time_ms: native.time_ms,
                hit_row: hit.fields.start,
            };
            let lethal = section.is_some_and(|s| s.life_result == 0. && !s.alive_after_change);
            Some(Evidence {
                pair: (pawn, row.victim),
                time: at.time_ms,
                death,
                lethal,
            })
        })
        .collect::<Vec<_>>();
    let links = associate(
        deaths.iter().map(|e| Some((e.pair, e.death.time_ms))),
        out.releases
            .iter()
            .map(|r| Some(((r.sender.body, r.sender.player), r.owner.time_ms()))),
        50,
    );
    for (release, link) in out.releases.iter_mut().zip(links.reverse) {
        if let Some(i) = link.index() {
            let hit = &deaths[i];
            if hit.lethal && hit.time == release.owner.time_ms() {
                release.death = Some(hit.death);
            }
        }
    }
    for entry in &mut out.storage {
        let end = entry.start.time_ms();
        let body = entry.previous.body;
        let pair = (body, entry.previous.player);
        if let Some(e) = deaths
            .iter()
            .rev()
            .find(|d| d.pair == pair && d.time < end && view.number(d.time) == view.number(end))
        {
            entry.prior_death = Some(e.death);
            entry.revival_rows = view
                .book
                .raised
                .get(&body)
                .into_iter()
                .flatten()
                .copied()
                .filter(|&i| e.death.hit_row < i && i < entry.start.row())
                .collect();
        }
    }
}
