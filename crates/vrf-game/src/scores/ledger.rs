#![forbid(unsafe_code)]

//! Attribute hits only after team evidence is complete. Each counter drains
//! its own ordered terms. KDA and score writes may arrive at different rows.
use super::{
    Action, Counter, Coverage, Error, History, Hit, Interval, Kind, Origin, Participation, Pending,
    Position, Reason, Side, Term, Write,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    mem,
};

#[derive(Default)]
struct Accumulator {
    previous: Option<Write>,
    terms: Vec<Term>,
    suppressed: u64,
    unresolved: u64,
}

impl Accumulator {
    fn close(&mut self, counter: Counter, write: Write, origin: Origin) -> Result<Interval, Error> {
        let previous = self.previous.replace(write);
        let old = previous.map(|w| w.position);
        let at = write.position.field_row_ordinal;
        if old.is_some_and(|p| {
            p.field_row_ordinal >= at
                || p.source.object_net_guid != write.position.source.object_net_guid
        }) || self.terms.iter().any(|term| {
            term.field_row_ordinal >= at
                || old.is_some_and(|p| p.field_row_ordinal >= term.field_row_ordinal)
        }) {
            return Err(Error::Incomplete);
        }
        let base = previous
            .map(|w| w.value)
            .or((origin == Origin::Zero).then_some(0));
        Ok(Interval {
            counter,
            write,
            previous,
            observed_delta: base.map(|n| i64::from(write.value) - i64::from(n)),
            terms: mem::take(&mut self.terms),
            suppressed_damage: mem::take(&mut self.suppressed),
            unresolved_sections: mem::take(&mut self.unresolved),
        })
    }
}

#[derive(Default)]
struct Ledger {
    active: BTreeSet<u32>,
    changes: Vec<Participation>,
    meters: BTreeMap<(u32, Counter), Accumulator>,
}

impl Ledger {
    fn status(&mut self, position: Position, state: u32, reason: Reason) {
        let changed = if reason.active() {
            self.active.insert(state)
        } else {
            self.active.remove(&state)
        };
        self.changes.push(Participation {
            position,
            player_state_net_guid: state,
            reason,
            changed,
        });
    }

    fn meter(&mut self, state: u32, counter: Counter) -> &mut Accumulator {
        self.meters.entry((state, counter)).or_default()
    }

    fn credit(&mut self, state: u32, term: Term) {
        let also = match term.kind {
            Kind::Kill { .. } => Some(Counter::Kills),
            Kind::Assist { .. } => Some(Counter::Assists),
            Kind::Death => Some(Counter::Deaths),
            _ => None,
        };
        if let Some(counter) = also {
            self.meter(state, counter).terms.push(term);
        }
        if also != Some(Counter::Deaths) {
            self.meter(state, Counter::Score).terms.push(term);
        }
    }

    fn damage(
        &mut self,
        hit: usize,
        entry: &Hit,
        sides: &BTreeMap<u32, Side>,
        stats: &mut Coverage,
    ) -> Result<(), Error> {
        let row = entry.position.field_row_ordinal;
        let d = &entry.damage;
        let victim = entry.victim_player_state;
        let team = sides.get(&victim).ok_or(Error::Binding { row })?.team;
        let sender = d.damager_player_state;
        let opposing = sides.get(&sender).is_some_and(|s| s.team != team);
        let term = |kind| Term {
            hit,
            field_row_ordinal: row,
            kind,
        };
        if opposing {
            let raw = entry
                .unsuppressed_damage_points()
                .ok_or(Error::Damage { row })?;
            let meter = self.meter(sender, Counter::Score);
            let points = if entry.suppression.is_some() {
                meter.suppressed += u64::from(raw);
                meter.unresolved += u64::from(entry.unresolved_section().is_some());
                0
            } else {
                raw
            };
            meter.terms.push(term(Kind::Damage { points }));
        }
        if !d.killed_target {
            return Ok(());
        }
        if d.damage_type == 0 {
            stats.null_type_lethals += 1;
            return Ok(());
        }
        if !entry.bomb_explosion {
            self.credit(victim, term(Kind::Death));
        }
        if opposing {
            let alive = self
                .active
                .iter()
                .filter(|id| sides.get(id).is_some_and(|side| side.team == team))
                .count();
            if !(1..=5).contains(&alive) || !self.active.contains(&victim) {
                return Err(Error::Roster { row });
            }
            self.credit(sender, term(Kind::Kill { alive: alive as u8 }));
        }
        if d.kills_for_killer >= 2 && sides.contains_key(&sender) {
            self.credit(sender, term(Kind::Multi { opposing }));
        }
        self.status(entry.position, victim, Reason::Lethal { hit });
        if let Some(assists) = &d.assists {
            let field_row_ordinal = entry
                .assists_position
                .ok_or(Error::Damage { row })?
                .field_row_ordinal;
            for (index, assist) in assists.iter().enumerate() {
                let id = assist.values.player_state_net_guid;
                let code = assist.values.assist_type;
                if !(1..=15).contains(&code) {
                    return Err(Error::Damage {
                        row: field_row_ordinal,
                    });
                }
                if sides.get(&id).ok_or(Error::Binding { row })?.team == team {
                    stats.same_side_assists += 1;
                } else {
                    self.credit(
                        id,
                        Term {
                            hit,
                            field_row_ordinal,
                            kind: Kind::Assist {
                                index: index as u8,
                                code,
                            },
                        },
                    );
                }
            }
        }
        Ok(())
    }
}

impl History {
    pub(super) fn compare(&mut self, actions: Vec<Action>) -> Result<(), Error> {
        let mut ledger = Ledger::default();
        for action in actions {
            match action {
                Action::Participation(at, state, reason) => {
                    if self.sides.contains_key(&state) {
                        ledger.status(at, state, reason);
                    }
                }
                Action::Hit(i) => {
                    ledger.damage(i, &self.hits[i], &self.sides, &mut self.coverage)?
                }
                Action::Write(counter, write) => {
                    let state = write.position.source.actor_net_guid;
                    if !self.sides.contains_key(&state) {
                        return Err(Error::Binding {
                            row: write.position.field_row_ordinal,
                        });
                    }
                    let interval =
                        ledger
                            .meter(state, counter)
                            .close(counter, write, self.origin)?;
                    match interval.matches() {
                        Some(ok) => {
                            self.coverage.compared += 1;
                            self.coverage.mismatched += u64::from(!ok);
                        }
                        None if interval.observed_delta.is_none() => self.coverage.no_baseline += 1,
                        None => self.coverage.inconclusive += 1,
                    }
                    self.intervals.push(interval);
                }
            }
        }
        self.participation = ledger.changes;
        self.pending = ledger
            .meters
            .into_iter()
            .filter_map(|((player_state_net_guid, counter), state)| {
                (!state.terms.is_empty()).then_some(Pending {
                    player_state_net_guid,
                    counter,
                    terms: state.terms,
                })
            })
            .collect();
        Ok(())
    }
}
