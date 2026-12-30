#![forbid(unsafe_code)]

//! State for one owner's sparse CombatReportComponent. The previous value
//! of a descendant is valid only while every ancestor keeps its identity.
mod regions;
mod schema;
use crate::{
    Subject,
    array::{Element, Patch},
    context::Context,
    counters::Position,
    roster::read_account,
    rpc,
};
use regions::Damage;
use schema::{boolean, integer};
use std::{collections::BTreeMap, ops::Range};
use vrf_engine::ReplayRecords;
use vrf_records::FieldRecord;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Direction {
    Dealt,
    Received,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Flag {
    pub row: u64,
    pub rising: bool,
    pub flag_only: bool,
}

type Cell<T> = Option<(u64, T)>;
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Region {
    pub direction: Direction,
    pub damage_index: u32,
    pub region_index: u32,
    pub damage_type: Cell<u32>,
    pub icon: Cell<u32>,
    pub region: Cell<u8>,
    pub hits: Cell<i32>,
    pub damage: Cell<f32>,
    pub hits_change: Option<i32>,
    pub damage_change: Option<f64>,
    pub wall: Cell<bool>,
    pub armor: Cell<u32>,
    pub kill: Option<Flag>,
}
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
    pub assist_type: Cell<u8>,
    pub killer: Cell<u32>,
    pub regions: Vec<Region>,
}

impl Interaction {
    /// Only consecutive non-null fields in this update form an assist.
    pub fn assist(&self) -> Option<(u8, u32)> {
        let (start, kind) = self.assist_type?;
        let (end, killer) = self.killer?;
        (kind != 0 && killer != 0 && start.checked_add(1) == Some(end)).then_some((kind, killer))
    }
}

#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Report {
    pub fields: Range<u64>,
    pub position: Position,
    pub reporter: Option<u32>,
    pub interactions: Vec<Interaction>,
}

type Slots<T> = BTreeMap<u32, T>;
fn edits<'a, 'b, T>(slots: &mut Slots<T>, patch: &'b Patch<'a>) -> &'b [Element<'a>] {
    slots.retain(|i, _| *i < patch.size);
    &patch.items
}

fn cell<T>(item: &Element<'_>, key: u32, read: impl FnOnce(&FieldRecord) -> Option<T>) -> Cell<T> {
    let (ordinal, row) = item.child(key)?;
    Some((ordinal, read(row)?))
}
fn flag(state: &mut bool, patch: &Element<'_>, key: u32, hits: u32, amount: u32) -> Option<Flag> {
    let (row, value) = cell(patch, key, boolean)?;
    let was = std::mem::replace(state, value);
    Some(Flag {
        row,
        rising: value && !was,
        flag_only: patch.child(hits).is_none() && patch.child(amount).is_none(),
    })
}

#[derive(Default)]
struct Pair {
    account: Cell<Subject>,
    dealt: bool,
    received: bool,
    outbound: Slots<Damage>,
    inbound: Slots<Damage>,
}

type Participants = BTreeMap<u64, (Subject, Option<u32>)>;
impl Pair {
    fn apply(
        &mut self,
        edit: &Element<'_>,
        accounts: &mut Participants,
        round_index: u32,
        report_index: u32,
        round_number: Option<u32>,
    ) -> Interaction {
        if let Some((row, id)) = cell(edit, 11, read_account) {
            if self.account.as_ref().map(|p| &p.1) != Some(&id) {
                *self = Self::default();
            }
            accounts.insert(row, (id.clone(), None));
            self.account = Some((row, id));
        }
        let mut regions = Vec::new();
        regions::apply(&mut self.outbound, edit, Direction::Dealt, &mut regions);
        regions::apply(&mut self.inbound, edit, Direction::Received, &mut regions);
        Interaction {
            round_index,
            report_index,
            interaction_index: edit.index,
            round_number,
            participant_row: self.account.as_ref().map(|x| x.0),
            participant: None,
            dealt: flag(&mut self.dealt, edit, 22, 19, 18),
            received: flag(&mut self.received, edit, 25, 21, 20),
            assist_type: cell(edit, 23, |r| rpc::byte(r, 5)),
            killer: cell(edit, 24, rpc::reference),
            regions,
        }
    }
}

#[derive(Default)]
struct Numbered<T> {
    number: Option<i32>,
    slots: Slots<T>,
}
impl<T> Numbered<T> {
    fn read(&mut self, row: &Element<'_>, key: u32) {
        if let Some((_, n)) = cell(row, key, integer) {
            if self.number.replace(n) != Some(n) {
                self.slots.clear();
            }
        }
    }
}
type Rounds = Slots<Numbered<Numbered<Pair>>>;

#[derive(Default)]
pub(crate) struct Reports {
    snapshot: bool,
    components: BTreeMap<(u32, Option<u32>), Rounds>,
    accounts: Participants,
    pub updates: Vec<Report>,
    pub refused: Vec<u64>,
}

impl Reports {
    pub fn snapshot() -> Self {
        Self {
            snapshot: true,
            ..Self::default()
        }
    }
    pub fn participant_subject(&self, ordinal: u64) -> Option<&Subject> {
        self.accounts.get(&ordinal).map(|x| &x.0)
    }
    pub fn observe(&mut self, ctx: &Context, rows: ReplayRecords<'_>, i: usize, ordinal: u64) {
        let parent = &rows.fields[i];
        let owner = (parent.actor_net_guid, parent.object_net_guid);
        let Some((tree, start)) = schema::read(ctx, rows, i, ordinal, self.snapshot) else {
            self.components.remove(&owner);
            self.refused.push(ordinal);
            return;
        };
        let mut interactions = Vec::new();
        let rounds = self.components.entry(owner).or_default();
        for r in edits(rounds, &tree) {
            let round = rounds.entry(r.index).or_default();
            round.read(r, 3);
            let Some(reports) = r.nested(4) else { continue };
            for v in edits(&mut round.slots, reports) {
                let view = round.slots.entry(v.index).or_default();
                view.read(v, 5);
                let n = round
                    .number
                    .filter(|&n| view.number == Some(n))
                    .and_then(|n| u32::try_from(n).ok());
                let Some(pairs) = v.nested(10) else { continue };
                for p in edits(&mut view.slots, pairs) {
                    let pair = view.slots.entry(p.index).or_default();
                    interactions.push(pair.apply(p, &mut self.accounts, r.index, v.index, n));
                }
            }
        }
        let position = Position::new(parent, ordinal);
        self.updates.push(Report {
            fields: start..ordinal + 1,
            position,
            reporter: None,
            interactions,
        });
    }

    pub fn resolve(&mut self, ctx: &Context) {
        let mut prior = ctx.cursor();
        for patch in &mut self.updates {
            prior.before(patch.fields.start);
            let source = patch.position.source;
            patch.reporter = prior.reporter(source.actor_net_guid, source);
            for pair in &mut patch.interactions {
                let Some(row) = pair.participant_row else {
                    continue;
                };
                let Some((subject, state)) = self.accounts.get_mut(&row) else {
                    continue;
                };
                // The resolution belongs to the identity write, even when
                // the same slot is observed again after reassignment.
                if patch.fields.contains(&row) {
                    *state = prior.player(subject, source);
                }
                pair.participant = *state;
            }
        }
    }
}
