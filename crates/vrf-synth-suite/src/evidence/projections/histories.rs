#![forbid(unsafe_code)]

//! Exact ordered state histories behind the compact viewer projection.
use super::{Check, counter, rows, selected};
use serde_json::{Value, json};

pub(super) fn motion(doc: &Value, hz: u16) -> Check {
    let [first, second] = rows(doc, "tracks")? else {
        return Err("expected two motion tracks");
    };
    if first["cuts"] != json!([2500, 6500, 7700])
        || first["gaps"] != json!([3500, 4500, 5500, 7500, 8500])
        || doc["rounds"][0]["end"] != 12001
    {
        return Err("motion boundary mismatch");
    }
    let a = [
        (1125, 0),
        (2000, 0),
        (2500, 15),
        (2980, 20),
        (3981, 30),
        (4520, 40),
        (5520, 50),
        (6500, 60),
        (6510, 61),
        (6520, 62),
        (6530, 62),
        (6540, 62),
        (7700, 70),
        (8600, 82),
    ];
    let b = [
        (1125, 100),
        (2000, 100),
        (3000, 110),
        (3010, 111),
        (4010, 112),
        (4020, 113),
        (5021, 114),
        (5030, 115),
    ];
    for (track, expected) in [(first, a.as_slice()), (second, b.as_slice())] {
        let cells = expected
            .iter()
            .filter(|&&(t, _)| hz == 0 || t != 6510)
            .flat_map(|&(t, x)| {
                let z = match t {
                    6530 => 500,
                    6540 => 501,
                    _ => 0,
                };
                [t, x, 100, z, if t == 2500 { 0 } else { 90 }, 0].map(|n| Some(f64::from(n)))
            });
        if !rows(track, "samples")?.iter().map(Value::as_f64).eq(cells) {
            return Err("corrected or sampled position mismatch");
        }
    }
    Ok(())
}

// These short histories intentionally retain repeated clocks and explicit
// clears. A missing state key must not impersonate a null assignment.
pub(super) fn history(states: &[Value], key: &str) -> Value {
    Value::Array(
        states
            .iter()
            .filter_map(|state| {
                let value = state.get(key)?;
                Some(json!([state["t"], state["p"], value]))
            })
            .collect(),
    )
}

pub(super) fn equipment(states: &[Value]) -> Check {
    if history(states, "armorType")
        != json!([
            [1300, 1, "Plasma"],
            [1300, 2, "Plasma"],
            [3600, 1, null],
            [3700, 1, "Plasma"],
            [6000, 1, null],
            [6000, 2, null]
        ])
        || history(states, "armor")
            != json!([
                [1300, 1, null],
                [1300, 2, null],
                [1400, 1, 25.0],
                [3500, 1, 17.0],
                [3600, 1, null],
                [3700, 1, null],
                [3750, 1, 12.0],
                [6000, 1, null],
                [6000, 2, null]
            ])
        || history(states, "regenPool") != json!([[1400, 1, 50.0], [3750, 1, 47.0]])
    {
        return Err("armor attachment or life mismatch");
    }
    if history(states, "credits")
        != json!([
            [1150, 1, 800],
            [1150, 2, 900],
            [5000, 1, 3800],
            [6000, 1, 800],
            [6000, 2, 800],
            [11150, 1, 5000]
        ])
        || history(states, "ult") != json!([[1200, 1, 2], [4000, 1, 3], [6000, 1, 0], [8000, 1, 1]])
        || history(states, "weapon")
            != json!([
                [1000, 1, null],
                [1000, 2, null],
                [1300, 1, "Vandal"],
                [1300, 2, "Vandal"],
                [2600, 2, "Vandal"],
                [3000, 2, "Classic"],
                [3100, 1, null],
                [6000, 1, null],
                [6000, 2, null]
            ])
        || history(states, "magazineAmmo")
            != json!([
                [1300, 1, 0],
                [2200, 1, 25],
                [2500, 1, null],
                [2700, 2, 25],
                [2800, 2, 24]
            ])
        || history(states, "reserveAmmo")
            != json!([[1500, 1, 50], [2200, 1, 25], [2500, 1, null], [2700, 2, 25]])
        || history(states, "reloading")
            != json!([
                [2100, 1, true],
                [2250, 1, false],
                [2500, 1, null],
                [2700, 2, false]
            ])
    {
        return Err("equipment transfer or balance mismatch");
    }
    Ok(())
}

pub(super) fn combat(events: &[Value], case: &str, diag: &Value) -> Check {
    // Kill time, credited source and victim. Only unique damage supplies a position.
    const DUELS: &[[u32; 3]] = &[
        [3000, 1, 4],
        [4000, 1, 4],
        [5000, 1, 4],
        [6000, 1, 4],
        [7000, 1, 4],
    ];
    const HITS: &[u32] = &[
        3000, 4050, 5051, 5950, 6949, 7500, 8000, 8500, 9000, 9500, 9990, 10010,
    ];
    let credits: &[[u32; 3]] = match case {
        "reuse" => &[
            [3000, 1, 4],
            [3020, 1, 4],
            [4000, 5, 5],
            [5000, 2, 6],
            [6000, 2, 6],
            [7000, 2, 6],
            [8000, 2, 6],
        ],
        "s2" => &[
            [3000, 1, 4],
            [4000, 1, 4],
            [5000, 4, 4],
            [6000, 4, 4],
            [7000, 4, 4],
            [7500, 1, 5],
            [8000, 6, 1],
            [8500, 1, 6],
            [9000, 3, 3],
            [9500, 2, 4],
            [10000, 2, 5],
        ],
        "lag" => DUELS,
        _ => &DUELS[..2],
    };
    let (times, ambiguous, unmatched) = match case {
        "reuse" => ([3040, 4000, 5100, 6101, 6900, 7899].as_slice(), 2, 4),
        "s2" => (HITS, 1, 8),
        _ => (&HITS[..credits.len()], 0, 0),
    };
    let damage = events.iter().filter(|e| e["kind"] == "damage");
    if damage.map(|e| &e["t"]).ne(times.iter().copied())
        || !counter(diag, "ambiguousKillDamage", ambiguous)
        || !counter(diag, "unmatchedKillDamage", unmatched)
    {
        return Err("damage clock or ambiguity count mismatch");
    }
    let mut kills = events.iter().filter(|e| e["kind"] == "kill");
    let impact = json!([120.0, 100.0, 70.0]);
    for &[time, source, target] in credits {
        let row = kills.next().ok_or("missing kill")?;
        let has_location = match case {
            "reuse" => matches!(time, 4000 | 5000 | 7000),
            "s2" => matches!(time, 8000 | 8500 | 9500),
            _ => true,
        };
        if row["t"] != time
            || row["p"] != source
            || row["target"] != target
            || row.get("at") != has_location.then_some(&impact)
        {
            return Err("kill credit or position mismatch");
        }
    }
    if kills.next().is_some() {
        return Err("unexpected kill");
    }
    Ok(())
}

pub(super) fn spike(doc: &Value, events: &[Value]) -> Check {
    let [a, b] = rows(doc, "tracks")? else {
        return Err("expected both spike carriers");
    };
    if a["cuts"] != json!([43500])
        || b["gaps"] != json!([44200])
        || !rows(b, "samples")?.ends_with(&[
            44681.into(),
            110.0.into(),
            100.0.into(),
            0.0.into(),
            90.0.into(),
            0.0.into(),
        ])
        || selected(events, "carry", &["t", "end", "p"])
            != json!([
                [4100, 44100, 1],
                [44100, 44100, 1],
                [44100, 45000, 2],
                [46010, 48001, 1]
            ])
        || selected(events, "planting", &["t", "p"]) != json!([[45000, 2], [47000, 1]])
        || selected(events, "progress", &["t", "section", "seconds"])
            != json!([
                [49000, 0, null],
                [50000, null, 1.0],
                [52500, 1, null],
                [57500, 2, null]
            ])
        || selected(events, "defusing", &["t", "active", "p"])
            != json!([[49000, true, 2], [52600, false, null], [54000, true, 2]])
        || selected(events, "defuse", &["t", "p"]) != json!([[57500, 2]])
    {
        return Err("spike custody or progress mismatch");
    }
    Ok(())
}
