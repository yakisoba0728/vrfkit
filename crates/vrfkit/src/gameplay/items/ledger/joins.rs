//! Joins across items and independent event streams, after per-item validation.
use super::*;

pub(super) fn link(
    view: &View<'_>,
    out: &mut History,
    game: Option<&MatchSummary>,
    combat: Option<&combat::History>,
) {
    let mut index = std::mem::take(&mut out.releases)
        .into_iter()
        .enumerate()
        .collect::<Vec<_>>();
    index.sort_unstable_by_key(|(_, r)| r.owner.row());
    let mut moved = vec![0; index.len()];
    let mut by_item = BTreeMap::new();
    for (old, r) in index {
        moved[old] = out.releases.len();
        by_item.insert((r.item.guid, r.owner.time_ms()), r.sender.body);
        out.releases.push(r);
    }
    let mut grounds: BTreeMap<&str, Vec<&Interval>> = BTreeMap::new();
    for item in &out.items {
        grounds
            .entry(item.weapon)
            .or_default()
            .extend(item.intervals.iter().filter(|s| s.kind == Kind::Ground));
    }
    out.receipts.sort_unstable_by_key(|r| r.pickup.first.row());
    for r in &mut out.receipts {
        let ms = r.owner.time_ms();
        r.release = moved[r.release];
        if let Some((name, _)) = view.book.guns.get(&r.item.guid) {
            r.same_class_ground = grounds
                .get(name)
                .into_iter()
                .flatten()
                .filter(|g| {
                    g.item != r.item && g.start_ms < ms && g.end_ms.is_none_or(|end| end >= ms)
                })
                .count();
        }
        if let Some(prior) = r.previous_item {
            r.replacement = if by_item.get(&(prior, ms)) == Some(&r.holder.body) {
                if r.pickup.dropped == Some(true) {
                    Replacement::Explicit
                } else {
                    Replacement::Unmarked
                }
            } else if view.close(prior).is_some_and(|c| c.time == ms)
                && r.phase == Some(RoundPhase::RoundStart)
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

struct Fatal {
    player: u32,
    pawn: u32,
    hit_ms: u32,
    death: Death,
    health: bool,
}

fn fatal(
    view: &View<'_>,
    game: &MatchSummary,
    combat: &combat::History,
    row: &combat::Fatal,
) -> Option<Fatal> {
    let hit = combat.scores.hits.get(row.hit)?;
    let event = game.ledger.deaths.get(row.native.index()?)?;
    let at = hit.position.source;
    let pawn = at.actor_net_guid;
    let section = one(hit
        .damage
        .life_changes
        .as_ref()
        .into_iter()
        .flatten()
        .filter(|s| {
            view.book
                .health
                .contains(&(at.packet_id, pawn, s.component_net_guid))
        }));
    Some(Fatal {
        player: row.victim,
        pawn,
        hit_ms: at.time_ms,
        death: Death {
            event_row: event.event_row_ordinal,
            time_ms: event.time_ms,
            hit_row: hit.fields.start,
        },
        health: section.is_some_and(|s| s.life_result == 0. && !s.alive_after_change),
    })
}

fn deaths(view: &View<'_>, out: &mut History, game: &MatchSummary, combat: &combat::History) {
    let deaths = combat
        .deaths
        .iter()
        .filter_map(|f| fatal(view, game, combat, f))
        .collect::<Vec<_>>();
    let links = associate(
        deaths
            .iter()
            .map(|d| Some(((d.pawn, d.player), d.death.time_ms))),
        out.releases
            .iter()
            .map(|r| Some(((r.sender.body, r.sender.player), r.owner.time_ms()))),
        50,
    );
    for (r, link) in out.releases.iter_mut().zip(links.reverse) {
        if let Some(index) = link.index() {
            let d = &deaths[index];
            if d.health && d.hit_ms == r.owner.time_ms() {
                r.death = Some(d.death);
            }
        }
    }
    for storage in &mut out.storage {
        let end = storage.start.time_ms();
        let player = storage.previous.player;
        let body = storage.previous.body;
        if let Some(d) = deaths.iter().rev().find(|d| {
            d.pawn == body
                && d.player == player
                && d.hit_ms < end
                && view.number(d.hit_ms) == view.number(end)
        }) {
            storage.prior_death = Some(d.death);
            storage.revival_rows = view
                .book
                .raised
                .get(&body)
                .into_iter()
                .flatten()
                .copied()
                .filter(|&i| d.death.hit_row < i && i < storage.start.row())
                .collect();
        }
    }
}
