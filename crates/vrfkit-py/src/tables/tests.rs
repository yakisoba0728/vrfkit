#![forbid(unsafe_code)]

use super::{
    schema::{Kind, Table},
    *,
};
use serde_json::{Value, json};

fn column(table: &Table<'_>, name: &str) -> Value {
    let column = table.columns.iter().find(|c| c.name == name).unwrap();
    Value::Array(column.cells.iter().map(|v| (*v).clone()).collect())
}

#[test]
fn schemas_reject_mismatches_even_after_nulls_and_valid_cells() {
    for (kind, valid, invalid) in [
        (Kind::Integer, json!(0), json!(3.5)),
        (Kind::Integer, json!(1), json!(u64::MAX)),
        (Kind::Float, json!(0.5), json!("0.5")),
        (Kind::Boolean, json!(false), json!(0)),
        (Kind::Text, json!("label"), json!([])),
    ] {
        let mut table = Table::new([("field", kind)], 4);
        table.row(|_| &Value::Null).unwrap();
        table.row(|_| &valid).unwrap();
        table.row(|_| &Value::Null).unwrap();
        assert!(table.row(|_| &invalid).is_err());
        assert_eq!(column(&table, "field"), json!([null, valid, null]));
    }
}

#[test]
fn mismatches_are_errors_in_both_projection_paths() {
    let events = json!({"events": [{"kind":"kill","t":1}, {"kind":"kill","t":"2"}]});
    let kills = select(Some(vec!["kills".into()]), &list_event_tables()).unwrap();
    assert!(event_tables(&events, &kills).is_err());
    let ticks = json!({"players":[{"id":1}], "tracks":[{"p":1,
        "samples":[1, 1.0, null, null, null, null, 2, false, null, null, null, null]}]});
    let x = select(Some(vec!["x".into()]), &list_tick_fields()).unwrap();
    assert!(tick_table(&ticks, &x).is_err());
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
    let table = tick_table(&doc, &select(None, &list_tick_fields()).unwrap()).unwrap();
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
    assert_eq!(projected.columns[0].name, "pitch");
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
    let tables = event_tables(&doc, &select(None, &list_event_tables()).unwrap()).unwrap();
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
