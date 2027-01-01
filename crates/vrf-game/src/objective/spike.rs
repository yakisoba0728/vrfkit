#![forbid(unsafe_code)]

//! Detailed defuse properties, RPCs and beep timing. Review consumers
//! select this projection independently of the round-level spike summary.
mod capture;
mod windows;
use crate::counters::Position;
pub(crate) use capture::{Builder, call};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Bomb {
    pub net_guid: u32,
    pub opening: u64,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Idle,
    Defusing,
    Completed,
}
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum Value {
    State(State),
    Defuser(u32),
    Progress(f64),
    Section(u8),
    CompletionFlag(bool),
}
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct Write {
    pub bomb: Bomb,
    pub position: Position,
    pub value: Value,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    Cancelled,
    Completed,
    Superseded,
    Censored,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Window {
    pub bomb: Bomb,
    pub start: Option<usize>,
    pub end: Option<usize>,
    pub outcome: End,
    pub character: Option<u32>,
    pub conflict: bool,
    pub completion_flag: Option<usize>,
    pub completion_call: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum Event {
    Start(u32),
    Stop,
    Checkpoint { character: u32, progress: f64 },
    Defused(u32),
}
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct Call {
    pub first: Position,
    pub last_row: u64,
    pub event: Event,
}

#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct Clock {
    pub bomb: Bomb,
    pub position: Position,
    pub remaining_s: f64,
}
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct Beep {
    pub bomb: Bomb,
    pub position: Position,
    pub state_code: Option<u8>,
    pub previous_gap_ms: Option<u32>,
    pub prior_clock: Option<Clock>,
    pub next_clock: Option<Clock>,
}

impl Beep {
    /// Ties prefer the earlier sample.
    pub fn nearest(&self) -> Option<Clock> {
        let t = self.position.source.time_ms;
        match (self.prior_clock, self.next_clock) {
            (Some(a), Some(b))
                if b.position.source.time_ms.abs_diff(t)
                    < a.position.source.time_ms.abs_diff(t) =>
            {
                Some(b)
            }
            (prior, next) => prior.or(next),
        }
    }
    pub fn band_agrees(&self) -> Option<bool> {
        let state = match self.state_code {
            None => 0,
            Some(n @ 1..=4) => n,
            _ => return None,
        };
        let seconds = self.prior_clock?.remaining_s;
        let band = [20., 10., 5., 0.9]
            .into_iter()
            .filter(|&bound| seconds <= bound)
            .count();
        Some(usize::from(state) == band)
    }
}

#[derive(Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct History {
    pub writes: Vec<Write>,
    pub calls: Vec<Call>,
    pub windows: Vec<Window>,
    pub clocks: Vec<Clock>,
    pub beeps: Vec<Beep>,
    pub refused: Vec<u64>,
}
impl History {
    pub fn for_bomb(&self, bomb: Bomb) -> impl Iterator<Item = &Write> {
        self.writes.iter().filter(move |w| w.bomb == bomb)
    }
    pub fn windows_for(&self, bomb: Bomb) -> impl Iterator<Item = &Window> {
        self.windows.iter().filter(move |w| w.bomb == bomb)
    }
    pub fn beeps_for(&self, bomb: Bomb) -> impl Iterator<Item = &Beep> {
        self.beeps.iter().filter(move |w| w.bomb == bomb)
    }
    pub fn clocks_for(&self, bomb: Bomb) -> impl Iterator<Item = &Clock> {
        self.clocks.iter().filter(move |w| w.bomb == bomb)
    }
    pub fn defusing_at(&self, bomb: Bomb, row: u64) -> Option<&Window> {
        let ordinal = |i: usize| self.writes.get(i).map(|w| w.position.field_row_ordinal);
        self.windows_for(bomb).find(|w| {
            match (w.start.and_then(ordinal), w.end.and_then(ordinal)) {
                (Some(begin), Some(end)) => (begin..end).contains(&row),
                _ => false,
            }
        })
    }
    pub fn completions(&self) -> impl Iterator<Item = &Window> {
        self.windows.iter().filter(|w| w.outcome == End::Completed)
    }
    pub fn confirmed_completions(&self) -> impl Iterator<Item = &Window> {
        self.completions().filter(|w| {
            let flag = w.completion_flag.and_then(|i| self.writes.get(i));
            let event = w
                .completion_call
                .and_then(|i| self.calls.get(i))
                .map(|c| c.event);
            !w.conflict
                && flag.is_some_and(|f| f.bomb == w.bomb && f.value == Value::CompletionFlag(true))
                && matches!(event, Some(Event::Defused(id)) if Some(id) == w.character)
        })
    }
}
