//! Pair settings by exact component and transitions by actor, component,
//! millisecond and literal code. Never carry forward through a refused write.
use super::{
    Field, History, Lifetime, Position, Setting, SmokeProgram, Timer, TimerValue, TrapKind,
};
use crate::gameplay::actors::Actors;
use std::collections::{BTreeMap, BTreeSet};

const ROLES: [&str; 5] = [
    "ExpandTimer",
    "ActiveTimer",
    "EndTelegraph",
    "ContractTimer",
    "DestroyTimer",
];

fn key(at: Position) -> (u32, Option<u32>) {
    (at.source.actor_net_guid, at.source.object_net_guid)
}

fn schedule(ordered: [&[&Setting]; 5], lifetime: Lifetime) -> Option<SmokeProgram> {
    let [[expand], [active], middle, [contract], [destroy]] = ordered else {
        return None;
    };
    let telegraph = match middle {
        [] if lifetime
            .path
            .ends_with(".GameObject_Rift_E_SmokeZone_Fake_C") =>
        {
            None
        }
        [t] => Some((*t).clone()),
        _ => return None,
    };
    let mut ids = BTreeSet::new();
    for s in ordered.into_iter().flatten() {
        let start = s.expiry.at.source;
        if s.duration.as_ref()?.at.source.time_ms != start.time_ms
            || !ids.insert(start.object_net_guid?)
        {
            return None;
        }
    }
    Some(SmokeProgram {
        lifetime,
        expand: (*expand).clone(),
        active: (*active).clone(),
        telegraph,
        contract: (*contract).clone(),
        destroy: (*destroy).clone(),
    })
}

impl History {
    pub(super) fn fold(&mut self, actors: &Actors, channels: &BTreeMap<u32, u32>) {
        self.settings();
        self.schedules(actors, channels);
        self.links();
    }

    fn settings(&mut self) {
        let mut active = BTreeMap::new();
        let mut pending = BTreeMap::new();
        let mut refused = self
            .refused
            .iter()
            .filter(|r| r.field == Field::Timer)
            .peekable();
        for t in &self.timers {
            while let Some(r) =
                refused.next_if(|e| e.first.field_row_ordinal < t.at.field_row_ordinal)
            {
                active.remove(&key(r.first));
                pending.remove(&key(r.first));
            }
            let k = key(t.at);
            match t.value {
                TimerValue::Duration(_) | TimerValue::OmittedDuration => {
                    pending.insert(k, t);
                }
                TimerValue::Expiry(_) | TimerValue::Stop => {
                    if let Some(i) = active.remove(&k) {
                        let v: &mut Setting = &mut self.settings[i];
                        v.next_command = Some(t.clone());
                    }
                    let duration = pending.remove(&k).cloned();
                    if matches!(t.value, TimerValue::Expiry(_)) {
                        active.insert(k, self.settings.len());
                        self.settings.push(Setting {
                            expiry: t.clone(),
                            duration,
                            next_command: None,
                        });
                    }
                }
            }
        }
    }

    fn schedules(&mut self, actors: &Actors, channels: &BTreeMap<u32, u32>) {
        let mut sets = BTreeMap::<u32, BTreeMap<&str, Vec<&Setting>>>::new();
        for setting in &self.settings {
            let Timer { at, component, .. } = &setting.expiry;
            let actor = at.source.actor_net_guid;
            if ROLES.contains(&component.as_str())
                && actors
                    .get(actor)
                    .is_some_and(|a| a.opened.time == at.source.time_ms)
            {
                sets.entry(actor)
                    .or_default()
                    .entry(component.as_str())
                    .or_default()
                    .push(setting);
            }
        }
        for r in self.refused.iter().filter(|r| r.field == Field::Timer) {
            let src = r.first.source;
            if actors
                .get(src.actor_net_guid)
                .is_some_and(|a| a.opened.time == src.time_ms)
            {
                sets.remove(&src.actor_net_guid);
            }
        }
        for (actor, roles) in sets {
            let ordered = ROLES.map(|k| roles.get(k).map_or(&[][..], Vec::as_slice));
            let Some(lifetime) = channels
                .get(&actor)
                .and_then(|ch| Lifetime::read(actors, actor, *ch))
            else {
                continue;
            };
            if let Some(program) = schedule(ordered, lifetime) {
                self.smokes.push(program);
            }
        }
        self.smokes.sort_by_key(|p| {
            [&p.expand, &p.active, &p.contract, &p.destroy]
                .into_iter()
                .chain(p.telegraph.as_ref())
                .map(|s| s.expiry.at.field_row_ordinal)
                .min()
        });
    }

    fn links(&mut self) {
        let cut = |at: Position| (key(at), at.source.time_ms);
        let refused: BTreeSet<_> = self
            .refused
            .iter()
            .filter(|r| r.field == Field::Trap)
            .map(|r| cut(r.first))
            .collect();
        let mut groups = BTreeMap::new();
        for (i, t) in self.traps.iter().enumerate() {
            let k = cut(t.at);
            if !refused.contains(&k) {
                let (states, calls) = groups
                    .entry((k, t.code))
                    .or_insert_with(|| (Vec::new(), Vec::new()));
                match t.kind {
                    TrapKind::State => states.push(i),
                    TrapKind::Transition => calls.push(i),
                }
            }
        }
        for (states, calls) in groups.into_values() {
            let ([s], [c]) = (states.as_slice(), calls.as_slice()) else {
                continue;
            };
            let (state, command) = (self.traps[*s].at, self.traps[*c].at);
            if command.precedes(state) {
                self.traps[*s].counterpart = Some(command);
                self.traps[*c].counterpart = Some(state);
            }
        }
    }
}
