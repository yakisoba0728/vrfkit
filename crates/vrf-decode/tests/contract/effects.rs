#![forbid(unsafe_code)]

use vrf_base::Cursor;
use vrf_decode::{
    continuous_effects::{Layout, SnapshotScope},
    effect::*,
    gameplay_effects as game, input_event,
};
use vrf_testkit::{
    BitBuf, BitWrite,
    effects::{active, effect_stop, pair},
    gameplay_effects as fx,
    replication::*,
};

fn with_bits<T>(b: &BitBuf, read: impl FnOnce(Cursor<'_>) -> T) -> T {
    let (raw, n) = b.finish();
    read(Cursor::with_bit_len(&raw, n.into()).unwrap())
}

#[test]
fn tag_inference_and_exact_json_keep_holes_and_negative_zero() {
    let mut v = vec![];
    v.f64(-0.).f64(1.25).f64(-3.);
    let mut members = pair(6, 123, &v);
    members.reverse();
    let input = array(3, &[(1, members)]);
    let (raw, n) = input.finish();
    assert_eq!(
        scan_element_handles(&raw, n),
        Ok(Some(EffectHandles::from_base(7)))
    );
    let json = decode_effect_blob_json(EffectArrayKind::Vector, &raw, n).unwrap();
    assert_eq!(
        json,
        r#"[{"tag":null,"value":null},{"tag":123,"value":{"x":-0,"y":1.25,"z":-3}},{"tag":null,"value":null}]"#
    );
    let (raw, n) = dense(&[pair(4, 90, &float(0.1))]).finish();
    assert_eq!(
        decode_effect_blob_json(EffectArrayKind::Float, &raw, n).unwrap(),
        r#"[{"tag":90,"value":0.10000000149011612}]"#
    );
}

#[test]
fn effect_json_replaces_recycled_text_and_validates_the_bit_extent_first() {
    let (raw, n) = dense(&[pair(4, 90, &float(0.1))]).finish();
    let kind = EffectArrayKind::Float;
    let mut scratch = String::with_capacity(256);
    scratch.push_str("previous property");
    let address = scratch.as_ptr();
    let json = decode_effect_blob_json_with_buffer(kind, &raw, n, |_| scratch).unwrap();
    assert_eq!(json.as_ptr(), address);
    assert_eq!(json, decode_effect_blob_json(kind, &raw, n).unwrap());
    let bad = decode_effect_blob_json_with_buffer(kind, &[], 1, |_| unreachable!());
    assert_eq!(bad, decode_effect_blob_json(kind, &[], 1));
}

#[test]
fn typed_and_strict_effect_paths_track_distinct_failure_modes() {
    let payload = dense(&[vec![(7, guid(55)), (9, guid(200))]]);
    let values = with_bits(&payload, |mut r| decode_effect_floats(&mut r)).unwrap();
    assert_eq!(
        values,
        [EffectData {
            tag_index: Some(55),
            value: None
        }]
    );
    let bad = dense(&[pair(3, 42, &float(f32::INFINITY))]);
    let duplicate = array(
        1,
        &[(0, pair(3, 1, &float(2.))), (0, pair(3, 2, &float(3.)))],
    );
    let missing = dense(&[pair(3, 2, &float(3.))]);
    for (bits, error) in [
        (
            payload,
            EffectBlobError::NonAdjacentHandles {
                first: 7,
                second: 9,
            },
        ),
        (bad, EffectBlobError::NonFiniteFloat { index: 0 }),
        (
            duplicate,
            EffectBlobError::NonAscendingIndex {
                index: 0,
                previous: 0,
            },
        ),
        (
            missing[..missing.len() - 8].to_vec(),
            EffectBlobError::MissingTerminator {
                context: "EffectDataFloat",
            },
        ),
    ] {
        let (raw, n) = bits.finish();
        assert_eq!(
            decode_effect_blob_json(EffectArrayKind::Float, &raw, n).unwrap_err(),
            error
        );
        assert_eq!(
            with_bits(&bits, |r| validate_effect_blob_reader(
                EffectArrayKind::Float,
                r
            )),
            Err(error)
        );
    }
}

#[test]
fn active_effect_source_order_and_sparse_checkpoint_profile() {
    for (build, first, indexed) in [
        ("11.06", true, true),
        ("12.05", false, true),
        ("13.04", false, false),
        ("china-13.11", false, false),
    ] {
        let layout = Layout::for_branch(&format!("++Ares-Core+release-{build}")).unwrap();
        let fields = active(first, indexed);
        let (raw, n) = dense(std::slice::from_ref(&fields)).finish();
        let row = layout
            .decode_active(&raw, n, SnapshotScope::Main)
            .unwrap()
            .remove(0);
        assert_eq!(row.leaf_count() as usize, fields.len());
        assert_eq!(row.effect_id, 123);
        assert_eq!(row.objects.unwrap()[0].value, 456);
        let (raw, n) = dense(&[fields
            .into_iter()
            .filter(|v| matches!(v.0, 3 | 4 | 7 | 9 | 17 | 33 | 34))
            .collect()])
        .finish();
        assert_eq!(
            layout
                .decode_active(&raw, n, SnapshotScope::Checkpoint)
                .is_ok(),
            build == "13.04"
        );
        assert!(layout.decode_active(&raw, n, SnapshotScope::Main).is_err());
        let call = effect_stop(first, indexed, Some(1), Some(-1.));
        assert_eq!(
            with_bits(&call, |r| layout.decode_stop(r))
                .unwrap()
                .stop_movement_time,
            Some(-1.)
        );
        assert!(
            with_bits(&effect_stop(!first, indexed, None, None), |r| layout
                .decode_stop(r))
            .is_err()
        );
    }
}

#[test]
fn blind_resize_is_explicit_and_location_rotation_must_be_minimal() {
    let layout_profile = Layout::for_branch("++Ares-Core+release-11.06").unwrap();
    let value = layout_profile.decode_blinds(&[2, 0, 0], 24).unwrap();
    assert!(value.trailing_zero && value.writes.is_empty());
    assert!(layout_profile.decode_blinds(&[2, 0], 16).is_err());
    let mut position = vec![];
    position.f64(1.).f64(2.).f64(3.);
    let mut fields = vec![
        (0, guid(21)),
        (1, uint(1, 9)),
        (2, uint(5, 64)),
        (3, vec![false]),
        (4, vec![true]),
        (5, guid(0)),
        (6, dense(&[pair(6, 4, &float(1.5))])),
        (26, position),
        (27, uint(0, 3)),
        (29, float(0.5)),
    ];
    let play = with_bits(&layout(&fields), |r| layout_profile.decode_location_play(r)).unwrap();
    assert_eq!(
        play.handles().collect::<Vec<_>>(),
        fields.iter().map(|v| v.0).collect::<Vec<_>>()
    );
    fields[8].1 = uint(1, 19);
    assert!(with_bits(&layout(&fields), |r| layout_profile.decode_location_play(r)).is_err());
}

#[test]
fn gameplay_effect_cross_checks_declarations_and_outer_framing() {
    let body = fx::body(&fx::fields());
    let read = |b: &BitBuf| with_bits(b, |r| game::decode_reader(r, game::Window::Body));
    let delta = read(&body).unwrap();
    assert_eq!(delta.changed_items[0].evaluated_magnitudes, [0.25, -0.5]);
    assert_eq!(
        delta.changed_items[0].context.associated_net_guid,
        Some(20000)
    );
    assert_eq!(
        with_bits(&fx::tail(1, &body), |r| game::decode_reader(
            r,
            game::Window::ClassNetCache
        )),
        Ok(delta)
    );
    assert_eq!(
        with_bits(&fx::tail(2, &body), |r| game::decode_reader(
            r,
            game::Window::ClassNetCache
        )),
        Err(game::Error::Window)
    );
    let mut duplicate = body.clone();
    duplicate.copy_within(129..161, 161);
    assert_eq!(read(&duplicate), Err(game::Error::DuplicateId));
    for (h, payload, expected) in [
        (
            27,
            fx::attributes("Mismatch", 191),
            game::Error::AttributePath,
        ),
        (
            27,
            fx::attributes("Example", 193),
            game::Error::AttributePath,
        ),
        (33, float(f32::NAN), game::Error::NonFinite),
        (45, fx::context(0, 1), game::Error::Unsupported),
    ] {
        let mut fields = fx::fields();
        fields.iter_mut().find(|f| f.0 == h).unwrap().1 = payload;
        assert_eq!(read(&fx::body(&fields)), Err(expected));
    }
}

#[test]
fn fourth_slot_selection_is_a_branch_specific_input_command() {
    let mut event = uint(1, 4);
    event.bit(true).uint(14, 7).uint(6, 3);
    let mut bytes = vec![30];
    bytes.extend(event.finish().0);
    bytes.push(0);
    let profile = input_event::Layout::for_branch("++Ares-Core+release-13.11").unwrap();
    let expected = input_event::InputEvent::SlotButton {
        pressed: true,
        slot: 14,
        item_index: 3,
    };
    assert_eq!(profile.decode(&bytes, 32), Ok(expected));
    for other in ["13.10", "china-13.11", "13.09"] {
        assert!(input_event::decode(&bytes, 32, &format!("++Ares-Core+release-{other}")).is_err());
    }
    let mut wire = vec![];
    wire.bytes(&bytes);
    let call = layout(&[(0, uint(9, 32)), (1, wire)]);
    assert_eq!(
        with_bits(&call, |r| profile.decode_rpc(r)).unwrap(),
        input_event::InputCapture {
            player_id: 9,
            event: expected
        }
    );
}
