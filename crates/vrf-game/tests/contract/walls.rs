#![forbid(unsafe_code)]

//! Geometry, whole-call validation, and retained path edits.
use super::support::*;
use vrf_engine::{ReplayEvent, ReplayRecords};
use vrf_game::{
    abilities::walls::{History, Issue, Value},
    review::{Builder, Selection},
};
use vrf_records::FieldRecord;
use vrf_testkit::{
    BitWrite,
    replication::{array, guid},
    schema::{Group, Snapshot},
};

const WALL: &str = "/Game/Characters/Pandemic/S0/Ability_E/GameObject_Pandemic_E_SmokeScreenManager.GameObject_Pandemic_E_SmokeScreenManager_C";
const TAIL: &str = "/Game/Characters/Pandemic/S0/Ability_E/Projectile_Pandemic_E_SmokeScreen_NoCollision.Projectile_Pandemic_E_SmokeScreen_NoCollision_C";
const WAVE: &str =
    "/Game/Characters/Mage/S0/Ability_X/GameObject_Mage_X_TidalWave.GameObject_Mage_X_TidalWave_C";
const CHUNK: &str = "/Game/Characters/Mage/S0/Ability_X/GameObject_Mage_X_TidalWave_Chunk.GameObject_Mage_X_TidalWave_Chunk_C";
const METHOD: &str = "MulticastAddSmokeScreenPoint";
const ARGS: [(&str, u32); 6] = [
    ("249", 177_696_787),
    ("Translation", 2_794_273_677),
    ("Scale3D", 1_639_439_377),
    ("ProjectileLocation", 3_168_914_961),
    ("ValveDistance", 2_659_545_020),
    ("CreatingProjectile", 1_904_779_440),
];
fn read(fields: &[FieldRecord]) -> History {
    let mut args = Group::new(2, format!("{WALL}:{METHOD}"), 6);
    for (i, (name, crc)) in ARGS.into_iter().enumerate() {
        args = args.field(i as u32, name, crc);
    }
    let registry = schema(&Snapshot {
        guids: vec![],
        groups: vec![
            Group::cache(1, WALL, 4).field(1, METHOD, 4_206_074_434),
            args,
            Group::new(3, WAVE, 17)
                .field(15, "AliveChunks", 2_654_240_405)
                .field(16, "AliveChunks", 2_056_926_411),
        ],
    });
    let actors = [
        open(2, WALL),
        open(4, TAIL),
        open(6, WAVE),
        open(8, CHUNK),
        open(10, CHUNK),
    ];
    let mut builder = Builder::new(Selection {
        walls: true,
        ..Selection::default()
    });
    let mut s = summary(builder.requirements().routes());
    builder
        .observe(&ReplayEvent::Metadata(&s.metadata))
        .unwrap();
    builder
        .observe(&ReplayEvent::Records(ReplayRecords {
            actors: &actors,
            fields,
            schema: registry.packet_schema(),
            ..Default::default()
        }))
        .unwrap();
    count(&mut s, fields, &actors, &[]);
    builder.finish(&s).unwrap().walls.unwrap()
}
fn anchor(x: f64, projectile: u32) -> Vec<FieldRecord> {
    let vector = |p: [f64; 3]| p.into_iter().flat_map(f64::to_le_bytes).collect::<Vec<_>>();
    let payloads = [
        vector([0., 0., 0.5]),
        vector([x, 2., -3.]),
        vector([1.; 3]),
        vector([44., 33., 22.]),
        5.75f64.to_le_bytes().to_vec(),
        guid(projectile).finish().0,
    ];
    ARGS.into_iter()
        .zip(payloads)
        .map(|((key, crc), payload)| {
            let mut row = field(
                2,
                &format!("{WALL}_ClassNetCache"),
                1,
                &format!("{METHOD}.{key}"),
                crc,
            );
            row.bit_count = payload.len() as u32 * 8;
            row.raw_bits = Some(payload.into());
            row
        })
        .collect()
}
fn chunks(size: u32, edits: &[(u32, u32)]) -> FieldRecord {
    let values = edits
        .iter()
        .map(|&(i, v)| (i, vec![(16, guid(v))]))
        .collect::<Vec<_>>();
    let (bytes, bits) = array(size, &values).finish();
    let mut row = field(6, WAVE, 15, "AliveChunks", 2_654_240_405);
    row.raw_bits = Some(bytes.into());
    row.bit_count = bits;
    row
}

#[test]
fn path_resize_keeps_only_surviving_slots_and_their_original_rows() {
    let h = read(&[
        chunks(3, &[(0, 8), (2, 10)]),
        chunks(1, &[]),
        chunks(3, &[(1, 0)]),
    ]);
    assert!(h.rejected.is_empty());
    let w = h.paths(6).last().unwrap();
    assert_eq!(w.live_chunks().count(), 1);
    assert_eq!(w.live_chunks().next().unwrap().at.field_row_ordinal, 0);
    assert!(matches!(
        w.slots[1].as_ref().unwrap().value,
        Value::Chunk {
            reference: 0,
            target: None
        }
    ));
    assert!(w.slots[2].is_none());
}
#[test]
fn invalid_paths_clear_the_retained_baseline() {
    let good = chunks(2, &[(0, 8)]);
    let mut wrong = good.clone();
    wrong.group_path = "/Unrelated".into();
    let mut tail = chunks(2, &[]);
    tail.bit_count = 24;
    tail.raw_bits = Some(vec![4, 0, 0].into());
    for fault in [
        chunks(2, &[(1, 8)]),
        chunks(1, &[(0, 3)]),
        chunks(2, &[(0, 8), (0, 10)]),
        chunks(4097, &[]),
        wrong,
        tail,
    ] {
        let h = read(&[good.clone(), fault, chunks(2, &[])]);
        assert_eq!(h.rejected.len(), 1);
        assert_eq!(h.windows.len(), 2);
        assert!(h.windows[1].slots.iter().all(Option::is_none));
    }
}

#[test]
fn calls_preserve_repetition_and_do_not_span_a_refused_transform() {
    let rows = [
        anchor(1., 4),
        anchor(3., 4),
        anchor(3., 8),
        anchor(f64::NAN, 4),
        anchor(4., 4),
    ]
    .concat();
    let h = read(&rows);
    assert_eq!(h.rejected[0].issue, Issue::Geometry);
    assert_eq!(
        h.points.iter().map(|p| p.previous_row).collect::<Vec<_>>(),
        [None, Some(0), Some(6), None]
    );
    assert_eq!(h.segments().count(), 1);
    let first = &h.points[0];
    assert_eq!(first.direction_xy(), [0.5, 0.75f64.sqrt()]);
    assert_eq!(first.translation, [1., 2., -3.]);
    let tail = first.projectile.as_ref().unwrap();
    assert_eq!(tail.location, [44., 33., 22.]);
    assert_eq!(tail.valve_distance, 5.75);
    assert_eq!(tail.target.as_ref().unwrap().actor, 4);
    assert!(h.points[2].projectile.as_ref().unwrap().target.is_none());
}
#[test]
fn mismatched_rpc_parameters_are_one_refusal() {
    let good = anchor(7., 4);
    let mut altered = good.clone();
    altered[4].channel_index = 9;
    let mut extra = good.clone();
    extra.push(good[5].clone());
    let mut checksum = good.clone();
    checksum[0].compatible_checksum = Some(2);
    for rows in [&good[..3], &good[..5], &extra, &checksum, &altered] {
        let h = read(rows);
        assert!(h.points.is_empty());
        assert_eq!(h.rejected.len(), 1);
        assert_eq!(h.rejected[0].last_row, rows.len() as u64 - 1);
    }
}
