#![forbid(unsafe_code)]

//! Merge motion tracks with timed state changes, round boundaries and gaps.

use super::schema::{NULL, TICKS, Table, interval, rows};
use crate::error;
use pyo3::prelude::*;
use serde_json::Value;
use std::{
    cmp::Reverse,
    collections::{BinaryHeap, HashMap},
};

const YES: &Value = &Value::Bool(true);
const NO: &Value = &Value::Bool(false);

#[derive(Clone, Copy)]
struct State<'a> {
    alive: &'a Value,
    hp: &'a Value,
    armor: &'a Value,
    weapon: &'a Value,
}

impl Default for State<'_> {
    fn default() -> Self {
        Self {
            alive: NULL,
            hp: NULL,
            armor: NULL,
            weapon: NULL,
        }
    }
}

impl<'a> State<'a> {
    fn write(&mut self, change: &'a Value) {
        if let Some(hp) = change.get("hp") {
            self.hp = hp;
            self.alive = match hp.as_f64() {
                Some(v) if v > 0.0 => YES,
                Some(_) => NO,
                None => NULL,
            };
        }
        if let Some(value) = change.get("armor") {
            self.armor = value;
        }
        if let Some(value) = change.get("weapon") {
            self.weapon = value;
        }
    }
}

#[derive(Default)]
struct Snapshot<'a> {
    players: HashMap<u64, State<'a>>,
    spike: Option<&'a Value>,
}

impl<'a> Snapshot<'a> {
    fn event(&mut self, row: &'a Value) {
        match row["kind"].as_str() {
            Some("kill" | "revive") => {
                let revive = row["kind"] == "revive";
                let key = if revive { "p" } else { "target" };
                if let Some(id) = row[key].as_u64() {
                    let state = self.players.entry(id).or_default();
                    state.alive = if revive { YES } else { NO };
                    if revive || state.hp.as_f64() != Some(0.0) {
                        state.hp = NULL;
                    }
                }
            }
            Some("carry" | "drop" | "plant" | "defuse" | "explode") => self.spike = Some(row),
            _ => {}
        }
    }

    fn possession(&self, ms: u64, id: u64) -> &'static Value {
        match self.spike {
            None => NULL,
            Some(row) if row["end"].as_u64().is_some_and(|end| ms >= end) => NULL,
            Some(row) if row["kind"] == "carry" && row["p"] == id => YES,
            Some(_) => NO,
        }
    }
}

// Merge per-player tracks by (time, local id). Only the next sample per
// player is in the heap. State writes precede events at the same millisecond.
pub(super) fn tick_table<'a>(doc: &'a Value, fields: &[usize]) -> PyResult<Table<'a>> {
    let tracks = rows(&doc["tracks"]);
    let rounds = rows(&doc["rounds"]);
    let players: HashMap<_, _> = rows(&doc["players"])
        .iter()
        .filter_map(|p| Some((p["id"].as_u64()?, p)))
        .collect();
    let mut heap = BinaryHeap::new();
    let mut count = 0;
    let mut resets = Vec::new();
    for (i, track) in tracks.iter().enumerate() {
        let id = track["p"].as_u64().ok_or_else(error::decode)?;
        let samples = rows(&track["samples"]);
        if samples.len() % 6 != 0 {
            return Err(error::decode());
        }
        count += samples.len() / 6;
        if let Some(first) = samples.first() {
            heap.push(Reverse((
                first.as_u64().ok_or_else(error::decode)?,
                id,
                i,
                0,
            )));
        }
        for mark in rows(&track["cuts"]).iter().chain(rows(&track["gaps"])) {
            resets.push((mark.as_u64().ok_or_else(error::decode)?, id));
        }
    }
    let mut table = Table::new(fields.iter().map(|&i| TICKS[i]), count);
    resets.sort_unstable();
    let mut resets = resets.into_iter().peekable();
    let mut changes = rows(&doc["states"]).iter().peekable();
    let mut events = rows(&doc["events"]).iter().peekable();
    let mut snapshot = Snapshot::default();
    let mut previous = None;
    while let Some(Reverse((ms, id, i, offset))) = heap.pop() {
        let track = &tracks[i];
        let samples = rows(&track["samples"]);
        let sample = &samples[offset..offset + 6];
        let player = players.get(&id).ok_or_else(error::decode)?;
        let (start, round) = interval(rounds, ms);
        if previous != Some(start) {
            snapshot = Snapshot::default();
            previous = Some(start);
        }
        loop {
            let state_time = changes
                .peek()
                .and_then(|s| s["t"].as_u64())
                .unwrap_or(u64::MAX);
            let event_time = events
                .peek()
                .and_then(|e| e["t"].as_u64())
                .unwrap_or(u64::MAX);
            let reset_time = resets.peek().map_or(u64::MAX, |r| r.0);
            let next = state_time.min(event_time).min(reset_time);
            if next > ms {
                break;
            }
            if next == reset_time {
                if let Some((_, p)) = resets.next() {
                    snapshot.players.remove(&p);
                }
            } else if next == state_time {
                let change = changes.next().ok_or_else(error::decode)?;
                if next >= start {
                    let p = change["p"].as_u64().ok_or_else(error::decode)?;
                    snapshot.players.entry(p).or_default().write(change);
                }
            } else {
                let event = events.next().ok_or_else(error::decode)?;
                if next >= start {
                    snapshot.event(event);
                }
            }
        }
        let state = snapshot.players.get(&id).copied().unwrap_or_default();
        let row = [
            &sample[0],
            &round["number"],
            &track["p"],
            &player["team"],
            &player["agent"],
            &sample[1],
            &sample[2],
            &sample[3],
            &sample[4],
            &sample[5],
            state.alive,
            state.hp,
            state.armor,
            state.weapon,
            snapshot.possession(ms, id),
        ];
        for (column, &index) in table.columns.iter_mut().zip(fields) {
            column.push(row[index])?;
        }
        if let Some(next) = samples.get(offset + 6) {
            heap.push(Reverse((
                next.as_u64().ok_or_else(error::decode)?,
                id,
                i,
                offset + 6,
            )));
        }
    }
    Ok(table)
}
