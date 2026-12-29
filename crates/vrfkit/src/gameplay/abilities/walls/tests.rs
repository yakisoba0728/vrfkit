use super::*;
use crate::{
    FieldValue,
    gameplay::tests::{declaration, group, open, packed, packet},
};
use vrf_schema::NetGuidCache;

const WALL: &str = "/Game/Characters/Pandemic/S0/Ability_E/GameObject_Pandemic_E_SmokeScreenManager.GameObject_Pandemic_E_SmokeScreenManager_C";
const WAVE: &str =
    "/Game/Characters/Mage/S0/Ability_X/GameObject_Mage_X_TidalWave.GameObject_Mage_X_TidalWave_C";
const REWIND: &str =
    "/Game/Characters/Terra/S0/Ability_E/Ability_Terra_E_RewindTime.Ability_Terra_E_RewindTime_C";

fn start(
    path: &str,
    target: &str,
    cache: &NetGuidCache,
    fields: &[FieldRecord],
    version: &str,
) -> History {
    let mut b = Builder::default();
    let mut a = Actors::default();
    let opened = [open(2, path), open(4, target), open(6, path)];
    for f in &opened {
        a.observe(f, |_| true);
    }
    b.observe(&a, packet(cache, &opened, fields), 0, version);
    b.finish(&a)
}

fn raw(group: &str, h: u32, key: &str, crc: u32, bytes: Vec<u8>) -> FieldRecord {
    FieldRecord {
        actor_net_guid: 2,
        channel_index: 2,
        handle: h,
        group_path: group.into(),
        field_name: Some(key.into()),
        compatible_checksum: Some(crc),
        bit_count: bytes.len() as u32 * 8,
        raw_bits: Some(bytes.into()),
        value: FieldValue::None,
        ..declaration(7, 2, 0)
    }
}

fn xyz(location: [f64; 3]) -> Vec<u8> {
    location.into_iter().flat_map(f64::to_le_bytes).collect()
}

fn wall() -> (NetGuidCache, Vec<FieldRecord>) {
    let mut cache = NetGuidCache::new();
    let method = "MulticastAddSmokeScreenPoint";
    let dispatch = format!("{WALL}_ClassNetCache");
    group(&mut cache, 1, &dispatch, &[(1, method, 4206074434)]);
    let args = [
        (0, "249", 177696787),
        (1, "Translation", 2794273677),
        (2, "Scale3D", 1639439377),
        (3, "ProjectileLocation", 3168914961),
        (4, "ValveDistance", 2659545020),
        (5, "CreatingProjectile", 1904779440),
    ];
    group(&mut cache, 2, &format!("{WALL}:{method}"), &args);
    let payloads = [
        xyz([0., 0., 0.5]),
        xyz([2., 3., 5.]),
        xyz([1.; 3]),
        xyz([11., 13., 17.]),
        19f64.to_le_bytes().to_vec(),
        packed(4),
    ];
    let rows = args
        .into_iter()
        .zip(payloads)
        .map(|((_, key, crc), data)| raw(&dispatch, 1, &format!("{method}.{key}"), crc, data))
        .collect();
    (cache, rows)
}

#[test]
fn valve_projectile_is_separate_from_translation_and_requires_a_matching_target() {
    let (cache, rows) = wall();
    let h = start(WALL, points::PROJECTILE, &cache, &rows, "13.11");
    let p = h.for_actor(2).next().unwrap();
    assert_eq!(p.first.field_row_ordinal, 0);
    assert_eq!(p.last_row, 5);
    assert_eq!(p.translation, [2., 3., 5.]);
    assert_eq!(p.direction_xy(), [0.5, 0.75f64.sqrt()]);
    let tail = p.projectile.as_ref().unwrap();
    assert_eq!(tail.location, [11., 13., 17.]);
    assert_eq!(tail.valve_distance, 19.);
    assert_eq!(tail.target.as_ref().unwrap().actor, 4);
    let wrong = start(WALL, paths::CHUNK, &cache, &rows, "13.11");
    assert!(
        wrong.points[0]
            .projectile
            .as_ref()
            .unwrap()
            .target
            .is_none()
    );
}

#[test]
fn truncated_broken_and_extra_parameters_do_not_count_as_transform_triples() {
    let (cache, rows) = wall();
    let mut mismatch = rows.clone();
    mismatch[2].compatible_checksum = Some(4194281276);
    let mut other = rows.clone();
    other[4].channel_index = 6;
    let mut extra = rows.clone();
    extra.push(rows[5].clone());
    for damaged in [&rows[..3], &rows[..5], &mismatch, &other, &extra] {
        let h = start(WALL, points::PROJECTILE, &cache, damaged, "13.11");
        assert!(h.points.is_empty());
        assert_eq!(h.rejected.len(), 1);
    }
}

#[test]
fn repeated_calls_preserve_order_and_cannot_bridge_a_bad_transform() {
    let (cache, rows) = wall();
    let mut next = rows.clone();
    next[1].raw_bits = Some(xyz([21., 3., 5.]).into());
    let mut bad = rows.clone();
    bad[0].raw_bits = Some(xyz([0., 0., f64::NAN]).into());
    let fields = [rows.clone(), next.clone(), next, bad, rows].concat();
    let h = start(WALL, points::PROJECTILE, &cache, &fields, "13.11");
    assert_eq!(h.rejected[0].issue, Issue::Geometry);
    assert_eq!(
        h.points.iter().map(|p| p.previous_row).collect::<Vec<_>>(),
        [None, Some(0), Some(6), None]
    );
    assert_eq!(h.segments().count(), 1);
}

fn chunks(size: u32, edits: &[(u32, u32)]) -> FieldRecord {
    let mut bytes = packed(size);
    for &(i, target) in edits {
        let data = packed(target);
        bytes.extend(
            [i + 1, 17, data.len() as u32 * 8]
                .into_iter()
                .flat_map(packed),
        );
        bytes.extend(data);
        bytes.push(0);
    }
    bytes.push(0);
    raw(WAVE, 15, "AliveChunks", 2654240405, bytes)
}

fn wave(fields: &[FieldRecord]) -> History {
    let mut cache = NetGuidCache::new();
    group(
        &mut cache,
        1,
        WAVE,
        &[
            (15, "AliveChunks", 2654240405),
            (16, "AliveChunks", 2056926411),
        ],
    );
    start(WAVE, paths::CHUNK, &cache, fields, "13.11")
}

#[test]
fn sparse_resize_retains_only_surviving_chunk_witnesses() {
    let h = wave(&[
        chunks(3, &[(0, 4), (2, 6)]),
        chunks(1, &[]),
        chunks(3, &[(1, 0)]),
    ]);
    assert!(h.rejected.is_empty());
    let w = h.paths(2).last().unwrap();
    assert_eq!(w.edits.len(), 1);
    assert_eq!(w.live_chunks().next().unwrap().at.field_row_ordinal, 0);
    assert!(w.slots[2].is_none());
    assert_eq!(w.live_chunks().count(), 1);
    assert!(matches!(
        w.slots[1].as_ref().unwrap().value,
        Value::Chunk {
            reference: 0,
            target: None
        }
    ));
}

#[test]
fn refused_patch_invalidates_retained_slots() {
    let good = chunks(2, &[(0, 4)]);
    let mut wrong = good.clone();
    wrong.group_path = "unknown".into();
    let mut tail = good.clone();
    tail.raw_bits = Some([4, 0, 0].to_vec().into());
    tail.bit_count = 24;
    for bad in [
        chunks(2, &[(1, 4)]),
        chunks(2, &[(1, 3)]),
        chunks(2, &[(2, 4)]),
        chunks(1, &[(0, 0), (0, 4)]),
        chunks(4097, &[]),
        wrong,
        tail,
    ] {
        let h = wave(&[good.clone(), bad, chunks(2, &[])]);
        assert_eq!(h.rejected.len(), 1);
        assert_eq!(h.windows.len(), 2);
        assert!(h.windows[1].slots.iter().all(Option::is_none));
    }
}

#[test]
fn rewind_parent_and_child_both_move_with_the_build() {
    for (build, h) in [("11.09", 64), ("12.09", 62), ("china-13.11", 63)] {
        let mut cache = NetGuidCache::new();
        group(
            &mut cache,
            1,
            REWIND,
            &[
                (h, "RewindPath", 2339181609),
                (h + 1, "RewindPath", 4092020915),
            ],
        );
        let mut bytes: Vec<_> = [1, 1, h + 2, 192].into_iter().flat_map(packed).collect();
        bytes.extend(xyz([2., 1., 0.]));
        bytes.extend([0, 0]);
        let row = raw(REWIND, h, "RewindPath", 2339181609, bytes);
        let rows = std::slice::from_ref(&row);
        let result = start(REWIND, paths::CHUNK, &cache, rows, build);
        assert_eq!(
            result.windows[0].edits[0].value,
            Value::Location([2., 1., 0.])
        );
        let denied = start(
            REWIND,
            paths::CHUNK,
            &cache,
            rows,
            if h == 63 { "12.09" } else { "13.11" },
        );
        assert_eq!(denied.rejected[0].issue, Issue::Declaration);
    }
}
