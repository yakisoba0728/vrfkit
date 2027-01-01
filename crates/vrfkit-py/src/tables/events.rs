#![forbid(unsafe_code)]

//! Map the chronological viewer rows and physical gameplay observations to tables.

use super::schema::{EVENTS, Table, interval, rows};
use pyo3::prelude::*;
use serde_json::Value;

fn round_at(rounds: &[Value], ms: u64) -> &Value {
    interval(rounds, ms).1
}

pub(super) fn event_tables<'a>(
    doc: &'a Value,
    kinds: &[usize],
) -> PyResult<Vec<(&'static str, Table<'a>)>> {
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
                    table.row(|key| &player[if key == "player" { "id" } else { key }])?;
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
                    })?;
                }
            }
            "gameplay_events" => {
                for event in rows(&doc["gameplay_events"]) {
                    table.row(|key| &event[key])?;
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
                    })?;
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
        })?;
    }
    Ok(tables)
}

pub(super) fn economy(doc: &Value) -> Value {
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
