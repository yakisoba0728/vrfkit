#![forbid(unsafe_code)]
//! Tables from one checked main-stream traversal. Bundle's public row contract
//! is Serialize (its fields are private). Project it in memory, without writing
//! JSON text, re-parsing it or constructing a Python object for every row.

use crate::{error, input, input::Source};
use pyo3::{
    exceptions::PyValueError,
    prelude::*,
    types::{PyBytes, PyDict, PyInt, PyList, PyString},
};
use serde_json::{Value, json};
use std::{
    cmp::Reverse,
    collections::{BinaryHeap, HashMap},
    path::PathBuf,
};
use vrfkit::{
    RecordSink, ReplayEvent, ReplaySummary, ReplayVisitor,
    gameplay::{self, GameplayKind},
    vrfview::{Builder, Options, ViewError},
};

const TICKS: &[&str] = &[
    "time_ms",
    "round_number",
    "player",
    "team",
    "agent",
    "x",
    "y",
    "z",
    "yaw",
    "pitch",
    "alive",
    "hp",
    "armor",
    "weapon",
    "has_spike",
];
const EVENTS: &[(&str, &[&str])] = &[
    (
        "rounds",
        &[
            "round_number",
            "source_number",
            "start_ms",
            "end_ms",
            "live_ms",
            "post_ms",
            "attack",
            "winner",
            "result",
        ],
    ),
    (
        "kills",
        &[
            "time_ms",
            "round_number",
            "killer",
            "victim",
            "weapon",
            "hit_region",
            "headshot",
            "zoomed",
            "wallbang",
            "x",
            "y",
            "z",
        ],
    ),
    (
        "damage",
        &[
            "time_ms",
            "round_number",
            "attacker",
            "victim",
            "amount",
            "taken",
            "credit",
            "lethal",
            "weapon",
            "hit_region",
            "headshot",
            "zoomed",
            "wallbang",
            "x",
            "y",
            "z",
        ],
    ),
    (
        "shots",
        &[
            "time_ms",
            "round_number",
            "player",
            "weapon",
            "projectile_count",
            "ammo",
            "burst",
            "x",
            "y",
            "z",
            "vector_x",
            "vector_y",
            "vector_z",
        ],
    ),
    (
        "spike_events",
        &[
            "time_ms",
            "round_number",
            "kind",
            "player",
            "site",
            "x",
            "y",
            "z",
            "end_ms",
            "active",
            "seconds",
            "section",
        ],
    ),
    (
        "economy",
        &[
            "time_ms",
            "round_number",
            "player",
            "kind",
            "credits",
            "primary",
            "sidearm",
            "armor_type",
            "reward_name",
            "instances",
        ],
    ),
    ("players", &["player", "team", "agent"]),
    (
        "gameplay_events",
        &[
            "ordinal",
            "time_ms",
            "kind",
            "round_number",
            "killer_net_guid",
            "victim_net_guid",
            "character_net_guid",
            "completed_round",
            "phase",
            "player",
            "target",
            "weapon",
            "end_ms",
            "slot",
            "effect_agent",
        ],
    ),
];

#[pyfunction]
pub fn list_tick_fields() -> Vec<&'static str> {
    TICKS.to_vec()
}

#[pyfunction]
pub fn list_event_tables() -> Vec<&'static str> {
    EVENTS.iter().map(|&(name, _)| name).collect()
}

fn select(names: Option<Vec<String>>, available: &[&str]) -> PyResult<Vec<usize>> {
    let Some(names) = names else {
        return Ok((0..available.len()).collect());
    };
    let mut indices = Vec::new();
    for name in names {
        let Some(i) = available.iter().position(|&s| s == name) else {
            return Err(PyValueError::new_err("unknown tick field or event table"));
        };
        if indices.contains(&i) {
            return Err(PyValueError::new_err("duplicate tick field or event table"));
        }
        indices.push(i);
    }
    Ok(indices)
}

fn rate(value: &Bound<'_, PyAny>) -> PyResult<u16> {
    value
        .cast_exact::<PyInt>()
        .ok()
        .and_then(|n| n.extract::<u16>().ok())
        .filter(|&hz| hz <= 1000)
        .ok_or_else(|| {
            error::VrfInputError::new_err("sample_hz must be an integer from 0 through 1000")
        })
}

fn path_string<'py>(path: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyString>> {
    if let Ok(text) = path.cast_exact::<PyString>() {
        return Ok(text.clone());
    }
    if path.is_instance_of::<PyBytes>() {
        return Err(error::input());
    }
    let path_buf = path.extract::<PathBuf>().map_err(|_| error::input())?;
    path_buf
        .as_os_str()
        .into_pyobject(path.py())
        .map_err(|_| error::input())
}

fn names(selection: Option<&Bound<'_, PyAny>>) -> PyResult<Option<Vec<String>>> {
    selection
        .map(|v| {
            if let Ok(text) = v.cast::<PyString>() {
                Ok(vec![text.extract()?])
            } else {
                v.extract()
            }
        })
        .transpose()
}

/// Read selected movement and player state columns from a replay path.
#[pyfunction(signature = (path, sample_hz=12, fields=None))]
pub fn parse_ticks_columns(
    path: &Bound<'_, PyAny>,
    #[pyo3(from_py_with = rate)] sample_hz: u16,
    fields: Option<&Bound<'_, PyAny>>,
) -> PyResult<Py<PyDict>> {
    ticks(path_string(path)?.as_any(), sample_hz, names(fields)?)
}

/// Read selected movement and player state columns from exact replay bytes.
#[pyfunction(signature = (data, sample_hz=12, fields=None))]
pub fn parse_ticks_columns_bytes(
    data: &Bound<'_, PyBytes>,
    #[pyo3(from_py_with = rate)] sample_hz: u16,
    fields: Option<&Bound<'_, PyAny>>,
) -> PyResult<Py<PyDict>> {
    ticks(data, sample_hz, names(fields)?)
}

fn ticks(source: &Bound<'_, PyAny>, hz: u16, fields: Option<Vec<String>>) -> PyResult<Py<PyDict>> {
    let fields = select(fields, TICKS)?;
    input::run(source.py(), source, input::MAX_INPUT_BYTES, |data| {
        let doc = read(data, hz, true, false)?;
        let table = tick_table(&doc, &fields)?;
        Python::attach(|py| Ok(table.into_dict(py)?.unbind()))
    })
}

/// Read a mapping from event table names to columns from a replay path.
#[pyfunction(signature = (path, kinds=None))]
pub fn parse_events_columns(
    path: &Bound<'_, PyAny>,
    kinds: Option<&Bound<'_, PyAny>>,
) -> PyResult<Py<PyDict>> {
    tables(path_string(path)?.as_any(), None, names(kinds)?)
}

/// Read a mapping from event table names to columns from exact replay bytes.
#[pyfunction(signature = (data, kinds=None))]
pub fn parse_events_columns_bytes(
    data: &Bound<'_, PyBytes>,
    kinds: Option<&Bound<'_, PyAny>>,
) -> PyResult<Py<PyDict>> {
    tables(data, None, names(kinds)?)
}

/// Read all event tables and ticks in one traversal of a replay path.
#[pyfunction(signature = (path, sample_hz=12))]
pub fn parse_match_columns(
    path: &Bound<'_, PyAny>,
    #[pyo3(from_py_with = rate)] sample_hz: u16,
) -> PyResult<Py<PyDict>> {
    tables(path_string(path)?.as_any(), Some(sample_hz), None)
}

/// Read all event tables and ticks in one traversal of exact replay bytes.
#[pyfunction(signature = (data, sample_hz=12))]
pub fn parse_match_columns_bytes(
    data: &Bound<'_, PyBytes>,
    #[pyo3(from_py_with = rate)] sample_hz: u16,
) -> PyResult<Py<PyDict>> {
    tables(data, Some(sample_hz), None)
}

fn tables(
    source: &Bound<'_, PyAny>,
    hz: Option<u16>,
    kinds: Option<Vec<String>>,
) -> PyResult<Py<PyDict>> {
    let kinds = select(kinds, &list_event_tables())?;
    let view = hz.is_some() || kinds.iter().any(|&i| EVENTS[i].0 != "gameplay_events");
    input::run(source.py(), source, input::MAX_INPUT_BYTES, |data| {
        // Event-only queries need just the endpoints and discontinuities
        // of the movement tracks. Sampling never changes the timeline.
        let mut doc = read(data, hz.unwrap_or(1), view, !kinds.is_empty())?;
        if kinds.iter().any(|&i| EVENTS[i].0 == "economy") {
            doc["economy"] = economy(&doc);
        }
        let ticks = hz
            .map(|_| tick_table(&doc, &(0..TICKS.len()).collect::<Vec<_>>()))
            .transpose()?;
        let events = event_tables(&doc, &kinds);
        Python::attach(|py| {
            let out = PyDict::new(py);
            for (name, table) in events {
                out.set_item(name, table.into_dict(py)?)?;
            }
            if let Some(table) = ticks {
                out.set_item("ticks", table.into_dict(py)?)?;
            }
            Ok(out.unbind())
        })
    })
}

// Native observations remain in physical order, including repeated phases.
// Viewer projections are ordered by replay time and use local player numbers.
struct Sink {
    view: Option<Builder>,
    collect: bool,
    stream: Vec<Value>,
}

impl Sink {
    fn record(&mut self, time: u32, kind: GameplayKind) -> PyResult<()> {
        use GameplayKind::*;
        if self.stream.len() >= 1 << 20 {
            return Err(error::limit());
        }
        let mut row = json!({"ordinal": self.stream.len(), "time_ms": time, "kind": kind.as_str()});
        match kind {
            RoundStarted { round_number } => row["round_number"] = round_number.into(),
            CharacterDeath { killer, victim } => {
                row["killer_net_guid"] = killer.net_guid.into();
                row["victim_net_guid"] = victim.net_guid.into();
            }
            CharacterUltimateUsed { character } => {
                row["character_net_guid"] = character.net_guid.into()
            }
            SwitchTeams { completed_round } => row["completed_round"] = completed_round.into(),
            RoundPhaseObserved(phase) => row["phase"] = phase.wire_value().into(),
            SpikePlanted | SpikeDefused | SpikeExploded => {}
            _ => return Err(error::decode()),
        }
        self.stream.push(row);
        Ok(())
    }
}

fn view_error(err: ViewError) -> PyErr {
    match err {
        ViewError::Capacity => error::limit(),
        _ => error::decode(),
    }
}

impl ReplayVisitor for Sink {
    type Error = PyErr;

    fn visit(&mut self, event: ReplayEvent<'_>) -> PyResult<()> {
        if self.collect {
            match &event {
                ReplayEvent::ContainerEvent(chunk) => {
                    if let Some(item) = gameplay::native_event_with_activity(chunk)
                        .map_err(|_| error::container())?
                    {
                        self.record(chunk.time1, item.kind)?;
                    }
                }
                ReplayEvent::Records(rows) => {
                    for row in rows.fields {
                        if let Some(item) =
                            gameplay::round_phase_event(row).map_err(|_| error::decode())?
                        {
                            self.record(row.time_ms, item.kind)?;
                        }
                    }
                }
                _ => {}
            }
        }
        if let Some(view) = &mut self.view {
            view.visit(event).map_err(view_error)?;
        }
        Ok(())
    }
}

impl RecordSink for Sink {
    type Output = Value;

    fn finish(self, summary: &ReplaySummary) -> PyResult<Value> {
        let mut doc = match self.view.map(|v| v.finish(summary)) {
            Some(Ok(bundle)) => {
                // Bound the largest allocation before widening packed tracks.
                if bundle.counts()["movement"] > (512 << 20) / (6 * size_of::<Value>() as u64) {
                    return Err(error::limit());
                }
                serde_json::to_value(bundle).map_err(|_| error::decode())?
            }
            // A valid event-only replay need not have a roster or any poses.
            // Preserve its observed events without inventing any movement.
            Some(Err(ViewError::Roster | ViewError::Movement)) => untracked(summary, &self.stream),
            Some(Err(err)) => return Err(view_error(err)),
            None => json!({}),
        };
        doc["gameplay_events"] = Value::Array(self.stream);
        Ok(doc)
    }
}

fn read(data: Source<'_>, hz: u16, view: bool, collect: bool) -> PyResult<Value> {
    let options = Options::default()
        .with_sample_hz(hz)
        .map_err(|_| error::input())?;
    let requirements = if view {
        options.requirements()
    } else {
        vrfkit::ReadOptions::default().with_movement(vrfkit::MovementMode::Counts)
    };
    let sink = Sink {
        view: view.then(|| Builder::new(options)),
        collect,
        stream: Vec::new(),
    };
    Ok(data
        .project(requirements, sink, std::convert::identity)?
        .value)
}

fn untracked(summary: &ReplaySummary, stream: &[Value]) -> Value {
    let mut players = Vec::new();
    let mut bodies = HashMap::new();
    for (_, player) in &summary.players {
        let id = player.subject.as_ref().map(|_| players.len() + 1);
        if let Some(id) = id {
            players.push(json!({"id": id}));
        }
        for &body in &player.character_net_guids {
            bodies
                .entry(u64::from(body))
                .and_modify(|p| *p = None)
                .or_insert(id);
        }
    }
    let player = |v: &Value| v.as_u64().and_then(|i| bodies.get(&i).copied().flatten());
    let mut starts = Vec::new();
    let mut events = Vec::new();
    for event in stream {
        let time = &event["time_ms"];
        let item = match event["kind"].as_str() {
            Some("round_started") => {
                starts.push(event);
                continue;
            }
            Some("character_death") => json!({"t": time, "kind": "kill",
                "p": player(&event["killer_net_guid"]), "target": player(&event["victim_net_guid"])}),
            Some("spike_planted") => json!({"t": time, "kind": "plant"}),
            Some("spike_defused") => json!({"t": time, "kind": "defuse"}),
            Some("spike_exploded") => json!({"t": time, "kind": "explode"}),
            _ => continue,
        };
        events.push(item);
    }
    events.sort_by_key(|e| e["t"].as_u64());
    starts.sort_by_key(|e| e["time_ms"].as_u64());
    let rounds = starts
        .iter()
        .enumerate()
        .map(|(i, row)| {
            json!({
                "number": i + 1, "sourceNumber": row["round_number"], "start": row["time_ms"],
                "end": starts.get(i + 1).map(|next| &next["time_ms"])
            })
        })
        .collect();
    let mut doc = json!({});
    doc["players"] = Value::Array(players);
    doc["rounds"] = Value::Array(rounds);
    doc["events"] = Value::Array(events);
    doc
}

// Borrow the projected scalars until Python takes ownership. In particular a
// repeated weapon or team is not cloned once per movement sample.
struct Table<'a> {
    columns: Vec<(&'static str, Vec<&'a Value>)>,
}

impl<'a> Table<'a> {
    fn new(names: impl IntoIterator<Item = &'static str>, capacity: usize) -> Self {
        Self {
            columns: names
                .into_iter()
                .map(|name| (name, Vec::with_capacity(capacity)))
                .collect(),
        }
    }

    fn row(&mut self, mut value: impl FnMut(&str) -> &'a Value) {
        for (name, column) in &mut self.columns {
            column.push(value(name));
        }
    }

    fn into_dict(self, py: Python<'_>) -> PyResult<Bound<'_, PyDict>> {
        let out = PyDict::new(py);
        for (name, cells) in self.columns {
            py.check_signals()?;
            let first = cells
                .iter()
                .find(|v| !v.is_null())
                .copied()
                .unwrap_or(&Value::Null);
            let list = match first {
                Value::Null | Value::Bool(_) => PyList::new(py, cells.iter().map(|v| v.as_bool()))?,
                Value::Number(n) if n.is_f64() => {
                    PyList::new(py, cells.iter().map(|v| v.as_f64()))?
                }
                Value::Number(_) => PyList::new(py, cells.iter().map(|v| v.as_i64()))?,
                Value::String(_) => {
                    let mut labels = HashMap::new();
                    PyList::new(
                        py,
                        cells.iter().map(|v| {
                            v.as_str().map(|s| {
                                labels
                                    .entry(s)
                                    .or_insert_with(|| PyString::new(py, s))
                                    .clone()
                            })
                        }),
                    )?
                }
                _ => return Err(error::decode()),
            };
            out.set_item(name, list)?;
        }
        Ok(out)
    }
}

fn rows(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

fn round_at(rounds: &[Value], ms: u64) -> &Value {
    interval(rounds, ms).1
}

// A clock gap has its own lower bound. An observation between the last
// pose and the prior round's end must not carry into that gap.
fn interval(rounds: &[Value], ms: u64) -> (u64, &Value) {
    let n = rounds.partition_point(|r| r["start"].as_u64().is_some_and(|start| start <= ms));
    let Some(round) = n.checked_sub(1).and_then(|i| rounds.get(i)) else {
        return (0, NULL);
    };
    match round["end"].as_u64() {
        Some(end) if ms >= end => (end, NULL),
        _ => (round["start"].as_u64().unwrap_or_default(), round),
    }
}

fn event_tables<'a>(doc: &'a Value, kinds: &[usize]) -> Vec<(&'static str, Table<'a>)> {
    let rounds = rows(&doc["rounds"]);
    let mut tables: Vec<_> = kinds
        .iter()
        .map(|&i| {
            let (name, fields) = EVENTS[i];
            (name, Table::new(fields.iter().copied(), 0))
        })
        .collect();
    for (name, table) in &mut tables {
        match *name {
            "players" => {
                for player in rows(&doc["players"]) {
                    table.row(|key| &player[if key == "player" { "id" } else { key }]);
                }
            }
            "rounds" => {
                for round in rounds {
                    table.row(|key| {
                        &round[match key {
                            "round_number" => "number",
                            "source_number" => "sourceNumber",
                            "start_ms" => "start",
                            "end_ms" => "end",
                            "live_ms" => "live",
                            "post_ms" => "post",
                            _ => key,
                        }]
                    });
                }
            }
            "gameplay_events" => {
                for event in rows(&doc["gameplay_events"]) {
                    table.row(|key| &event[key]);
                }
            }
            "economy" => {
                for record in rows(&doc["economy"]) {
                    let round = round_at(rounds, record["t"].as_u64().unwrap_or_default());
                    table.row(|key| match key {
                        "time_ms" => &record["t"],
                        "round_number" => &round["number"],
                        "player" => &record["p"],
                        "armor_type" => &record["armorType"],
                        _ => &record[key],
                    });
                }
            }
            _ => {}
        }
    }
    for event in rows(&doc["events"]) {
        let kind = match event["kind"].as_str() {
            Some("kill") => "kills",
            Some("damage") => "damage",
            Some("shot") => "shots",
            Some(
                "plant" | "planting" | "defuse" | "defusing" | "explode" | "carry" | "drop"
                | "progress" | "fuse",
            ) => "spike_events",
            _ => continue,
        };
        let Some((_, table)) = tables.iter_mut().find(|(name, _)| *name == kind) else {
            continue;
        };
        let round = round_at(rounds, event["t"].as_u64().unwrap_or_default());
        table.row(|key| match key {
            "time_ms" => &event["t"],
            "round_number" => &round["number"],
            "player" | "killer" | "attacker" => &event["p"],
            "victim" => &event["target"],
            "hit_region" => &event["hitRegion"],
            "headshot" => &event["head"],
            "projectile_count" => &event["projectileCount"],
            "end_ms" => &event["end"],
            "x" => &event["at"][0],
            "y" => &event["at"][1],
            "z" => &event["at"][2],
            "vector_x" => &event["vector"][0],
            "vector_y" => &event["vector"][1],
            "vector_z" => &event["vector"][2],
            _ => &event[key],
        });
    }
    tables
}

fn economy(doc: &Value) -> Value {
    let mut entries = Vec::new();
    for state in rows(&doc["states"]) {
        if state.get("credits").is_some() {
            let mut item = state.clone();
            item["kind"] = "credits".into();
            entries.push(item);
        }
    }
    for round in rows(&doc["rounds"]) {
        for kit in rows(&round["loadouts"]) {
            let mut item = kit.clone();
            item["kind"] = "loadout".into();
            item["t"] = round["live"].clone();
            entries.push(item);
        }
    }
    entries.sort_by_key(|e| e["t"].as_u64());
    Value::Array(entries)
}

const NULL: &Value = &Value::Null;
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
fn tick_table<'a>(doc: &'a Value, fields: &[usize]) -> PyResult<Table<'a>> {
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
        for ((_, column), &index) in table.columns.iter_mut().zip(fields) {
            column.push(row[index]);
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

#[cfg(test)]
mod tests {
    #![forbid(unsafe_code)]

    use super::*;

    fn column(table: &Table<'_>, name: &str) -> Value {
        let (_, items) = table.columns.iter().find(|(k, _)| *k == name).unwrap();
        Value::Array(items.iter().map(|v| (*v).clone()).collect())
    }

    #[test]
    fn merge_tracks_with_expiring_state_and_round_gaps() {
        let doc = json!({
            "players": [{"id": 1, "team": "Blue", "agent": "A"}, {"id": 2}],
            "rounds": [{"number": 1, "start": 10, "end": 60}, {"number": 2, "start": 70, "end": 80}],
            "tracks": [
                {"p": 2, "samples": [10, 5.0, 6.0, 0.0, 0.0, -1.0, 20, 6.0, 6.0, 0.0, 0.0, -1.0]},
                {"p": 1, "cuts": [40], "samples": [
                    10, 1.0, 1.0, 0.0, 30.0, 1.0, 20, 2.0, 1.0, 0.0, 30.0, 1.0,
                    30, 3.0, 1.0, 0.0, 30.0, 1.0, 40, 4.0, 1.0, 0.0, 30.0, 1.0,
                    60, 5.0, 1.0, 0.0, 30.0, 1.0, 70, 6.0, 1.0, 0.0, 30.0, 1.0
                ]}
            ],
            "states": [
                {"t": 10, "p": 1, "hp": 75.0, "weapon": "Rifle", "armor": 25.0},
                {"t": 20, "p": 1, "armor": null, "weapon": null},
                {"t": 55, "p": 1, "hp": 50.0}, {"t": 70, "p": 1, "hp": 100.0}
            ],
            "events": [
                {"kind": "carry", "p": 1, "t": 10, "end": 20},
                {"kind": "kill", "target": 1, "t": 20},
                {"kind": "revive", "p": 1, "t": 25},
                {"kind": "drop", "t": 35}, {"kind": "defuse", "t": 55}
            ]
        });
        let table = tick_table(&doc, &select(None, TICKS).unwrap()).unwrap();
        assert_eq!(column(&table, "player"), json!([1, 2, 1, 2, 1, 1, 1, 1]));
        assert_eq!(
            column(&table, "round_number"),
            json!([1, 1, 1, 1, 1, 1, null, 2])
        );
        assert_eq!(
            column(&table, "alive"),
            json!([true, null, false, null, true, null, null, true])
        );
        assert_eq!(
            column(&table, "hp"),
            json!([75.0, null, null, null, null, null, null, 100.0])
        );
        assert_eq!(
            column(&table, "weapon"),
            json!(["Rifle", null, null, null, null, null, null, null])
        );
        assert_eq!(
            column(&table, "armor"),
            json!([25.0, null, null, null, null, null, null, null])
        );
        assert_eq!(
            column(&table, "has_spike"),
            json!([true, false, null, null, null, false, null, null])
        );
        let projected = tick_table(&doc, &[9, 5]).unwrap();
        assert_eq!(projected.columns.len(), 2);
        assert_eq!(projected.columns[0].0, "pitch");
        assert_eq!(column(&table, "x"), column(&projected, "x"));
    }

    #[test]
    fn event_tables_keep_zeroes_missing_details_and_distinct_economy_rows() {
        let mut doc = json!({
            "rounds": [{"number": 1, "start": 0, "live": 10, "end": 20,
                "loadouts": [{"p": 1, "armorType": "Light"}]}],
            "states": [{"t": 0, "p": 1, "credits": 0}],
            "events": [
                {"t": 1, "kind": "kill", "target": 1},
                {"t": 3, "kind": "damage", "p": 2, "target": 1, "lethal": false, "amount": 2.0},
                {"t": 4, "kind": "shot", "p": 2, "ammo": 0, "vector": [0.0, 1.0, 0.0]},
                {"t": 20, "kind": "plant", "site": "C", "at": [-1.0, 2.0, 0.0]}
            ]
        });
        doc["economy"] = economy(&doc);
        let tables = event_tables(&doc, &select(None, &list_event_tables()).unwrap());
        let get = |name, key| column(&tables.iter().find(|(k, _)| *k == name).unwrap().1, key);
        assert_eq!(get("kills", "killer"), json!([null]));
        assert_eq!(get("damage", "lethal"), json!([false]));
        assert_eq!(get("shots", "vector_y"), json!([1.0]));
        assert_eq!(get("shots", "ammo"), json!([0]));
        assert_eq!(get("spike_events", "round_number"), json!([null]));
        assert_eq!(get("spike_events", "x"), json!([-1.0]));
        assert_eq!(get("economy", "kind"), json!(["credits", "loadout"]));
        assert_eq!(get("economy", "credits"), json!([0, null]));
        assert_eq!(get("players", "team"), json!([]));
    }
}
