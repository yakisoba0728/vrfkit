#![forbid(unsafe_code)]

//! Nullable scalar columns. Validate each value before handing rows to Python,
//! including columns that start with a run of missing values.

use crate::error;
use pyo3::{
    prelude::*,
    types::{PyDict, PyList, PyString},
};
use serde_json::Value;
use std::collections::HashMap;

#[derive(Clone, Copy)]
pub(super) enum Kind {
    Integer,
    Float,
    Boolean,
    Text,
}

use Kind::*;

type Field = (&'static str, Kind);

pub(super) const TICKS: &[Field] = &[
    ("time_ms", Integer),
    ("round_number", Integer),
    ("player", Integer),
    ("team", Text),
    ("agent", Text),
    ("x", Float),
    ("y", Float),
    ("z", Float),
    ("yaw", Float),
    ("pitch", Float),
    ("alive", Boolean),
    ("hp", Float),
    ("armor", Float),
    ("weapon", Text),
    ("has_spike", Boolean),
];

pub(super) const EVENTS: &[(&str, &[Field])] = &[
    (
        "rounds",
        &[
            ("round_number", Integer),
            ("source_number", Integer),
            ("start_ms", Integer),
            ("end_ms", Integer),
            ("live_ms", Integer),
            ("post_ms", Integer),
            ("attack", Text),
            ("winner", Text),
            ("result", Text),
        ],
    ),
    (
        "kills",
        &[
            ("time_ms", Integer),
            ("round_number", Integer),
            ("killer", Integer),
            ("victim", Integer),
            ("weapon", Text),
            ("hit_region", Text),
            ("headshot", Boolean),
            ("zoomed", Boolean),
            ("wallbang", Boolean),
            ("x", Float),
            ("y", Float),
            ("z", Float),
        ],
    ),
    (
        "damage",
        &[
            ("time_ms", Integer),
            ("round_number", Integer),
            ("attacker", Integer),
            ("victim", Integer),
            ("amount", Float),
            ("taken", Float),
            ("credit", Integer),
            ("lethal", Boolean),
            ("weapon", Text),
            ("hit_region", Text),
            ("headshot", Boolean),
            ("zoomed", Boolean),
            ("wallbang", Boolean),
            ("x", Float),
            ("y", Float),
            ("z", Float),
        ],
    ),
    (
        "shots",
        &[
            ("time_ms", Integer),
            ("round_number", Integer),
            ("player", Integer),
            ("weapon", Text),
            ("projectile_count", Integer),
            ("ammo", Integer),
            ("burst", Integer),
            ("x", Float),
            ("y", Float),
            ("z", Float),
            ("vector_x", Float),
            ("vector_y", Float),
            ("vector_z", Float),
        ],
    ),
    (
        "spike_events",
        &[
            ("time_ms", Integer),
            ("round_number", Integer),
            ("kind", Text),
            ("player", Integer),
            ("site", Text),
            ("x", Float),
            ("y", Float),
            ("z", Float),
            ("end_ms", Integer),
            ("active", Boolean),
            ("seconds", Float),
            ("section", Integer),
        ],
    ),
    (
        "economy",
        &[
            ("time_ms", Integer),
            ("round_number", Integer),
            ("player", Integer),
            ("kind", Text),
            ("credits", Integer),
            ("primary", Text),
            ("sidearm", Text),
            ("armor_type", Text),
            ("reward_name", Text),
            ("instances", Integer),
        ],
    ),
    (
        "players",
        &[("player", Integer), ("team", Text), ("agent", Text)],
    ),
    (
        "gameplay_events",
        &[
            ("ordinal", Integer),
            ("time_ms", Integer),
            ("kind", Text),
            ("round_number", Integer),
            ("killer_net_guid", Integer),
            ("victim_net_guid", Integer),
            ("character_net_guid", Integer),
            ("completed_round", Integer),
            ("phase", Integer),
            ("player", Integer),
            ("target", Integer),
            ("weapon", Text),
            ("end_ms", Integer),
            ("slot", Integer),
            ("effect_agent", Text),
        ],
    ),
];

// Borrow scalars until Python takes ownership. Repeated labels are interned
// per column, so a long movement track needs only one string per label.
pub(super) struct Column<'a> {
    pub(super) name: &'static str,
    kind: Kind,
    pub(super) cells: Vec<&'a Value>,
}

impl<'a> Column<'a> {
    pub(super) fn push(&mut self, value: &'a Value) -> PyResult<()> {
        if !value.is_null()
            && !match self.kind {
                Integer => value.is_i64(),
                Float => value.is_f64(),
                Boolean => value.is_boolean(),
                Text => value.is_string(),
            }
        {
            return Err(error::decode());
        }
        self.cells.push(value);
        Ok(())
    }

    fn into_list(self, py: Python<'_>) -> PyResult<Bound<'_, PyList>> {
        let cells = self.cells.into_iter();
        match self.kind {
            Boolean => PyList::new(py, cells.map(Value::as_bool)),
            Float => PyList::new(py, cells.map(Value::as_f64)),
            Integer => PyList::new(py, cells.map(Value::as_i64)),
            Text => {
                let mut labels = HashMap::new();
                PyList::new(
                    py,
                    cells.map(|v| {
                        v.as_str().map(|s| {
                            labels
                                .entry(s)
                                .or_insert_with(|| PyString::new(py, s))
                                .clone()
                        })
                    }),
                )
            }
        }
    }
}

pub(super) struct Table<'a> {
    pub(super) columns: Vec<Column<'a>>,
}

impl<'a> Table<'a> {
    pub(super) fn new(fields: impl IntoIterator<Item = Field>, capacity: usize) -> Self {
        Self {
            columns: fields
                .into_iter()
                .map(|(name, kind)| Column {
                    name,
                    kind,
                    cells: Vec::with_capacity(capacity),
                })
                .collect(),
        }
    }

    pub(super) fn row(&mut self, mut value: impl FnMut(&str) -> &'a Value) -> PyResult<()> {
        for column in &mut self.columns {
            column.push(value(column.name))?;
        }
        Ok(())
    }

    pub(super) fn into_dict(self, py: Python<'_>) -> PyResult<Bound<'_, PyDict>> {
        let out = PyDict::new(py);
        for column in self.columns {
            py.check_signals()?;
            out.set_item(column.name, column.into_list(py)?)?;
        }
        Ok(out)
    }
}

pub(super) const NULL: &Value = &Value::Null;

pub(super) fn rows(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

// A clock gap has its own lower bound. An observation between the last
// pose and the prior round's end must not carry into that gap.
pub(super) fn interval(rounds: &[Value], ms: u64) -> (u64, &Value) {
    let n = rounds.partition_point(|r| r["start"].as_u64().is_some_and(|start| start <= ms));
    let Some(round) = n.checked_sub(1).and_then(|i| rounds.get(i)) else {
        return (0, NULL);
    };
    match round["end"].as_u64() {
        Some(end) if ms >= end => (end, NULL),
        _ => (round["start"].as_u64().unwrap_or_default(), round),
    }
}
