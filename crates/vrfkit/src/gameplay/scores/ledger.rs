//! Fold physical observations once after resolving stable team membership.

use super::{
    Action, Counter, Error, History, Hit, Interval, Kind, Origin, Participation, Pending, Position,
    Reason, Side, Term, Write,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
struct Queue {
    last: Option<Write>,
    terms: Vec<Term>,
    suppressed_damage: u64,
    unresolved_sections: u64,
}

#[derive(Default)]
struct Ledger {
    live: BTreeSet<u32>,
    queues: BTreeMap<(u32, Counter), Queue>,
    changes: Vec<Participation>,
}

impl Ledger {
    fn participation(&mut self, position: Position, state: u32, reason: Reason) {
        let changed = if reason.active() {
            self.live.insert(state)
        } else {
            self.live.remove(&state)
        };
        self.changes.push(Participation {
            position,
            player_state_net_guid: state,
            reason,
            changed,
        });
    }

    fn credit(&mut self, owner: u32, term: Term) {
        let mut push = |counter| {
            self.queues
                .entry((owner, counter))
                .or_default()
                .terms
                .push(term)
        };
        match term.kind {
            Kind::Kill { .. } => push(Counter::Kills),
            Kind::Death => return push(Counter::Deaths),
            Kind::Assist { .. } => push(Counter::Assists),
            _ => {}
        }
        push(Counter::Score);
    }

    fn hit(
        &mut self,
        hit: usize,
        entry: &Hit,
        sides: &BTreeMap<u32, Side>,
        counts: &mut super::Coverage,
    ) -> Result<(), Error> {
        let row = entry.position.field_row_ordinal;
        let d = &entry.damage;
        let victim = entry.victim_player_state;
        let side = sides.get(&victim).ok_or(Error::Binding { row })?.team;
        let damager = d.damager_player_state;
        let opposing = sides.get(&damager).is_some_and(|s| s.team != side);
        let term = |kind| Term {
            hit,
            field_row_ordinal: row,
            kind,
        };
        if opposing {
            let mut points = entry
                .unsuppressed_damage_points()
                .ok_or(Error::Damage { row })?;
            let queue = self.queues.entry((damager, Counter::Score)).or_default();
            if entry.suppression.is_some() {
                queue.suppressed_damage += u64::from(points);
                queue.unresolved_sections += u64::from(entry.unresolved_section().is_some());
                points = 0;
            }
            queue.terms.push(term(Kind::Damage { points }));
        }
        if !d.killed_target || d.damage_type == 0 {
            counts.null_type_lethals += u64::from(d.killed_target);
            return Ok(());
        }

        if !entry.bomb_explosion {
            self.credit(victim, term(Kind::Death));
        }
        if opposing {
            let alive = self
                .live
                .iter()
                .filter(|p| sides.get(p).is_some_and(|s| s.team == side))
                .count();
            if !self.live.contains(&victim) || !(1..=5).contains(&alive) {
                return Err(Error::Roster { row });
            }
            self.credit(damager, term(Kind::Kill { alive: alive as u8 }));
        }
        if d.kills_for_killer >= 2 && sides.contains_key(&damager) {
            self.credit(damager, term(Kind::Multi { opposing }));
        }
        self.participation(entry.position, victim, Reason::Lethal { hit });

        if let Some(assists) = &d.assists {
            let position = entry.assists_position.ok_or(Error::Damage { row })?;
            for (index, assist) in assists.iter().enumerate() {
                let who = assist.values.player_state_net_guid;
                let code = assist.values.assist_type;
                if !(1..=15).contains(&code) {
                    return Err(Error::Damage {
                        row: position.field_row_ordinal,
                    });
                }
                if sides.get(&who).ok_or(Error::Binding { row })?.team == side {
                    counts.same_side_assists += 1;
                    continue;
                }
                self.credit(
                    who,
                    Term {
                        hit,
                        field_row_ordinal: position.field_row_ordinal,
                        kind: Kind::Assist {
                            index: index as u8,
                            code,
                        },
                    },
                );
            }
        }
        Ok(())
    }

    fn write(&mut self, counter: Counter, write: Write, origin: Origin) -> Result<Interval, Error> {
        let owner = write.position.source.actor_net_guid;
        let q = self.queues.entry((owner, counter)).or_default();
        let ordinal = write.position.field_row_ordinal;
        let prior = q.last.map(|p| p.position);
        if prior.is_some_and(|p| {
            p.field_row_ordinal >= ordinal
                || p.source.object_net_guid != write.position.source.object_net_guid
        }) || q.terms.iter().any(|t| {
            t.field_row_ordinal >= ordinal
                || prior.is_some_and(|p| p.field_row_ordinal >= t.field_row_ordinal)
        }) {
            return Err(Error::Incomplete);
        }
        let previous = q.last.replace(write);
        let terms = std::mem::take(&mut q.terms);
        let base = previous
            .map(|p| p.value)
            .or((origin == Origin::Zero).then_some(0));
        let observed_delta = base.map(|v| i64::from(write.value) - i64::from(v));
        Ok(Interval {
            counter,
            write,
            previous,
            observed_delta,
            suppressed_damage: std::mem::take(&mut q.suppressed_damage),
            unresolved_sections: std::mem::take(&mut q.unresolved_sections),
            terms,
        })
    }
}

impl History {
    pub(super) fn compare(&mut self, actions: Vec<Action>) -> Result<(), Error> {
        let mut ledger = Ledger::default();
        for action in actions {
            match action {
                Action::Participation(position, state, reason) => {
                    if self.sides.contains_key(&state) {
                        ledger.participation(position, state, reason);
                    }
                }
                Action::Hit(i) => {
                    ledger.hit(i, &self.hits[i], &self.sides, &mut self.coverage)?;
                }
                Action::Write(counter, write) => {
                    if !self
                        .sides
                        .contains_key(&write.position.source.actor_net_guid)
                    {
                        return Err(Error::Binding {
                            row: write.position.field_row_ordinal,
                        });
                    }
                    let interval = ledger.write(counter, write, self.origin)?;
                    if let Some(matched) = interval.matches() {
                        self.coverage.compared += 1;
                        self.coverage.mismatched += u64::from(!matched);
                    } else if interval.observed_delta.is_none() {
                        self.coverage.no_baseline += 1;
                    } else {
                        self.coverage.inconclusive += 1;
                    }
                    self.intervals.push(interval);
                }
            }
        }
        self.participation = ledger.changes;
        for ((player_state_net_guid, counter), q) in ledger.queues {
            if !q.terms.is_empty() {
                self.pending.push(Pending {
                    player_state_net_guid,
                    counter,
                    terms: q.terms,
                });
            }
        }
        Ok(())
    }
}
