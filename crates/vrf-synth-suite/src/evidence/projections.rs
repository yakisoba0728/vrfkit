#![forbid(unsafe_code)]

//! Expected clocks and credits for the invented positive cases. Compute them
//! separately from the builders and check both CLI and in-process documents.
mod histories;

use histories::{combat, equipment, history, motion, spike};
use serde_json::{Value, json};

type Check = Result<(), &'static str>;

fn rows<'a>(doc: &'a Value, key: &str) -> Result<&'a [Value], &'static str> {
    doc[key]
        .as_array()
        .map(Vec::as_slice)
        .ok_or("missing projection table")
}

fn rounds(doc: &Value, case: &str, viewer: bool) -> Check {
    let expected = match case {
        "s3" | "switch-tie" => 2,
        "s4" => 3,
        "s7" | "swift-cn" => 8,
        "overtime" => 40,
        _ => 1,
    };
    let table = rows(doc, "rounds")?;
    if table.len() != expected {
        return Err("played round count mismatch");
    }
    for (i, row) in table.iter().enumerate() {
        let (reset, live, post) = match case {
            "s3" if i == 0 => (1000, 2000, 58000),
            "s3" => (59000, 60000, 69000),
            "switch-tie" if i == 1 => (6000, 7000, 11000),
            "s4" | "switch-tie" => (1000 + 5000 * i, 2000 + 5000 * i, 5000 + 5000 * i),
            "s7" | "swift-cn" | "overtime" => (1000 + 2000 * i, 1500 + 2000 * i, 2500 + 2000 * i),
            _ => (1000, 2000, 11000),
        };
        let switched = match case {
            "s4" | "switch-tie" => i > 0,
            "s7" | "swift-cn" => i >= 4,
            "overtime" => (12..24).contains(&i) || (i >= 24 && i % 2 == 1),
            _ => false,
        };
        let attack = if switched { "Blue" } else { "Red" };
        let winner = if switched || case == "s4" {
            "Red"
        } else {
            "Blue"
        };
        let result = match (case, i) {
            ("s3", 0) => "defuse",
            ("s4", 0) => "elimination",
            ("award", _) => "surrendered",
            _ => "time_expired",
        };
        let valid = if viewer {
            row["sourceNumber"] == i
                && row["start"] == reset
                && row["live"] == live
                && row["post"] == post
                && row["attack"] == attack
                && row["winner"] == winner
                && row["scoreAward"] == (case == "award")
                && row["hasPlayedResult"] == (case != "award")
        } else {
            row["round_number"] == i
                && row["reset_ms"] == reset
                && row["start_ms"] == reset + 125
                && row["buy_end_ms"] == live
                && row["post_round_ms"] == post
                && row["attacker_team"] == attack
                && row["winning_team"] == winner
        };
        if !valid || row["result"] != result {
            return Err("round clock, side or result mismatch");
        }
    }
    Ok(())
}

pub fn check_gameplay(doc: &Value, case: &str) -> Check {
    rounds(doc, case, false)?;
    if matches!(case, "duel" | "lag" | "s2" | "reuse") {
        let deaths = rows(doc, "deaths")?;
        let expected = match case {
            "s2" => 11,
            "reuse" => 7,
            "duel" => 2,
            _ => 5,
        };
        if deaths.len() != expected
            || !deaths.iter().enumerate().all(|(index, row)| {
                let status = match (case, index) {
                    ("s2", 5..=7) | ("duel" | "lag", 0 | 1) => "matched",
                    ("s2", 10) | ("reuse", 0 | 1) => "ambiguous",
                    _ => "no_candidate",
                };
                row["kill_data_status"] == status
            })
        {
            return Err("kill evidence attribution mismatch");
        }
    }
    match case {
        "s3" => {
            let plant = &doc["rounds"][0];
            if plant["plant_ms"] != 48000
                || plant["plant_custody_index"] != 3
                || plant["plant_attempts"] != 2
                || plant["defuse_taps"] != 2
                || plant["defuse_ms"] != 57500
                || plant["defuser_guid"] != 42
                || plant["defuse_reached_half"] != true
            {
                return Err("spike outcome mismatch");
            }
        }
        "s4" => {
            let [reward] = rows(doc, "rewards")? else {
                return Err("expected one economy reward");
            };
            if reward["reward_name"] != "WinRound"
                || reward["player_state_net_guid"] != 20
                || reward["first_ms"] != 4800
                || reward["instances"] != 1
                || reward["word_bits"] != json!([0, 3000, 0, 0, 0, 0, 0, 0, 0])
                || reward["end"] != "truncated"
            {
                return Err("economy reward mismatch");
            }
        }
        "overtime"
            if doc["counts"]["repeated_named_rpcs"] != 1
                || doc["counts"]["unstarted_final_rounds"] != 1 =>
        {
            return Err("round echo mismatch");
        }
        _ => (),
    }
    Ok(())
}

fn selected(events: &[Value], kind: &str, keys: &[&str]) -> Value {
    Value::Array(
        events
            .iter()
            .filter(|e| e["kind"] == kind)
            .map(|e| Value::Array(keys.iter().map(|&key| e[key].clone()).collect()))
            .collect(),
    )
}

// Zero counters may be omitted. Reject null or a different JSON type.
fn counter(diag: &Value, key: &str, value: u64) -> bool {
    diag.get(key).map_or(value == 0, |cell| cell == value)
}

pub fn check_viewer(doc: &Value, case: &str, hz: u16) -> Check {
    rounds(doc, case, true)?;
    let events = rows(doc, "events")?;
    let layers = &doc["provenance"]["layers"];
    let diag = &doc["provenance"]["diagnostics"];
    let switches = || {
        events
            .iter()
            .filter(|e| e["kind"] == "switch")
            .map(|e| &e["t"])
    };
    match case {
        "s1" => {
            motion(doc, hz)?;
            if !events
                .iter()
                .map(|e| (e["t"].as_u64(), e["kind"].as_str(), e["p"].as_u64()))
                .eq([
                    (9200, "kill"),
                    (9200, "kill"),
                    (9200, "revive"),
                    (11900, "revive"),
                    (12000, "kill"),
                ]
                .map(|(t, k)| (Some(t), Some(k), Some(2))))
            {
                return Err("same-clock event order mismatch");
            }
        }
        "s2" | "reuse" | "duel" | "lag" => combat(events, case, diag)?,
        "s3" => spike(doc, events)?,
        "s4" => {
            equipment(rows(doc, "states")?)?;
            if layers["armor"] != "partial" || layers["regenPool"] != "partial" {
                return Err("armor coverage mismatch");
            }
        }
        "rival-armor" => {
            let states = rows(doc, "states")?;
            if layers["armor"] != "unavailable"
                || layers["regenPool"] != "unavailable"
                || diag["invalidShield"] != 9
                || states.iter().any(|r| r.get("regenPool").is_some())
                || history(states, "armor") != json!([[1300, 1, null], [1400, 1, null]])
            {
                return Err("ambiguous shield evidence mismatch");
            }
        }
        "s5" => {
            if selected(events, "ability", &["t", "p", "slot", "at"])
                != json!([
                    [2250, 1, 4, [20.0, 100.0, 0.0]],
                    [2250, 1, 4, [25.0, 100.0, 0.0]]
                ])
                || selected(events, "blind", &["t", "end", "effectAgent", "target"])
                    != json!([
                        [3000, 4500, "Grenadier", 2],
                        [3125, 4500, "Grenadier", 2],
                        [3250, 4500, "Grenadier", 2],
                        [3375, 4500, "Grenadier", 2],
                        [5000, 6094, "Guide", 2],
                        [6094, 7600, "Guide", 2]
                    ])
                || ["patch", "ground", "wall", "smoke"]
                    .iter()
                    .any(|&key| layers[key] != "unavailable")
            {
                return Err("ability or blind interval mismatch");
            }
        }
        "rays" | "sparse-ray" => {
            let sparse = case == "sparse-ray";
            if selected(
                events,
                "shot",
                &[
                    "t",
                    "p",
                    "at",
                    "projectileCount",
                    "vector",
                    "extraVectors",
                    "ammo",
                    "weapon",
                ],
            ) != json!([[
                3000,
                1,
                [10.0, 100.0, 150.0],
                2,
                [1.0, 0.0, 0.0],
                [[0.0, -1.0, 0.0]],
                24,
                "Vandal"
            ]]) || layers["shot"] != if sparse { "partial" } else { "present" }
                || diag["projectiles"] != 2
                || !counter(diag, "refusedLocationPlay", u64::from(sparse))
            {
                return Err("projectile vector or refusal mismatch");
            }
        }
        "s6" if history(rows(doc, "states")?, "credits") != json!([[1500, 1, 800]]) => {
            return Err("checkpoint credits leaked into main history");
        }
        "s7" | "swift-cn" => {
            let regional = case == "swift-cn";
            if switches().ne([8750])
                || doc["tracks"][0]["cuts"] != json!([1800])
                || selected(events, "revive", &["t", "p", "caster"])
                    != if regional {
                        json!([])
                    } else {
                        json!([[2600, 2, 1]])
                    }
                || !counter(diag, "unknownRevive", u64::from(regional))
            {
                return Err("regional switch or revival mismatch");
            }
        }
        "overtime" if switches().ne(std::iter::once(12).chain(24..40).map(|i| 750 + 2000 * i)) => {
            return Err("overtime switch mismatch");
        }
        "switch-tie" if switches().ne([6125]) => return Err("same-clock switch mismatch"),
        "s8" | "award" | "short-handed" if !events.is_empty() => {
            return Err("unexpected projected event");
        }
        _ => (),
    }
    Ok(())
}
