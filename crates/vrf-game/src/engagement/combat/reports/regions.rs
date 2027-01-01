#![forbid(unsafe_code)]

//! Reconstruct per-region totals and first differences. A newly identified
//! region can start at zero only if both totals arrive with its identifier.
use super::{
    Cell, Direction, Element, Region, Slots, boolean, cell, edits, flag, integer, schema::amount,
};
use crate::rpc;

#[derive(Default)]
pub(super) struct Damage {
    class: Cell<u32>,
    icon: Cell<u32>,
    regions: Slots<Area>,
}
#[derive(Default)]
struct Area {
    region: Cell<u8>,
    hits: Cell<i32>,
    damage: Cell<f32>,
    wall: Cell<bool>,
    armor: Cell<u32>,
    kill: bool,
}

pub(super) fn apply(
    slots: &mut Slots<Damage>,
    pair: &Element<'_>,
    direction: Direction,
    out: &mut Vec<Region>,
) {
    let base = match direction {
        Direction::Dealt => 26,
        Direction::Received => 61,
    };
    let Some(classes) = pair.nested(base) else {
        return;
    };
    for entry in edits(slots, classes) {
        let state = slots.entry(entry.index).or_default();
        if let Some(id) = cell(entry, base + 9, rpc::reference) {
            if state.class.map(|c| c.1) != Some(id.1) {
                *state = Damage::default();
            }
            state.class = Some(id);
        }
        state.icon = cell(entry, base + 10, rpc::reference).or(state.icon);
        let h = base + 19;
        let Some(areas) = entry.nested(h - 1) else {
            continue;
        };
        for a in edits(&mut state.regions, areas) {
            let area = state.regions.entry(a.index).or_default();
            let region = cell(a, h, |r| rpc::byte(r, 8));
            if let Some(id) = region {
                if area.region.map(|c| c.1) != Some(id.1) {
                    *area = Area::default();
                }
                area.region = Some(id);
            }
            let hits = cell(a, h + 1, integer);
            let damage = cell(a, h + 2, amount);
            let before = match (area.hits, area.damage) {
                _ if hits.is_none() && damage.is_none() => None,
                (Some((_, n)), Some((_, d))) => Some((n, d)),
                _ if region.is_some() && hits.is_some() && damage.is_some() => Some((0, 0.0)),
                _ => None,
            };
            area.hits = hits.or(area.hits);
            area.damage = damage.or(area.damage);
            area.wall = cell(a, h + 3, boolean).or(area.wall);
            area.armor = cell(a, h + 5, rpc::reference).or(area.armor);
            out.push(Region {
                direction,
                damage_index: entry.index,
                region_index: a.index,
                damage_type: state.class,
                icon: state.icon,
                region: area.region,
                hits: area.hits,
                damage: area.damage,
                hits_change: before.and_then(|(n, _)| area.hits?.1.checked_sub(n)),
                damage_change: before
                    .and_then(|(_, d)| Some(f64::from(area.damage?.1) - f64::from(d))),
                wall: area.wall,
                armor: area.armor,
                kill: flag(&mut area.kill, a, h + 4, h + 1, h + 2),
            });
        }
    }
}
