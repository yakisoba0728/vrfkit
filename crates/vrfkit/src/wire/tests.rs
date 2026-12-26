use super::*;
use crate::FieldValue;
use smallvec::SmallVec;
use vrf_schema::{NetFieldExport, NetFieldExportGroup};
use vrf_testkit::{BitWrite, BitWriter};

const BUILD: &str = "++Ares-Core+release-13.11";
const GUN: &str = "/Game/Equippables/Guns/Synthetic.Synthetic_C";
const SKIN: [u32; 4] = [2532819111, 2485766016, 2510043805, 2442512846];
const MULTI: &str = "/Script/ShooterGame.MultiItemSlot";

fn field(path: &str, handle: u32, name: &str, crc: u32, bytes: &[u8]) -> FieldRecord {
    FieldRecord {
        time_ms: 1,
        packet_id: 2,
        channel_index: 3,
        actor_net_guid: 4,
        object_net_guid: Some(6),
        group_path: path.into(),
        handle,
        field_name: Some(name.into()),
        compatible_checksum: Some(crc),
        bit_count: bytes.len() as u32 * 8,
        raw_bits: Some(SmallVec::from_slice(bytes)),
        value: FieldValue::None,
    }
}

fn declare(cache: &mut NetGuidCache, index: u32, path: &str, first: u32, members: &[(&str, u32)]) {
    cache
        .add_export_group(NetFieldExportGroup::new(
            path.into(),
            index,
            first + members.len() as u32,
        ))
        .unwrap();
    for (i, &(name, compatible_checksum)) in members.iter().enumerate() {
        assert!(
            cache
                .set_field_on_group(
                    index,
                    NetFieldExport {
                        handle: first + i as u32,
                        name: name.into(),
                        compatible_checksum,
                    }
                )
                .unwrap()
        );
    }
}

fn words(cache: &mut NetGuidCache, path: &str, start: u32) -> Vec<FieldRecord> {
    let members = [
        ("A", SKIN[0]),
        ("B", SKIN[1]),
        ("C", SKIN[2]),
        ("D", SKIN[3]),
    ];
    declare(cache, 1, path, start, &members);
    members
        .into_iter()
        .zip([i32::MIN, -1, 0, i32::MAX])
        .enumerate()
        .map(|(i, ((name, crc), word))| {
            field(path, start + i as u32, name, crc, &word.to_le_bytes())
        })
        .collect()
}

#[test]
fn asset_offsets_require_the_exact_branch_and_property_declarations() {
    for (branch, offset) in [
        ("11.10", 32),
        ("12.08", 31),
        ("12.09", 25),
        ("china-13.11", 25),
    ] {
        let mut cache = NetGuidCache::new();
        let fields = words(&mut cache, GUN, offset);
        let mut capture = Capture::new(&format!("++Ares-Core+release-{branch}"), Routes::ALL);
        capture.block(&cache, &fields);
        assert_eq!(
            capture.rows,
            [Observation {
                fields: 0..4,
                route: Route::Skin,
                value: Ok(Value::Asset(AssetId([i32::MIN, -1, 0, i32::MAX])))
            }]
        );
        let totals = capture.counts.get(Route::Skin);
        assert_eq!(
            (
                totals.decoded,
                totals.consumed_bits,
                totals.elements,
                totals.leaves
            ),
            (1, 128, 1, 4)
        );
        capture.clear_packet();
        assert!(capture.rows.is_empty());
        assert!(
            cache
                .set_field_on_group(
                    1,
                    NetFieldExport {
                        handle: offset + 2,
                        name: "C".into(),
                        compatible_checksum: 1
                    }
                )
                .unwrap()
        );
        capture.block(&cache, &fields);
        assert_eq!(capture.rows[0].value, Err(Error::Declaration));
        let totals = capture.counts.get(Route::Skin);
        assert_eq!(
            (totals.observed, totals.decoded, totals.declaration_refusals),
            (2, 1, 1)
        );
    }
    for (path, slot) in [
        (GUN, 31),
        ("/Game/Unrelated_C", 25),
        ("/Game/Equippables/Guns/A_C:Other_C", 25),
    ] {
        let mut cache = NetGuidCache::new();
        let fields = words(&mut cache, path, slot);
        let mut capture = Capture::new(BUILD, Routes::ALL);
        capture.block(&cache, &fields);
        assert_eq!(capture.rows[0].value, Err(Error::Declaration));
    }
}

#[test]
fn adjacent_assets_never_cross_block_or_actor_boundaries() {
    let mut cache = NetGuidCache::new();
    let fields = words(&mut cache, GUN, 25);
    for split in 1..4 {
        let mut capture = Capture::new(BUILD, Routes::ALL);
        capture.block(&cache, &fields[..split]);
        capture.block(&cache, &fields);
        assert_eq!(capture.rows.len(), 2);
        assert_eq!(capture.rows[0].fields, 0..split);
        assert_eq!(capture.rows[1].fields, split..4);
        assert!(capture.rows.iter().all(|v| v.value == Err(Error::Asset)));
        let totals = capture.counts.get(Route::Skin);
        assert_eq!((totals.wire_errors, totals.consumed_bits), (2, 0));
    }
    for change in 0..11 {
        let mut capture = Capture::new(BUILD, Routes::ALL);
        let mut broken = fields.clone();
        let row = &mut broken[2];
        match change {
            0 => row.actor_net_guid += 2,
            1 => row.object_net_guid = None,
            2 => row.channel_index += 1,
            3 => row.packet_id += 1,
            4 => row.time_ms += 1,
            5 => row.group_path = "Other".into(),
            6 => row.bit_count = 31,
            7 => row.raw_bits = None,
            8 => row.handle += 1,
            9 => row.field_name = Some("B".into()),
            _ => row.compatible_checksum = None,
        }
        broken.extend_from_slice(&fields);
        capture.block(&cache, &broken);
        let (last, earlier) = capture.rows.split_last().unwrap();
        assert_eq!(last.fields, 4..8);
        assert!(last.value.is_ok());
        assert!(!earlier.is_empty() && earlier.iter().all(|v| v.value.is_err()));
        assert_eq!(capture.counts.get(Route::Skin).decoded, 1);
    }
}

#[test]
fn sparse_updates_have_independent_refusals_and_explicit_empty_values() {
    let mut cache = NetGuidCache::new();
    declare(
        &mut cache,
        1,
        MULTI,
        1,
        &[("MultiContents", 3216223256), ("MultiContents", 31807053)],
    );
    let valid = field(MULTI, 1, "MultiContents", 3216223256, &[0, 0]);
    for branch in [
        "13.11",
        "++Ares-Core+release-12.10",
        "++Ares-Core+release-13.03",
    ] {
        let mut capture = Capture::new(branch, Routes::ALL);
        capture.block(&cache, std::slice::from_ref(&valid));
        assert_eq!(capture.rows[0].value, Err(Error::Unmeasured));
        assert_eq!(capture.counts.get(Route::MultiContents).unmeasured, 1);
    }
    let mut bad_crc = valid.clone();
    bad_crc.compatible_checksum = None;
    let mut bad_raw = valid.clone();
    bad_raw.raw_bits = None;
    let mut capture = Capture::new(BUILD, Routes::ALL);
    capture.block(
        &cache,
        &[field(MULTI, 0, "Other", 0, &[]), bad_crc, bad_raw, valid],
    );
    assert_eq!(capture.rows[0].value, Err(Error::Declaration));
    assert_eq!(capture.rows[1].value, Err(Error::Array(ArrayError::Window)));
    assert_eq!(
        capture.rows[2],
        Observation {
            fields: 3..4,
            route: Route::MultiContents,
            value: Ok(Value::MultiContents(MultiContents {
                capacity: 0,
                writes: vec![]
            }))
        }
    );
    let c = capture.counts.get(Route::MultiContents);
    assert_eq!(
        (c.observed, c.decoded, c.declaration_refusals, c.wire_errors),
        (3, 1, 1, 1)
    );
    assert_eq!((c.consumed_bits, c.elements, c.leaves), (16, 0, 0));
}

#[test]
fn parameter_handles_are_checked_separately_from_the_function_slot() {
    let mut cache = NetGuidCache::new();
    let cnc = "/Game/Audio/VOComponent/Test.Test_C_ClassNetCache";
    let params = "/Game/Audio/VOComponent/BaseVOComponent.BaseVOComponent_C:TriggerVOLineToTeam";
    declare(
        &mut cache,
        3,
        cnc,
        2,
        &[("TriggerVOLineToTeam", 2373596187)],
    );
    declare(
        &mut cache,
        2,
        params,
        17,
        &[("SpecificAllies", 2068114329), ("SpecificAllies", 32891797)],
    );
    let mut bits = BitWriter::new();
    bits.int_packed(2);
    for i in 1..=2 {
        bits.int_packed(i)
            .int_packed(19)
            .int_packed(16)
            .int_packed(128 + 2 * i)
            .int_packed(0);
    }
    bits.int_packed(0);
    let rpc = field(
        cnc,
        2,
        "TriggerVOLineToTeam.SpecificAllies",
        2068114329,
        &bits.finish().0,
    );
    let mut rows = words(&mut cache, GUN, 25);
    let mut capture = Capture::new(BUILD, Routes::ALL);
    rows.push(rpc.clone());
    capture.rpc(&cache, &rows, params, 17);
    for (group, idx) in [(params, 16), (cnc, 17)] {
        rows.push(rpc.clone());
        capture.rpc(&cache, &rows, group, idx);
    }
    capture.block(&cache, &rows);
    assert_eq!(capture.rows.len(), 4);
    assert_eq!(capture.rows[0].route, Route::Skin);
    assert_eq!(
        capture.rows[1],
        Observation {
            fields: 4..5,
            route: Route::SpecificAllies,
            value: Ok(Value::SpecificAllies([130, 132]))
        }
    );
    assert_eq!(
        capture
            .counts
            .get(Route::SpecificAllies)
            .declaration_refusals,
        2
    );
}

#[test]
fn reward_parent_and_all_static_indices_move_together() {
    let path = "/Script/ShooterGame.OwnerExclusivePlayerInfo";
    let members = declarations::REWARDS;
    for (version, parent) in [
        ("11.06", 21),
        ("12.03", 21),
        ("12.04", 18),
        ("china-13.11", 18),
    ] {
        let branch = format!("++Ares-Core+release-{version}");
        let mut cache = NetGuidCache::new();
        declare(&mut cache, 1, path, parent, members);
        let write = BitWriter::new()
            .int_packed(3)
            .int_packed(2)
            .int_packed(parent + 3)
            .int_packed(32)
            .u32(0x8000_0001)
            .int_packed(parent + 13)
            .int_packed(32)
            .i32(4)
            .int_packed(0)
            .int_packed(0)
            .finish()
            .0;
        let reward = |raw: &[u8]| field(path, parent, "TrackedRewards", 976048801, raw);
        let mut capture = Capture::new(&branch, Routes::ALL);
        capture.block(
            &cache,
            &[reward(&[2, 0, 0]), reward(&write), reward(&[0, 0])],
        );
        let c = capture.counts.get(Route::TrackedRewards);
        assert_eq!((c.decoded, c.elements, c.leaves), (3, 1, 2));
        assert_eq!(c.consumed_bits, 40 + 8 * write.len() as u64);
        let Ok(Value::TrackedRewards(delta)) = &capture.rows[1].value else {
            panic!()
        };
        assert_eq!((delta.capacity, delta.writes[0].index), (3, 1));
        assert_eq!(delta.writes[0].words[1], Some([1, 0, 0, 128]));
        assert_eq!(delta.writes[0].instances, Some(4));

        let other = if parent == 21 {
            BUILD
        } else {
            "++Ares-Core+release-11.06"
        };
        let mut wrong = Capture::new(other, Routes::ALL);
        wrong.block(&cache, &[reward(&write)]);
        assert_eq!(wrong.rows[0].value, Err(Error::Declaration));
        for i in 0..members.len() {
            let mut altered = members.to_vec();
            altered[i].1 ^= 1;
            let mut bad = NetGuidCache::new();
            declare(&mut bad, 1, path, parent, &altered);
            capture.clear_packet();
            capture.block(&bad, &[reward(&[0, 0]), reward(&write)]);
            assert!(
                capture
                    .rows
                    .iter()
                    .all(|o| o.value == Err(Error::Declaration))
            );
        }
        let c = capture.counts.get(Route::TrackedRewards);
        assert_eq!((c.observed, c.decoded, c.declaration_refusals), (33, 3, 30));
    }
}

#[test]
fn every_selection_matches_a_filtered_full_pass_even_for_bad_and_split_rows() {
    let mut cache = NetGuidCache::new();
    let mut fields = words(&mut cache, GUN, 25);
    declare(
        &mut cache,
        2,
        MULTI,
        1,
        &[("MultiContents", 3216223256), ("MultiContents", 31807053)],
    );
    fields.push(field(MULTI, 1, "MultiContents", 3216223256, &[0, 0]));
    fields.push(field(MULTI, 1, "MultiContents", 3216223256, &[0]));
    fields.extend_from_within(0..4);
    fields.push(field(
        "Wrong",
        4,
        "TriggerVOLineToTeam.SpecificAllies",
        1,
        &[],
    ));
    fields.extend_from_within(0..5);
    let run = |routes| {
        let mut c = Capture::new(BUILD, routes);
        c.block(&cache, &fields[..6]);
        c.block(&cache, &fields[..8]);
        c.rpc(&cache, &fields[..11], "Wrong", 1);
        c.block(&cache, &fields);
        assert_eq!(c.start, fields.len());
        c
    };
    let all = run(Routes::ALL);
    assert_eq!(all.rows.len(), 8);
    assert_eq!(all.counts.get(Route::Skin).wire_errors, 2);
    assert_eq!(all.counts.get(Route::MultiContents).wire_errors, 1);
    assert_eq!(
        all.counts.get(Route::SpecificAllies).declaration_refusals,
        1
    );
    let three = [Route::Skin, Route::MultiContents, Route::SpecificAllies];
    for mask in 0..8 {
        let names = three
            .iter()
            .enumerate()
            .filter_map(|(i, &r)| (mask & (1 << i) != 0).then_some(r))
            .collect::<Vec<_>>();
        let routes = Routes::only(&names);
        let selected = run(routes);
        assert!(
            selected
                .rows
                .iter()
                .eq(all.rows.iter().filter(|r| names.contains(&r.route)))
        );
        for (route, c) in selected.counts.iter() {
            if names.contains(&route) {
                assert_eq!(c, all.counts.get(route));
            } else {
                assert_eq!(*c, RouteCounts::default());
            }
        }
    }
}

#[test]
fn complete_call_capture_requires_the_matching_route() {
    let bits = BitReader::new(&[0]);
    for (name, required) in [
        (INPUT_RPC, Route::InputCapture),
        (MELEE_RPC, Route::MeleeImpact),
        (STOP_RPC, Route::EffectStop),
    ] {
        for route in Route::ALL {
            let call = Call::capture(name, &bits, Routes::only(&[route]));
            assert_eq!(call.is_some(), route == required);
        }
    }
}
