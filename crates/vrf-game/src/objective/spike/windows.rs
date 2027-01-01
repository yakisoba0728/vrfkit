#![forbid(unsafe_code)]

//! Property writes can precede or follow the completion within one packet.
//! Only a single completion and flag in the same packet can corroborate.
use super::{Bomb, Call, End, Event, State, Value, Window, Write};
use crate::association::associate;
use std::collections::BTreeMap;

type Stamp = (u32, u32);
#[derive(Default)]
struct StateAtBomb {
    pending: Option<(Stamp, u32)>,
    open: Option<usize>,
    last_complete: Option<(Stamp, usize)>,
}

#[derive(Default)]
struct Completion {
    count: usize,
    flag: Option<usize>,
    duplicate: bool,
}

impl StateAtBomb {
    fn defuser(&mut self, windows: &mut [Window], stamp: Stamp, character: u32) {
        self.pending = None;
        if character == 0 {
            return;
        }
        let completed = self
            .last_complete
            .filter(|(at, _)| *at == stamp)
            .map(|(_, i)| i);
        if let Some(i) = self.open.or(completed) {
            let target = &mut windows[i];
            target.conflict |= *target.character.get_or_insert(character) != character;
        } else {
            self.pending = Some((stamp, character));
        }
    }
    fn transition(
        &mut self,
        windows: &mut Vec<Window>,
        bomb: Bomb,
        stamp: Stamp,
        index: usize,
        state: State,
    ) {
        self.last_complete = None;
        let character = self
            .pending
            .take()
            .filter(|(at, _)| *at == stamp)
            .map(|(_, v)| v);
        let closed = self.open.take();
        if let Some(i) = closed {
            let old = &mut windows[i];
            old.end = Some(index);
            old.outcome = match state {
                State::Idle => End::Cancelled,
                State::Defusing => End::Superseded,
                State::Completed => End::Completed,
            };
        }
        let starts = match state {
            State::Idle => return,
            State::Defusing => {
                self.open = Some(windows.len());
                true
            }
            State::Completed => {
                self.last_complete = Some((stamp, closed.unwrap_or(windows.len())));
                if closed.is_some() {
                    return;
                }
                false
            }
        };
        windows.push(Window {
            bomb,
            character,
            conflict: false,
            start: starts.then_some(index),
            end: (!starts).then_some(index),
            outcome: if starts {
                End::Censored
            } else {
                End::Completed
            },
            completion_flag: None,
            completion_call: None,
        })
    }
}

pub(super) fn build(writes: &[Write], calls: &[Call]) -> Vec<Window> {
    let mut states = BTreeMap::<Bomb, StateAtBomb>::new();
    let mut markers = BTreeMap::<_, Completion>::new();
    let stamp = |w: &Write| (w.position.source.packet_id, w.position.source.time_ms);
    let mut windows = Vec::new();
    for (i, w) in writes.iter().enumerate() {
        let at = stamp(w);
        let key = (w.bomb, at);
        match w.value {
            Value::CompletionFlag(_) => {
                let m = markers.entry(key).or_default();
                m.duplicate |= m.flag.replace(i).is_some();
            }
            Value::Defuser(id) => states
                .entry(w.bomb)
                .or_default()
                .defuser(&mut windows, at, id),
            Value::State(state) => {
                if state == State::Completed {
                    markers.entry(key).or_default().count += 1
                }
                states
                    .entry(w.bomb)
                    .or_default()
                    .transition(&mut windows, w.bomb, at, i, state);
            }
            _ => {}
        }
    }
    let completed = windows.iter().map(|w| {
        if w.outcome != End::Completed {
            return None;
        }
        Some((w.character?, writes[w.end?].position.source.time_ms))
    });
    let defused = calls.iter().map(|c| match c.event {
        Event::Defused(id) => Some((id, c.first.source.time_ms)),
        _ => None,
    });
    let links = associate(completed, defused, 0);
    for (w, link) in windows.iter_mut().zip(links.forward) {
        if w.outcome != End::Completed {
            continue;
        }
        if let Some(end) = w.end {
            if let Some(marker) = markers.get(&(w.bomb, stamp(&writes[end]))) {
                if marker.count == 1 && !marker.duplicate {
                    w.completion_flag = marker.flag
                }
            }
        }
        if !w.conflict {
            w.completion_call = link.index()
        }
    }
    windows
}
