#![forbid(unsafe_code)]

use vrf_base::Cursor;
use vrf_decode::{
    cellular_patch as patch, damage_assists as assists, life_changes as life, melee,
    notifications::Notification, reset_pose, temporary_death as death,
};
use vrf_testkit::{
    BitBuf, BitWrite,
    effects::{melee_hit, melee_rpc},
    replication::*,
};

const RELEASE: &str = "++Ares-Core+release-13.11";

#[test]
fn melee_requires_consistent_trace_normal_and_backstab() {
    let decode = |b: &BitBuf| {
        let (raw, n) = b.finish();
        melee::decode_rpc(Cursor::with_bit_len(&raw, n.into()).unwrap())
    };
    for flags in [0x2b, 0x3b, 0x61, 0x69, 0x6f, 0x71, 0x79, 0x7f] {
        let mut hit = melee_hit(flags, Some("Pivot_1"));
        let call = melee_rpc(&hit, Some(true));
        let result = decode(&call).unwrap();
        assert_eq!(result.was_backstab, Some(true));
        assert_eq!(result.hit.bone_name.as_deref(), Some("Pivot_1"));
        assert_eq!(result.hit.impact_point.is_some(), flags & 4 == 0);
        assert_eq!(result.hit.impact_normal.is_some(), flags & 8 == 0);
        assert!(decode(&melee_rpc(&hit, Some(false))).is_err());
        assert_eq!(decode(&melee_rpc(&hit, None)).unwrap().was_backstab, None);
        hit[77..93].copy_from_slice(&uint(32768, 16));
        assert!(decode(&melee_rpc(&hit, None)).is_err());
    }
}

#[test]
fn life_edits_bound_width_and_only_apply_notification_constraints_when_requested() {
    let point = death::Layout::for_branch(RELEASE, death::Route::Point).unwrap();
    assert_eq!(point.parent(), 12);
    let make = |last, after| {
        let mut w = guid(2);
        life_change(&mut w, 12, 0, 144, 0., -28., true);
        life_change(&mut w, 12, 1, last, after, -40., true);
        w.int_packed(0).finish()
    };
    let (raw, n) = make(146, 100.);
    assert_eq!(point.decode(&raw, n).unwrap().len(), 2);
    assert!(
        death::Layout::downed_for_branch(RELEASE, death::Route::Point)
            .unwrap()
            .decode(&raw, n)
            .is_err()
    );
    for (id, result) in [(144, 0.), (146, 2.), (9, 100.), (147, 0.)] {
        let (raw, n) = make(id, result);
        assert!(point.decode(&raw, n).is_err());
    }
    let mut section = guid(1);
    life_change(&mut section, 1, 0, 23, 81., 10., true);
    let (raw, n) = section.int_packed(0).finish();
    assert_eq!(
        life::Layout::BySection.decode(&raw, n).unwrap()[0].delta_life,
        10.
    );
    assert!(life::Layout::Section.decode(&raw, n).is_err());
}

#[test]
fn assists_admit_profiles_and_distinguish_classes_from_instances() {
    for (build, extra) in [
        ("11.06", None),
        ("12.02", Some(420)),
        ("12.05", Some(421)),
        ("13.11", Some(421)),
    ] {
        let layout = assists::Layout::for_branch(&format!("++Ares-Core+release-{build}")).unwrap();
        let parent = u32::from(layout.parent(assists::Route::Point));
        let mut row = vec![(parent + 1, uint(15, 5)), (parent + 2, guid(32))];
        if let Some(id) = extra {
            row.push((parent + 3, guid(id)));
        }
        if build == "13.11" {
            row.push((parent + 4, guid(28)));
        }
        assert_eq!(row.len(), usize::from(layout.member_count()));
        let (raw, n) = dense(std::slice::from_ref(&row)).finish();
        let value = layout
            .decode(&raw, n, assists::Route::Point)
            .unwrap()
            .remove(0);
        assert_eq!(value.player_state_net_guid, 32);
        assert_eq!(value.tag_index, (build == "13.11").then_some(28));
        let (raw, n) = dense(&[row.clone(), row]).finish();
        assert_eq!(
            layout.decode(&raw, n, assists::Route::Point),
            Err(assists::Error::Value)
        );
    }
}

#[test]
fn reset_pose_uses_signed_quaternion_component_and_rejects_nonunit_scale() {
    let bytes = |a: [f64; 3]| a.into_iter().flat_map(f64::to_le_bytes).collect::<Vec<_>>();
    let rot = bytes([0., 0., -0.5]);
    let xyz = bytes([1., 2., 3.]);
    let scale = bytes([1.; 3]);
    let windows = [(&[12u8][..], 8), (&rot, 192), (&xyz, 192), (&scale, 192)];
    let pose = reset_pose::decode(RELEASE, windows).unwrap();
    assert_eq!(pose.character_net_guid, 6);
    assert!((pose.yaw_degrees - 300.).abs() < 1e-12);
    let mut bad = windows;
    bad[3] = (&xyz, 192);
    assert_eq!(
        reset_pose::decode(RELEASE, bad),
        Err(reset_pose::Error::Value)
    );
}

#[test]
fn notification_accepts_absent_but_rejects_unmeasured_zero() {
    for call in [Notification::UpdateHalosEvent, Notification::MulticastBeep] {
        for code in [None, Some(0), Some(4)] {
            let fields = code
                .into_iter()
                .map(|v| (0, uint(v, call.width().into())))
                .collect::<Vec<_>>();
            let (raw, n) = layout(&fields).finish();
            let value = call.decode_rpc(Cursor::with_bit_len(&raw, n.into()).unwrap());
            match code {
                Some(0) => assert!(value.is_err()),
                _ => assert_eq!(value.unwrap(), code.map(|n| n as u8)),
            }
        }
    }
}

#[test]
fn cellular_grid_crosses_short_index_boundary_and_checks_summary() {
    let mut up = vec![];
    up.u16(32768).u16(32768).u16(65535);
    let rows = (0..128)
        .map(|i| {
            vec![
                (8, float(3.)),
                (9, float(4.)),
                (10, float(i as f32)),
                (11, up.clone()),
                (12, vec![false]),
                (13, uint(3, 3)),
            ]
        })
        .collect::<Vec<_>>();
    let raw = [
        uint(0, 32),
        uint(0, 32),
        uint(127, 32),
        uint(0, 32),
        float(3.),
        float(4.),
        float(127.),
        dense(&rows),
        vec![true],
        uint(128, 32),
    ]
    .map(|b| b.finish());
    let checksums = [
        2015810256, 2039689165, 1675081106, 1650608271, 640684540, 2293516150, 934544349,
        303536822, 87046630, 1192550726,
    ];
    let mut params = raw
        .iter()
        .zip(checksums)
        .map(|((bytes, n), crc)| patch::Parameter {
            compatible_checksum: crc,
            raw_bits: bytes,
            bit_count: *n,
        })
        .collect::<Vec<_>>();
    let grid = patch::decode(&params, RELEASE, patch::Route::Thorne).unwrap();
    assert_eq!(grid.nodes.unwrap()[127].xy, [127, 0]);
    assert_eq!(
        patch::decode(&params, RELEASE, patch::Route::Pandemic),
        Err(patch::Error::Scope)
    );
    let inconsistent = 129f32.to_le_bytes();
    params[6].raw_bits = &inconsistent;
    assert_eq!(
        patch::decode(&params, RELEASE, patch::Route::Thorne),
        Err(patch::Error::Summary)
    );
    let oversized = i32::MAX.to_le_bytes();
    params[9].raw_bits = &oversized;
    assert_eq!(
        patch::decode(&params, RELEASE, patch::Route::Thorne),
        Err(patch::Error::Bounds)
    );
}
