#![forbid(unsafe_code)]

//! Indexed observations. The key for a slot is (body, component). Cross-item
//! indexes use (item, time) so collisions remain visible to the verifier.
use super::{view::View, *};
use crate::{
    MatchSummary, combat,
    context::Context,
    health::{Evidence, EvidenceKind},
};
use std::collections::{BTreeMap, BTreeSet};

type Key = (u32, u32);
type Log<T> = BTreeMap<Key, Vec<T>>;
pub(super) use crate::projection::one;
pub(super) fn at(rows: &[Write], time: u32) -> Option<Write> {
    rows[..rows.partition_point(|w| w.time_ms() <= time)]
        .last()
        .copied()
}
pub(super) fn during(rows: &[Write], time: u32) -> &[Write] {
    let tail = &rows[rows.partition_point(|w| w.time_ms() < time)..];
    &tail[..tail.partition_point(|w| w.time_ms() == time)]
}
pub(super) fn prior(rows: &[Write], ordinal: u64) -> Option<Write> {
    rows[..rows.partition_point(|w| w.row() < ordinal)]
        .last()
        .copied()
}
pub(super) fn value(write: Option<Write>) -> Option<u32> {
    write?.value
}

#[derive(Default)]
pub(super) struct Book {
    pub output: History,
    pub guns: BTreeMap<u32, (&'static str, u8)>,
    pub fields: BTreeMap<(u32, Member), Vec<Write>>,
    pub contents: Log<Write>,
    pub origins: Log<Origin>,
    pub invalid_origins: BTreeSet<Key>,
    pub raised: BTreeMap<u32, Vec<u64>>,
    pub requests: Vec<requests::Request>,
    pub fulfills: BTreeMap<u32, (u32, Position)>,
    pub health: BTreeSet<(u32, u32, u32)>,
    pub registered: BTreeSet<Key>,
    balances: BTreeMap<u32, (Position, Option<i32>)>,
    deltas: Log<Money>,
    pub owners: Log<Write>,
    pub pulling: Log<Write>,
    pub picked: Log<Pickup>,
    pub positive: Log<Slot>,
    pub departures: Log<Slot>,
    pub ever: BTreeMap<u32, BTreeSet<(u32, u8)>>,
    pub bindings: BTreeMap<(u32, EvidenceKind), Vec<Evidence>>,
    pub states: BTreeSet<u32>,
}

impl Book {
    pub fn push(&mut self, w: Write) {
        if w.value.is_none() {
            self.output.refused.push(w.row());
        }
        let actor = w.actor();
        if w.member == Member::Contents {
            if let Some(id) = w.position.source.object_net_guid {
                self.contents.entry((actor, id)).or_default().push(w);
            }
            return;
        }
        self.fields.entry((actor, w.member)).or_default().push(w);
        match w.member {
            Member::Hand | Member::LegacyHand => self.output.hand_writes.push(w),
            Member::UsableTarget => self.output.usable_targets.push(w),
            Member::Pulled => {
                self.output.pulled_writes.push(w);
                if let Some(id) = w.value.filter(|&id| id != 0) {
                    self.pulling.entry((id, w.time_ms())).or_default().push(w);
                }
            }
            Member::Owner if self.guns.contains_key(&actor) => {
                if let Some(id) = w.value {
                    self.owners.entry((id, w.time_ms())).or_default().push(w);
                }
            }
            _ => {}
        }
    }

    pub fn money(&mut self, position: Position, amount: Option<i32>) {
        let at = position.source;
        let player = at.actor_net_guid;
        let old = self.balances.insert(player, (position, amount));
        let Some(current) = amount else {
            self.output.refused.push(position.field_row_ordinal);
            return;
        };
        if let Some((previous, Some(before))) = old {
            if at.object_net_guid == previous.source.object_net_guid {
                let delta = i64::from(current) - i64::from(before);
                self.deltas
                    .entry((player, at.time_ms))
                    .or_default()
                    .push(Money {
                        previous,
                        position,
                        delta,
                    });
            }
        }
    }
    pub fn change(&self, player: u32, time: u32) -> Option<Money> {
        one(self.deltas.get(&(player, time))?.iter().copied())
    }
    pub fn seq(&self, id: u32, member: Member) -> &[Write] {
        self.fields.get(&(id, member)).map_or(&[], Vec::as_slice)
    }
    pub fn single(&self, id: u32, member: Member, time: u32) -> Option<Write> {
        one(during(self.seq(id, member), time).iter().copied())
    }
    pub fn hand(&self, body: u32, time: u32) -> Option<Write> {
        at(self.seq(body, Member::Hand), time)
            .or_else(|| at(self.seq(body, Member::LegacyHand), time))
    }
    pub fn slot(&self, body: u32, index: u8, time: u32) -> Option<Slot> {
        let binding = at(self.seq(body, Member::ItemSlot(index)), time)?;
        let slot = binding.value.filter(|&id| id != 0)?;
        let contents = at(self.contents.get(&(body, slot))?, time)?;
        (contents.value.is_some() && contents.time_ms() >= binding.time_ms()).then_some(Slot {
            body,
            index,
            binding,
            contents,
        })
    }

    fn slots(&mut self) {
        for (&(body, component), updates) in &self.contents {
            let mut previous = None;
            for &contents in updates {
                let current = contents.value.filter(|id| self.guns.contains_key(id));
                let time = contents.time_ms();
                if previous.is_some() || current.is_some() {
                    for index in [0, 1] {
                        let Some(binding) = at(self.seq(body, Member::ItemSlot(index)), time)
                            .filter(|w| w.value == Some(component))
                        else {
                            continue;
                        };
                        let slot = Slot {
                            body,
                            index,
                            binding,
                            contents,
                        };
                        if let Some(id) = current {
                            self.positive.entry((id, time)).or_default().push(slot);
                            self.ever.entry(id).or_default().insert((body, index));
                            self.output.positive_slots += 1;
                        }
                        if let Some(id) = previous.filter(|&old| Some(old) != contents.value) {
                            self.departures.entry((id, time)).or_default().push(slot);
                            self.output.departures += 1;
                        }
                    }
                }
                previous = current;
            }
        }
    }

    fn team(&self, player: u32, before: Position) -> Option<u32> {
        let updates = self.seq(player, Member::Team);
        let reference = prior(updates, before.field_row_ordinal)?;
        let code = reference.value?;
        let object = reference.position.source.object_net_guid;
        (reference.position.precedes(before)
            && updates.iter().all(|w| {
                w.position.source.object_net_guid == object && w.value.is_none_or(|v| v == code)
            }))
        .then_some(code)
    }
    pub fn relation(&self, a: u32, b: u32, before: Position) -> Option<Relation> {
        if a == b {
            return Some(Relation::Same);
        }
        Some(if self.team(a, before)? == self.team(b, before)? {
            Relation::Ally
        } else {
            Relation::Enemy
        })
    }
    fn players(&mut self, ctx: &Context) {
        let mut cursor = ctx.cursor();
        for p in &mut self.output.pickups {
            let pos = p.first.position;
            cursor.before(p.first.row());
            p.player = cursor
                .prior
                .body(p.first.actor(), pos.source)
                .map(|v| v.player_state_net_guid);
            if let Some(id) = p.first.value {
                self.picked
                    .entry((id, p.first.time_ms()))
                    .or_default()
                    .push(*p);
                self.output.gun_calls += usize::from(self.guns.contains_key(&id));
            }
        }
        let mut cursor = ctx.cursor();
        self.output.inputs.retain(|input| {
            let at = input.position;
            cursor.before(at.field_row_ordinal);
            ctx.actors().consistent(at.source)
                && cursor
                    .prior
                    .body(input.body, at.source)
                    .is_some_and(|v| v.player_state_net_guid == input.player)
        });
        for &e in &ctx.bindings {
            let actor = e.source.actor_net_guid;
            match e.kind {
                EvidenceKind::SpawnedCharacter => {
                    self.states.insert(actor);
                }
                EvidenceKind::PlayerState => {}
                _ => continue,
            }
            self.bindings.entry((actor, e.kind)).or_default().push(e);
        }
    }

    pub fn finish(
        mut self,
        ctx: &Context,
        game: Option<&MatchSummary>,
        combat: Option<&combat::History>,
    ) -> History {
        self.players(ctx);
        self.slots();
        requests::resolve(&mut self, ctx);
        let view = View {
            book: &self,
            actors: ctx.actors(),
            rounds: game.map(|g| &g.rounds),
        };
        let mut out = ledger::assemble(&view, game, combat);
        out.lifts = self
            .output
            .pulled_writes
            .iter()
            .filter_map(|&w| view.lift(w))
            .collect();
        out.origins = self.origins.into_values().flatten().collect();
        out.origins.sort_by_key(|o| o.position.field_row_ordinal);
        out.refused.extend(self.output.refused);
        out.refused.sort_unstable();
        out.gun_calls = self.output.gun_calls;
        out.pickups = self.output.pickups;
        out.inputs = self.output.inputs;
        out.usable_targets = self.output.usable_targets;
        out.hand_writes = self.output.hand_writes;
        out.pulled_writes = self.output.pulled_writes;
        out.input_coverage = self.output.input_coverage;
        out.life_error = self.output.life_error;
        out.positive_slots = self.output.positive_slots;
        out.departures = self.output.departures;
        out
    }
}
