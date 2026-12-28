//! Parent-checked sparse report updates. Each node has its own capacity.
//! A new round, participant, damage type or region starts a new baseline.
mod members;

use crate::gameplay::{
    Subject,
    counters::{self, Position},
    records::parent,
    review::{
        Context,
        array::{self, Element, Patch, Value},
        rpc,
    },
    roster::read_account,
};
use crate::{
    FieldRecord, PacketSchema, ReplayRecords,
    groups::{BOMB_COMBAT_REPORT, OWNER_EXCLUSIVE_PLAYER_INFO},
    wire::health,
};
use std::{collections::BTreeMap, ops::Range};
use vrf_decode::{DecodedValue, FieldType, decode_field};

/// Direction is relative to the reporter. The two physical paths are never
/// merged, even on a self report.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Direction {
    Dealt,
    Received,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Flag {
    pub row: u64,
    pub rising: bool,
    pub flag_only: bool,
}

#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Region {
    pub direction: Direction,
    pub damage_index: u32,
    pub region_index: u32,
    pub damage_type: Option<(u64, u32)>,
    pub icon: Option<(u64, u32)>,
    pub region: Option<(u64, u8)>,
    pub hits: Option<(u64, i32)>,
    pub damage: Option<(u64, f32)>,
    pub hits_change: Option<i32>,
    pub damage_change: Option<f64>,
    pub wall: Option<(u64, bool)>,
    pub armor: Option<(u64, u32)>,
    pub kill: Option<Flag>,
}

/// A physical interaction touches one participant. An absent participant or
/// reporter remains unresolved. Indices are local to the reporting component.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Interaction {
    pub round_index: u32,
    pub report_index: u32,
    pub interaction_index: u32,
    pub round_number: Option<u32>,
    pub participant_row: Option<u64>,
    pub participant: Option<u32>,
    pub dealt: Option<Flag>,
    pub received: Option<Flag>,
    pub assist_type: Option<(u64, u8)>,
    pub killer: Option<(u64, u32)>,
    pub regions: Vec<Region>,
}

impl Interaction {
    /// Both positive writes must be fresh and adjacent in the same interaction.
    #[must_use]
    pub fn assist(&self) -> Option<(u8, u32)> {
        let (i, kind) = self.assist_type?;
        let (j, killer) = self.killer?;
        (kind != 0 && killer != 0 && i.checked_add(1) == Some(j)).then_some((kind, killer))
    }
}

/// Every accepted parent, including array shrinks with no interactions.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Report {
    pub fields: Range<u64>,
    pub position: Position,
    pub reporter: Option<u32>,
    pub interactions: Vec<Interaction>,
}

fn member(schema: PacketSchema<'_>, late: bool, parent: u32, handle: u32) -> Option<array::Member> {
    let key = if late {
        match handle {
            0..=36 => handle,
            37 => return None,
            38..=71 => handle - 1,
            72 => 71,
            _ => handle - 2,
        }
    } else {
        if matches!(handle, 36 | 71) {
            return None;
        }
        handle
    };
    let expected = members::signature(key)?;
    if !members::allowed(parent, key) || schema.field(BOMB_COMBAT_REPORT, handle) != Some(expected)
    {
        return None;
    }
    let name = match key {
        26 => "DealtInteractions",
        44 | 79 if !late => "Regions",
        _ => expected.0,
    };
    Some((key, name, matches!(key, 4 | 10 | 26 | 44 | 61 | 79)))
}

fn number(row: &FieldRecord) -> Option<i32> {
    row.value_i64()?;
    health::field_int(row).ok()
}

fn amount(row: &FieldRecord) -> Option<f32> {
    row.value_f64()?;
    health::field_float(row).ok()
}

fn boolean(row: &FieldRecord) -> Option<bool> {
    row.value_bool()?;
    health::field_bool(row).ok()
}

fn valid(key: u32, row: &FieldRecord) -> bool {
    match key {
        3 | 5 | 19 | 21 | 46 | 81 | 96 => number(row).is_some(),
        7 | 8 | 15 | 16 | 18 | 20 | 28 | 29 | 32 | 33 | 47 | 63 | 64 | 67 | 68 | 82 | 100 | 101
        | 106 | 107 => amount(row).is_some(),
        22 | 25 | 48 | 49 | 83 | 84 | 103 => boolean(row).is_some(),
        9 | 17 | 30 | 34 | 45 | 65 | 69 | 80 | 102 | 108 => rpc::byte(row, 8).is_some(),
        23 => rpc::byte(row, 5).is_some_and(|n| n <= 15),
        11 => read_account(row).is_some(),
        12 => row.raw_bits.as_deref().is_some_and(|raw| {
            matches!(decode_field(FieldType::FName,raw,row.bit_count),
            Ok(DecodedValue::Str(name)) if row.value_str()==Some(name.as_str()))
        }),
        104 => crate::gameplay::checked_location(row).is_some(),
        _ => rpc::reference(row).is_some(),
    }
}

fn validate(tree: &Patch<'_>) -> bool {
    tree.items.iter().all(|item| {
        item.fields.iter().all(|(key, value)| match value {
            Value::Child(_, row) => valid(*key, row),
            Value::Nested(child) => validate(child),
        })
    })
}

fn read<'a>(
    context: &Context,
    batch: ReplayRecords<'a>,
    index: usize,
    ordinal: u64,
    snapshot: bool,
) -> Option<(Patch<'a>, u64)> {
    let row = &batch.fields[index];
    let object = row.object_net_guid?;
    if object == 0
        || object & 1 != 0
        || object == row.actor_net_guid
        || row.group_path.as_ref() != BOMB_COMBAT_REPORT
        || !counters::declared(batch.schema, row, 2, "Rounds", 3363157907)
        || context.actors().class_at(row) != Some(OWNER_EXCLUSIVE_PLAYER_INFO)
    {
        return None;
    }
    let version = vrf_decode::measured_version(context.stream.branch.as_deref()?)?;
    let late = matches!(version, "13.10" | "13.11" | "china-13.11");
    let rows = parent(batch.fields, index, "Rounds");
    let patch = array::decode(rows, ordinal, 2, false, |p, h| {
        member(batch.schema, late, p, h)
    })?;
    let first = ordinal + 1 - rows.len() as u64;
    if matches!(version, "12.10" | "12.11" | "13.00") && !round_start_only(&patch, snapshot) {
        return None;
    }
    validate(&patch).then_some((patch, first))
}

fn round_start_only(tree: &Patch<'_>, snapshot: bool) -> bool {
    // Main writes append one round. A snapshot repeats the full prefix
    // of initial reports. Neither permits a player interaction layout.
    if snapshot {
        tree.size > 0
            && tree.items.len() == tree.size as usize
            && tree
                .items
                .iter()
                .enumerate()
                .all(|(i, r)| r.index as usize == i && initial(r))
    } else {
        matches!(tree.items.as_slice(), [r] if tree.size == r.index + 1 && initial(r))
    }
}

fn initial(round: &Element<'_>) -> bool {
    let Some(reports) = round.nested(4) else {
        return false;
    };
    let [report] = reports.items.as_slice() else {
        return false;
    };
    round.fields.len() == 2
        && round.child(3).and_then(|(_, r)| number(r)) == Some(round.index as i32)
        && reports.size == 1
        && report.index == 0
        && report.fields.len() == 16
        && report.child(5).and_then(|(_, r)| number(r)) == Some(round.index as i32)
        && report.child(98).and_then(|(_, r)| rpc::reference(r)) == Some(0)
        && report.child(103).and_then(|(_, r)| boolean(r)) == Some(false)
        && report.nested(10).is_none()
}

type Slots<T> = BTreeMap<u32, T>;

fn update<T>(slots: &mut Slots<T>, patch: &Patch<'_>) {
    slots.retain(|&i, _| i < patch.size);
}

fn replace<T: PartialEq>(old: &mut Option<T>, new: Option<T>) -> bool {
    if new.is_some() && old != &new {
        *old = new;
        true
    } else {
        false
    }
}

fn field<T>(
    patch: &Element<'_>,
    key: u32,
    f: impl Fn(&FieldRecord) -> Option<T>,
) -> Option<(u64, T)> {
    let (i, row) = patch.child(key)?;
    f(row).map(|v| (i, v))
}

fn flag(old: &mut bool, patch: &Element<'_>, key: u32, hits: u32, damage: u32) -> Option<Flag> {
    let (row, now) = field(patch, key, boolean)?;
    let rising = now && !*old;
    *old = now;
    Some(Flag {
        row,
        rising,
        flag_only: patch.child(hits).is_none() && patch.child(damage).is_none(),
    })
}

#[derive(Default)]
struct RegionState {
    region: Option<(u64, u8)>,
    hits: Option<(u64, i32)>,
    amount: Option<(u64, f32)>,
    wall: Option<(u64, bool)>,
    armor: Option<(u64, u32)>,
    kill: bool,
}

#[derive(Default)]
struct Damage {
    class: Option<(u64, u32)>,
    icon: Option<(u64, u32)>,
    regions: Slots<RegionState>,
}

fn regions(slots: &mut Slots<Damage>, patch: &Element<'_>, side: Direction, out: &mut Vec<Region>) {
    let (array, kind, h) = match side {
        Direction::Dealt => (26, 35, 45),
        Direction::Received => (61, 70, 80),
    };
    let Some(types) = patch.nested(array) else {
        return;
    };
    update(slots, types);
    for row in &types.items {
        let ty = slots.entry(row.index).or_default();
        if let Some(class) = field(row, kind, rpc::reference) {
            if ty.class.map(|(_, v)| v) != Some(class.1) {
                *ty = Damage::default();
            }
            ty.class = Some(class);
        }
        ty.icon = field(row, kind + 1, rpc::reference).or(ty.icon);
        let Some(areas) = row.nested(h - 1) else {
            continue;
        };
        update(&mut ty.regions, areas);
        for area in &areas.items {
            let state = ty.regions.entry(area.index).or_default();
            let region = field(area, h, |r| rpc::byte(r, 8));
            if let Some(region) = region {
                if state.region.map(|(_, v)| v) != Some(region.1) {
                    *state = RegionState::default();
                }
                state.region = Some(region);
            }
            let hits = field(area, h + 1, number);
            let value = field(area, h + 2, amount);
            let before = state
                .hits
                .zip(state.amount)
                .map(|((_, n), (_, v))| (n, v))
                .or_else(|| region.and(hits.zip(value)).map(|_| (0, 0.0)));
            state.hits = hits.or(state.hits);
            state.amount = value.or(state.amount);
            state.wall = field(area, h + 3, boolean).or(state.wall);
            state.armor = field(area, h + 5, rpc::reference).or(state.armor);
            let changed = hits.is_some() || value.is_some();
            out.push(Region {
                direction: side,
                damage_index: row.index,
                region_index: area.index,
                damage_type: ty.class,
                icon: ty.icon,
                region: state.region,
                hits: state.hits,
                damage: state.amount,
                hits_change: before
                    .filter(|_| changed)
                    .and_then(|(n, _)| state.hits?.1.checked_sub(n)),
                damage_change: before
                    .filter(|_| changed)
                    .and_then(|(_, v)| Some(f64::from(state.amount?.1) - f64::from(v))),
                wall: state.wall,
                armor: state.armor,
                kill: flag(&mut state.kill, area, h + 4, h + 1, h + 2),
            });
        }
    }
}

#[derive(Default)]
struct Pair {
    id: Option<Subject>,
    id_row: Option<u64>,
    dealt: bool,
    received: bool,
    outbound: Slots<Damage>,
    inbound: Slots<Damage>,
}
#[derive(Default)]
struct View {
    number: Option<i32>,
    interactions: Slots<Pair>,
}
#[derive(Default)]
struct Round {
    number: Option<i32>,
    reports: Slots<View>,
}

#[derive(Default)]
pub(in crate::gameplay) struct Reports {
    snapshot: bool,
    components: BTreeMap<(u32, Option<u32>), Slots<Round>>,
    subjects: BTreeMap<u64, (Subject, Option<u32>)>,
    pub updates: Vec<Report>,
    pub refused: Vec<u64>,
}

impl Reports {
    pub(in crate::gameplay::summary) fn participant_subject(&self, row: u64) -> Option<&Subject> {
        self.subjects.get(&row).map(|(id, _)| id)
    }

    pub fn snapshot() -> Self {
        Self {
            snapshot: true,
            ..Self::default()
        }
    }

    pub fn observe(
        &mut self,
        context: &Context,
        batch: ReplayRecords<'_>,
        index: usize,
        ordinal: u64,
    ) {
        let row = &batch.fields[index];
        let key = (row.actor_net_guid, row.object_net_guid);
        let Some((tree, first)) = read(context, batch, index, ordinal, self.snapshot) else {
            self.components.remove(&key);
            self.refused.push(ordinal);
            return;
        };
        let rounds = self.components.entry(key).or_default();
        update(rounds, &tree);
        let mut interactions = Vec::new();
        for r in tree.items {
            let round = rounds.entry(r.index).or_default();
            if replace(&mut round.number, r.child(3).and_then(|(_, f)| number(f))) {
                round.reports.clear();
            }
            let Some(reports) = r.nested(4) else {
                continue;
            };
            update(&mut round.reports, reports);
            for report in &reports.items {
                let view = round.reports.entry(report.index).or_default();
                if replace(
                    &mut view.number,
                    report.child(5).and_then(|(_, f)| number(f)),
                ) {
                    view.interactions.clear();
                }
                let number = round
                    .number
                    .filter(|n| Some(*n) == view.number)
                    .and_then(|n| u32::try_from(n).ok());
                let Some(pairs) = report.nested(10) else {
                    continue;
                };
                update(&mut view.interactions, pairs);
                for p in &pairs.items {
                    let current = view.interactions.entry(p.index).or_default();
                    if let Some((i, id)) = field(p, 11, read_account) {
                        if current.id.as_ref() != Some(&id) {
                            *current = Pair::default();
                        }
                        current.id = Some(id.clone());
                        current.id_row = Some(i);
                        self.subjects.insert(i, (id, None));
                    }
                    let mut areas = Vec::new();
                    regions(&mut current.outbound, p, Direction::Dealt, &mut areas);
                    regions(&mut current.inbound, p, Direction::Received, &mut areas);
                    interactions.push(Interaction {
                        round_index: r.index,
                        report_index: report.index,
                        interaction_index: p.index,
                        round_number: number,
                        participant_row: current.id_row,
                        participant: None,
                        dealt: flag(&mut current.dealt, p, 22, 19, 18),
                        received: flag(&mut current.received, p, 25, 21, 20),
                        assist_type: field(p, 23, |f| rpc::byte(f, 5)),
                        killer: field(p, 24, rpc::reference),
                        regions: areas,
                    });
                }
            }
        }
        self.updates.push(Report {
            fields: first..ordinal + 1,
            position: Position::new(row, ordinal),
            reporter: None,
            interactions,
        });
    }

    pub fn resolve(&mut self, context: &Context) {
        let mut cursor = context.cursor();
        for report in &mut self.updates {
            cursor.before(report.fields.start);
            let at = report.position.source;
            report.reporter = cursor.reporter(at.actor_net_guid, at);
            for entry in &mut report.interactions {
                if let Some(i) = entry.participant_row {
                    if let Some((id, state)) = self.subjects.get_mut(&i) {
                        if report.fields.contains(&i) {
                            *state = cursor.player(id, at);
                        }
                        entry.participant = *state;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn changed_round_and_shrink_cannot_supply_stale_pair_flags() {
        let mut slots = Slots::from([(0, 1), (1, 2)]);
        update(
            &mut slots,
            &Patch {
                size: 1,
                items: vec![],
            },
        );
        update(
            &mut slots,
            &Patch {
                size: 2,
                items: vec![],
            },
        );
        assert_eq!(slots, Slots::from([(0, 1)]));
        let mut round = Some(1);
        assert!(!replace(&mut round, None));
        assert!(!replace(&mut round, Some(1)));
        assert!(replace(&mut round, Some(2)));
    }

    #[test]
    fn short_build_snapshots_require_an_unbroken_prefix_of_initial_reports() {
        use crate::{FieldValue, gameplay::tests::declaration};
        let numbers = [0_i32, 1].map(|n| FieldRecord {
            bit_count: 32,
            raw_bits: Some(n.to_le_bytes().to_vec().into()),
            value: FieldValue::I64(i64::from(n)),
            ..declaration(0, 8, 4)
        });
        let none = declaration(0, 8, 0);
        let alive = FieldRecord {
            bit_count: 1,
            raw_bits: Some(vec![0].into()),
            value: FieldValue::Bool(false),
            ..none.clone()
        };
        let round = |index: u32| {
            let n = &numbers[index as usize];
            let fields = (5..=9)
                .chain(98..=108)
                .map(|h| {
                    let row = match h {
                        98 => &none,
                        103 => &alive,
                        _ => n,
                    };
                    (h, Value::Child(u64::from(h), row))
                })
                .collect();
            let reports = Patch {
                size: 1,
                items: vec![Element { index: 0, fields }],
            };
            Element {
                index,
                fields: vec![(3, Value::Child(0, n)), (4, Value::Nested(reports))],
            }
        };
        let mut tree = Patch {
            size: 2,
            items: vec![round(0), round(1)],
        };
        assert!(round_start_only(&tree, true));
        assert!(!round_start_only(&tree, false));
        tree.items.swap(0, 1);
        assert!(!round_start_only(&tree, true));
        tree.items.pop();
        assert!(round_start_only(&tree, false));
        assert!(!round_start_only(&tree, true));
        tree.items.insert(0, round(0));
        tree.items[0].fields[0].1 = Value::Child(0, &numbers[1]);
        assert!(!round_start_only(&tree, true));
        tree.items[0] = round(0);
        let Value::Nested(reports) = &mut tree.items[0].fields[1].1 else {
            unreachable!()
        };
        reports.items[0].fields.push((
            10,
            Value::Nested(Patch {
                size: 0,
                items: vec![],
            }),
        ));
        assert!(!round_start_only(&tree, true));
        assert!(!round_start_only(
            &Patch {
                size: 0,
                items: vec![]
            },
            true
        ));
    }

    #[test]
    fn stale_assist_members_are_not_tuples() {
        let mut item = Interaction {
            round_index: 0,
            report_index: 0,
            interaction_index: 0,
            round_number: Some(0),
            participant_row: Some(1),
            participant: Some(4),
            dealt: None,
            received: None,
            assist_type: Some((11, 3)),
            killer: Some((13, 2)),
            regions: vec![],
        };
        assert_eq!(item.assist(), None);
        item.killer = Some((12, 0));
        assert_eq!(item.assist(), None);
        item.killer = Some((12, 2));
        assert_eq!(item.assist(), Some((3, 2)));
        item.assist_type = None;
        assert_eq!(item.assist(), None);
    }
}
