#![forbid(unsafe_code)]

//! Interpret timer writes and state transitions per component. A rejected
//! write cuts only that timer's outstanding duration and previous setting.
use super::{
    Actors, Field, History, Lifetime, Position, Setting, SmokeProgram, Timer, TimerValue, TrapKind,
};
use std::collections::{BTreeMap, BTreeSet};

fn key(at: Position) -> (u32, Option<u32>) {
    (at.source.actor_net_guid, at.source.object_net_guid)
}
const STAGES: [&str; 5] = [
    "ExpandTimer",
    "ActiveTimer",
    "EndTelegraph",
    "ContractTimer",
    "DestroyTimer",
];
#[derive(Default)]
struct Timers<'a> {
    active: Option<usize>,
    duration: Option<&'a Timer>,
}

#[derive(Default)]
struct Opening<'a> {
    parts: [Option<&'a Setting>; 5],
    duplicate: bool,
}
impl<'a> Opening<'a> {
    fn insert(&mut self, stage: usize, setting: &'a Setting) {
        self.duplicate |= self.parts[stage].replace(setting).is_some();
    }
    fn complete(self, lifetime: Lifetime) -> Option<SmokeProgram> {
        if self.duplicate {
            return None;
        }
        let mut ids = BTreeSet::new();
        for setting in self.parts.into_iter().flatten() {
            let at = setting.expiry.at.source;
            if setting.duration.as_ref()?.at.source.time_ms != at.time_ms
                || !ids.insert(at.object_net_guid?)
            {
                return None;
            }
        }
        let [
            Some(expand),
            Some(active),
            telegraph,
            Some(contract),
            Some(destroy),
        ] = self.parts
        else {
            return None;
        };
        if telegraph.is_none()
            && !lifetime
                .path
                .ends_with(".GameObject_Rift_E_SmokeZone_Fake_C")
        {
            return None;
        }
        Some(SmokeProgram {
            lifetime,
            expand: expand.clone(),
            active: active.clone(),
            telegraph: telegraph.cloned(),
            contract: contract.clone(),
            destroy: destroy.clone(),
        })
    }
}
impl History {
    pub(super) fn fold(&mut self, actors: &Actors, channels: &BTreeMap<u32, u32>) {
        let mut components = BTreeMap::<_, Timers<'_>>::new();
        let mut refused = self
            .refused
            .iter()
            .filter(|r| r.field == Field::Timer)
            .peekable();
        for timer in &self.timers {
            while let Some(error) =
                refused.next_if(|r| r.first.field_row_ordinal < timer.at.field_row_ordinal)
            {
                components.remove(&key(error.first));
            }
            let pending = components.entry(key(timer.at)).or_default();
            match timer.value {
                TimerValue::Duration(_) | TimerValue::OmittedDuration => {
                    pending.duration = Some(timer)
                }
                TimerValue::Expiry(_) | TimerValue::Stop => {
                    if let Some(old) = pending.active.take() {
                        self.settings[old].next_command = Some(timer.clone());
                    }
                    let duration = pending.duration.take();
                    if matches!(timer.value, TimerValue::Expiry(_)) {
                        pending.active = Some(self.settings.len());
                        self.settings.push(Setting {
                            expiry: timer.clone(),
                            duration: duration.cloned(),
                            next_command: None,
                        });
                    }
                }
            }
        }
        self.schedules(actors, channels);
        self.link_traps();
    }
    fn schedules(&mut self, actors: &Actors, channels: &BTreeMap<u32, u32>) {
        let opening = |at: Position| {
            actors
                .get(at.source.actor_net_guid)
                .is_some_and(|a| a.opened.time == at.source.time_ms)
        };
        let mut sets = BTreeMap::<_, Opening<'_>>::new();
        for setting in &self.settings {
            let t = &setting.expiry;
            if !opening(t.at) {
                continue;
            }
            if let Some(stage) = STAGES.iter().position(|&s| s == t.component) {
                sets.entry(t.at.source.actor_net_guid)
                    .or_default()
                    .insert(stage, setting);
            }
        }
        for error in &self.refused {
            if error.field == Field::Timer && opening(error.first) {
                sets.remove(&error.first.source.actor_net_guid);
            }
        }
        self.smokes.extend(sets.into_iter().filter_map(|(id, set)| {
            let life = Lifetime::read(actors, id, *channels.get(&id)?)?;
            set.complete(life)
        }));
        self.smokes.sort_by_key(|p| {
            [&p.expand, &p.active, &p.contract, &p.destroy]
                .into_iter()
                .chain(p.telegraph.as_ref())
                .map(|v| v.expiry.at.field_row_ordinal)
                .min()
        });
    }
    fn link_traps(&mut self) {
        let group = |p: Position| (key(p), p.source.time_ms);
        let errors = self
            .refused
            .iter()
            .filter(|r| r.field == Field::Trap)
            .map(|r| group(r.first))
            .collect::<BTreeSet<_>>();
        let mut pairs = BTreeMap::<_, ([Option<usize>; 2], bool)>::new();
        for (i, trap) in self.traps.iter().enumerate() {
            let at = group(trap.at);
            if errors.contains(&at) {
                continue;
            }
            let (indices, bad) = pairs.entry((at, trap.code)).or_default();
            let slot = usize::from(trap.kind == TrapKind::Transition);
            *bad |= indices[slot].replace(i).is_some();
        }
        for (entries, duplicate) in pairs.into_values() {
            let [Some(state), Some(call)] = entries else {
                continue;
            };
            let read = self.traps[state].at;
            let sent = self.traps[call].at;
            if !duplicate && sent.precedes(read) {
                self.traps[state].counterpart = Some(sent);
                self.traps[call].counterpart = Some(read);
            }
        }
    }
}
