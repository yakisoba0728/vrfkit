//! Snapshot data describes properties only, even when a command is adjacent.

use super::{builder, snapshot, submit_fields};
use crate::{
    FieldRecord, FieldValue,
    gameplay::{
        review::saved::{Selection, Spike},
        spike::{State, Value},
        tests::declaration,
    },
};

const BOMB: &str = "/Game/GameModes/Bomb/TimedBomb.TimedBomb_C";
const FIELDS: &[(u32, &str, u32)] = &[
    (15, "TimeRemainingToExplode", 513457490),
    (17, "BombHasBeenDefused", 3575627530),
    (18, "BombDefuseState", 1734112453),
    (19, "CurrentDefuser", 199454979),
    (20, "DefuseProgress", 195753536),
    (22, "CurrentDefuseSection", 899085191),
];

fn property(index: usize) -> FieldRecord {
    let (handle, name, crc) = FIELDS[index];
    let (raw, width, value) = match handle {
        15 => (5.50f64.to_le_bytes().to_vec(), 64, FieldValue::F64(5.50)),
        17 => (vec![1], 1, FieldValue::Bool(true)),
        18 => (vec![2], 2, FieldValue::I64(2)),
        19 => (vec![0], 8, FieldValue::I64(0)),
        20 => (0.25f64.to_le_bytes().to_vec(), 64, FieldValue::F64(0.25)),
        22 => (2i32.to_le_bytes().to_vec(), 32, FieldValue::I64(2)),
        _ => unreachable!(),
    };
    FieldRecord {
        group_path: BOMB.into(),
        handle,
        field_name: Some(name.into()),
        compatible_checksum: Some(crc),
        bit_count: width,
        raw_bits: Some(raw.into()),
        value,
        ..declaration(0, 8, 0)
    }
}

fn read(rows: &[FieldRecord]) -> Spike {
    let (mut b, mut replay) = builder(Selection {
        spike: true,
        ..Selection::default()
    });
    submit_fields(
        &mut b,
        &mut replay,
        &snapshot(0, rows.len() as u64),
        rows,
        BOMB,
        FIELDS,
    )
    .unwrap();
    b.finish(&replay)
        .unwrap()
        .checkpoints
        .pop()
        .unwrap()
        .spike
        .unwrap()
}

#[test]
fn confirmed_wire_properties_can_have_no_overlay_and_create_no_completion() {
    let rows = (0..FIELDS.len()).map(property).collect::<Vec<_>>();
    let regular = read(&rows);
    assert_eq!(regular.clocks.len(), 1);
    assert_eq!(regular.clocks[0].remaining_s, 5.50);
    assert_eq!(regular.clocks[0].position.field_row_ordinal, 0);
    assert_eq!(
        regular.writes.iter().map(|w| w.value).collect::<Vec<_>>(),
        [
            Value::CompletionFlag(true),
            Value::State(State::Completed),
            Value::Defuser(0),
            Value::Progress(0.25),
            Value::Section(2)
        ]
    );
    let mut raw = rows;
    for row in &mut raw {
        row.value = FieldValue::None;
    }
    assert_eq!(read(&raw), regular);
    let mut rpc = property(2);
    rpc.handle = 1;
    rpc.group_path = format!("{BOMB}_ClassNetCache").into();
    raw.push(rpc);
    assert_eq!(read(&raw), regular);
}

#[test]
fn validate_the_raw_width_and_declaration_even_with_a_plausible_overlay() {
    let mut bad = Vec::new();
    for i in 0..FIELDS.len() {
        let mut row = property(i);
        row.bit_count -= 1;
        bad.push(row);
        let mut row = property(i);
        row.value = FieldValue::Str("unrelated".into());
        bad.push(row);
        let mut row = property(i);
        row.compatible_checksum = None;
        bad.push(row);
    }
    let mut zero = property(0);
    zero.raw_bits = Some(0f64.to_le_bytes().to_vec().into());
    zero.value = FieldValue::F64(-0.);
    bad.push(zero);
    let mut unknown = property(2);
    unknown.raw_bits = Some(vec![3].into());
    unknown.value = FieldValue::None;
    bad.push(unknown);
    let mut nonfinite = property(4);
    nonfinite.raw_bits = Some(f64::INFINITY.to_le_bytes().to_vec().into());
    nonfinite.value = FieldValue::None;
    bad.push(nonfinite);
    let expected = (0..bad.len() as u64).collect::<Vec<_>>();
    bad.push(property(0));
    let result = read(&bad);
    assert_eq!(result.refused, expected);
    assert_eq!(
        result.clocks[0].position.field_row_ordinal,
        bad.len() as u64 - 1
    );
    assert!(result.writes.is_empty());
}
