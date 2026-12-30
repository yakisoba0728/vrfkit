#![forbid(unsafe_code)]

//! Exercise both the authoring clock and the projection, independently of
//! what the input decoder happened to count for this particular invocation.
use super::{
    MAX_BLOCKS, TICKS,
    verify::{clock, sample},
};
use serde_json::Value;

type Check = Result<(), &'static str>;

fn rows<'a>(doc: &'a Value, key: &str) -> Result<&'a [Value], &'static str> {
    doc[key]
        .as_array()
        .map(Vec::as_slice)
        .ok_or("missing projection array")
}

fn winner(block: u32) -> &'static str {
    if block < 12 { "Blue" } else { "Red" }
}

/// Check every native round against the scheduled phase transitions.
pub fn check_gameplay(doc: &Value, blocks: u32) -> Check {
    let rounds = rows(doc, "rounds")?;
    if !(1..=MAX_BLOCKS).contains(&blocks)
        || rounds.len() != blocks as usize
        || rows(doc, "players")?.len() != 10
        || !rows(doc, "deaths")?.is_empty()
        || !rows(doc, "awarded")?.is_empty()
    {
        return Err("unexpected gameplay population");
    }
    for (block, round) in (0..blocks).zip(rounds) {
        let start = block * TICKS;
        if round["round_number"] != block
            || round["reset_ms"] != clock(start)
            || round["native_start_ms"] != clock(start + 4)
            || round["buy_end_ms"] != clock(start + 64)
            || round["post_round_ms"] != clock(start + 960)
            || round["switch_events"] != u32::from(block == 11)
            || round["side_switch_ms"]
                != (block == 11)
                    .then(|| clock(11992))
                    .map_or(Value::Null, Value::from)
            || round["winning_team"] != winner(block)
            || round["result"] != "time_expired"
        {
            return Err("gameplay round mismatch");
        }
    }
    Ok(())
}

// First sample in each time bin, both neighbors of every phase boundary,
// and both endpoints. The boundary at tick 11992 is the only side switch.
fn indices(blocks: u32, hz: u16) -> Vec<u32> {
    let end = blocks * TICKS;
    let bin = |tick| u64::from(clock(tick)) * u64::from(hz) / 1000;
    let transition = |tick| matches!(tick % TICKS, 0 | 4 | 64 | 960) || tick == 11992;
    (0..end)
        .filter(|&i| {
            hz == 0
                || i == 0
                || i + 1 == end
                || bin(i) != bin(i - 1)
                || transition(i)
                || transition(i + 1)
        })
        .collect()
}

fn track(doc: &Value, slot: u32, ticks: &[u32]) -> Check {
    let data = rows(doc, "samples")?;
    if doc["p"] != slot + 1
        || data.len() != ticks.len() * 6
        || ["cuts", "gaps"].iter().any(|key| {
            doc.get(key)
                .is_some_and(|v| !v.as_array().is_some_and(Vec::is_empty))
        })
    {
        return Err("unexpected track length, owner or discontinuity");
    }
    for (actual, &tick) in data.chunks_exact(6).zip(ticks) {
        if !actual
            .iter()
            .map(Value::as_f64)
            .eq(sample(tick, slot).map(|n| Some(f64::from(n))))
        {
            return Err("viewer pose mismatch");
        }
    }
    Ok(())
}

fn round(row: &Value, block: u32) -> Check {
    let start = block * TICKS;
    let items = rows(row, "loadouts")?;
    if row["number"] != block + 1
        || row["sourceNumber"] != block
        || row["start"] != clock(start)
        || row["live"] != clock(start + 64)
        || row["post"] != clock(start + 960)
        || row["winner"] != winner(block)
        || row["result"] != "time_expired"
        || items.len() != 10
        || !items.iter().enumerate().all(|(slot, item)| {
            item["p"] == slot + 1
                && item["primary"] == "Vandal"
                && item["sidearm"] == "Classic"
                && item["armorType"] == "Plasma"
        })
    {
        return Err("viewer round or loadout mismatch");
    }
    Ok(())
}

fn events(rows: &[Value], blocks: u32) -> Check {
    let mut events = rows.iter();
    for block in 0..blocks {
        for hit in 0..100 {
            let row = events.next().ok_or("missing damage event")?;
            let at = [120., 100., 70.];
            if row["kind"] != "damage"
                || row["t"] != clock(block * TICKS + 96 + 8 * hit)
                || row["p"] != (hit + 5) % 10 + 1
                || row["target"] != hit % 10 + 1
                || row["amount"].as_f64() != Some(1.)
                || row["taken"].as_f64() != Some(1.)
                || row["lethal"] != false
                || !row["at"]
                    .as_array()
                    .is_some_and(|coords| coords.iter().map(Value::as_f64).eq(at.map(Some)))
            {
                return Err("viewer damage event mismatch");
            }
        }
        if block == 11 {
            let row = events.next().ok_or("missing switch event")?;
            if row["kind"] != "switch" || row["t"] != clock(11992) {
                return Err("viewer switch event mismatch");
            }
        }
    }
    if events.next().is_some() {
        return Err("unexpected viewer events");
    }
    Ok(())
}

fn states(rows: &[Value], blocks: u32) -> Check {
    let mut balances = rows.iter().filter(|s| s.get("credits").is_some());
    let mut health = rows.iter().filter(|s| s.get("hp").is_some());
    for block in 0..blocks {
        let start = block * TICKS;
        for slot in 0..10 {
            let state = balances.next().ok_or("missing credits")?;
            if state["t"] != clock(start)
                || state["p"] != slot + 1
                || state["credits"] != 800 + 100 * block + slot
            {
                return Err("viewer credit mismatch");
            }
        }
        let restores = (0..10).map(|slot| (1 + slot / 5, slot, 100));
        let hits = (0..100).map(|hit| (96 + 8 * hit, hit % 10, 99 - hit / 10));
        for (tick, slot, hp) in restores.chain(hits) {
            let state = health.next().ok_or("missing hp")?;
            if state["t"] != clock(start + tick)
                || state["p"] != slot + 1
                || state["hp"].as_f64() != Some(f64::from(hp))
            {
                return Err("viewer health mismatch");
            }
        }
    }
    if health.next().is_some() || balances.next().is_some() {
        return Err("unexpected health or credit state");
    }
    Ok(())
}

/// Check every retained pose, every round and all damage, HP and credit changes.
pub fn check_viewer(doc: &Value, blocks: u32, hz: u16) -> Check {
    let tracks = rows(doc, "tracks")?;
    let rounds = rows(doc, "rounds")?;
    let source = &doc["provenance"]["manifest"];
    if !(1..=MAX_BLOCKS).contains(&blocks)
        || tracks.len() != 10
        || rounds.len() != blocks as usize
        || source["duration_ms"] != clock(blocks * TICKS)
        || source["frames"] != blocks * TICKS
        || source["replay_data_chunks"] != 4 * blocks
        || source["decode_errors"] != 0
    {
        return Err("viewer source census mismatch");
    }
    let ticks = indices(blocks, hz);
    for (slot, row) in (0..10).zip(tracks) {
        track(row, slot, &ticks)?;
    }
    for (block, row) in (0..blocks).zip(rounds) {
        round(row, block)?;
    }
    events(rows(doc, "events")?, blocks)?;
    states(rows(doc, "states")?, blocks)
}

#[test]
fn sampling_keeps_transition_neighbors_and_rejects_one_changed_coordinate() {
    let ticks = indices(20, 12);
    assert_eq!(ticks.len(), 7581);
    assert!(ticks.windows(2).any(|pair| pair == [11991, 11992]));
    assert_eq!(indices(1, 12).len(), 379);
    assert_eq!(indices(1, 0).len(), 1000);

    let mut row = serde_json::json!({"p":1, "samples":[1000,0,100,0,0,0,1031,4,102,0,0,0]});
    track(&row, 0, &[0, 1]).unwrap();
    row["samples"][8] = 103.into();
    assert_eq!(track(&row, 0, &[0, 1]), Err("viewer pose mismatch"));
}
