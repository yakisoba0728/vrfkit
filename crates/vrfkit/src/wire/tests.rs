use super::*;
use crate::FieldValue;
use smallvec::SmallVec;
use vrf_schema::NetFieldExport;
use vrf_testkit::{BitWrite, BitWriter};

mod life;
mod notification_calls;
mod references;
mod voice;
mod zoom;
const BUILD: &str = "++Ares-Core+release-13.11";
const GUN: &str = "/Game/Equippables/Guns/Synthetic.Synthetic_C";
const SKIN: [u32; 4] = [2532819111, 2485766016, 2510043805, 2442512846];
const MULTI: &str = "/Script/ShooterGame.MultiItemSlot";

pub(super) fn field(path: &str, handle: u32, name: &str, crc: u32, bytes: &[u8]) -> FieldRecord {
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

pub(super) fn declare(
    cache: &mut NetGuidCache,
    index: u32,
    path: &str,
    first: u32,
    members: &[(&str, u32)],
) {
    let fields = members
        .iter()
        .enumerate()
        .map(|(i, &(name, crc))| (first + i as u32, name, crc));
    crate::gameplay::tests::group_sized(cache, index, path, first + members.len() as u32, fields);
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
        (BEEP_RPC, Route::BombBeep),
        (HALO_RPC, Route::HaloAction),
        (INPUT_RPC, Route::InputCapture),
        (MELEE_RPC, Route::MeleeImpact),
        (STOP_RPC, Route::EffectStop),
        ("MulticastNotifyDamage_Base", Route::DamageBase),
        ("MulticastNotifyDamage_Point", Route::DamagePoint),
        ("MulticastNotifyHeal", Route::Heal),
        ("MulticastNotifyOverhealDecay", Route::OverhealDecay),
        ("MulticastSectionLifeChange", Route::SectionLifeChange),
    ] {
        for route in Route::all() {
            let call =
                Capture::new(BUILD, Routes::only(&[route])).capture_call("", 0, Some(name), &bits);
            assert_eq!(call.is_some(), route == required);
        }
    }
}

mod tunings {
    use super::*;
    use vrf_net::types::NetworkGuid;

    const PATH: &str = "/Script/ShooterGame.AbilityTuningComponent";
    const MEMBERS: &[(&str, u32)] = &[
        ("ReplicatedAbilityTunings", 1374206702),
        ("AbilityTuningTag", 469025759),
        ("Type", 1038463158),
        ("BoolValue", 2934329932),
        ("IntValue", 1796445795),
        ("FloatValue", 2892091147),
        ("ClassValue", 542250176),
    ];
    const FIRST: &str = "AbilityTuning.Sample.1.Class";
    const SECOND: &str = "AbilityTuning.Sample.1.Cooldown";

    fn setup() -> (NetGuidCache, FieldRecord) {
        let mut cache = NetGuidCache::new();
        declare(&mut cache, 1, PATH, 2, MEMBERS);
        declare(
            &mut cache,
            2,
            "NetworkGameplayTagNodeIndex",
            9,
            &[(FIRST, 0), (SECOND, 0)],
        );
        for (guid, name, outer) in [
            (6, "AbilityTuning", 4),
            (129, "Synthetic_C", 131),
            (131, "/Game/Test/Synthetic", 0),
        ] {
            cache
                .set_net_guid_path(guid, name, Some(NetworkGuid(outer)))
                .unwrap();
        }
        let mut w = BitWriter::new();
        w.int_packed(2);
        for (i, code, float, guid) in [(1, 3, 0., 129), (2, 2, 2.5, 0)] {
            w.int_packed(i)
                .int_packed(4)
                .int_packed(8)
                .int_packed(i + 8)
                .int_packed(5)
                .int_packed(3)
                .bits(code, 3)
                .int_packed(6)
                .int_packed(1)
                .bit(i == 1)
                .int_packed(7)
                .int_packed(32)
                .i32(0)
                .int_packed(8)
                .int_packed(32)
                .f32(float)
                .int_packed(9)
                .int_packed(if guid == 0 { 8 } else { 16 })
                .int_packed(guid)
                .int_packed(0);
        }
        let (raw, bits) = w.int_packed(0).finish();
        let mut row = field(PATH, 2, MEMBERS[0].0, MEMBERS[0].1, &raw);
        row.bit_count = bits;
        (cache, row)
    }

    #[test]
    fn resolves_tag_and_class_in_the_current_scope() {
        let (mut cache, row) = setup();
        for b in ["12.08", "12.10", "13.00", "13.03", "china-13.10"] {
            let mut capture = Capture::new(&format!("++Ares-Core+release-{b}"), Routes::ALL);
            capture.block(&cache, std::slice::from_ref(&row));
            assert_eq!(capture.rows[0].value, Err(Error::Unmeasured));
            assert_eq!(capture.counts.get(Route::AbilityTunings).unmeasured, 1);
        }
        for b in ["12.09", "12.11", "13.01", "13.11", "china-13.11"] {
            let mut capture = Capture::new(
                &format!("++Ares-Core+release-{b}"),
                Routes::only(&[Route::AbilityTunings]),
            );
            for checkpoint in [false, true] {
                capture.clear_packet();
                if checkpoint {
                    capture.set_checkpoint();
                }
                capture.block(&cache, std::slice::from_ref(&row));
                assert_eq!(capture.rows[0].fields, 0..1);
                let Ok(Value::AbilityTunings(items)) = &capture.rows[0].value else {
                    panic!()
                };
                assert_eq!(items.len(), 2);
                assert_eq!(items[0].tag_name, FIRST);
                assert_eq!(items[0].values.class_net_guid, 129);
                assert!(items[0].values.bool_value);
                assert_eq!(
                    items[0].class_package.as_deref(),
                    Some("/Game/Test/Synthetic")
                );
                assert_eq!(items[1].tag_name, SECOND);
                assert_eq!(items[1].values.float_value, 2.5);
                assert!(items[1].class_package.is_none());
            }
            let n = capture.counts.get(Route::AbilityTunings);
            assert_eq!(
                (n.observed, n.decoded, n.consumed_bits, n.elements, n.leaves),
                (2, 2, 2 * u64::from(row.bit_count), 4, 24)
            );
        }
        let mut capture = Capture::new(BUILD, Routes::ALL);
        capture.block(&cache, std::slice::from_ref(&row));
        cache
            .set_net_guid_path(131, "/Game/Test/Other", None)
            .unwrap();
        capture.block(&cache, &[row.clone(), row]);
        assert!(capture.rows[0].value.is_ok());
        assert_eq!(capture.rows[1].value, Err(Error::Declaration));
    }

    #[test]
    fn rejects_wrong_live_declarations_and_distinct_indices_naming_one_tag() {
        for (i, &(name, crc)) in MEMBERS.iter().enumerate() {
            let (mut cache, row) = setup();
            assert!(
                cache
                    .set_field_on_group(
                        1,
                        NetFieldExport {
                            handle: 2 + i as u32,
                            name: name.into(),
                            compatible_checksum: crc ^ 1,
                        }
                    )
                    .unwrap()
            );
            refused(&cache, row);
        }
        for (name, crc) in [
            (FIRST, 0),
            ("FXC.Sample", 0),
            ("AbilityTuning..Sample", 0),
            ("AbilityTuning.X!", 0),
            (SECOND, 1),
        ] {
            let (mut cache, row) = setup();
            assert!(
                cache
                    .set_field_on_group(
                        2,
                        NetFieldExport {
                            handle: 10,
                            name: name.into(),
                            compatible_checksum: crc,
                        }
                    )
                    .unwrap()
            );
            refused(&cache, row);
        }
    }

    fn refused(cache: &NetGuidCache, row: FieldRecord) {
        let mut capture = Capture::new(BUILD, Routes::ALL);
        capture.block(cache, &[row]);
        assert_eq!(capture.rows[0].value, Err(Error::Declaration));
        let n = capture.counts.get(Route::AbilityTunings);
        assert_eq!(
            (
                n.declaration_refusals,
                n.decoded,
                n.consumed_bits,
                n.elements,
                n.leaves
            ),
            (1, 0, 0, 0, 0)
        );
    }

    #[test]
    fn rejects_inconsistent_source_and_unregistered_or_conflicting_classes() {
        for (guid, name, outer) in [
            (6, "Other", 4),
            (6, "AbilityTuning", 6),
            (6, "AbilityTuning", 0),
            (129, "Synthetic", 131),
            (129, "Synthetic_C", 133),
            (131, "/Other/Test/Synthetic", 0),
            (131, "/Game/Test/Synthetic", 129),
        ] {
            let (mut cache, row) = setup();
            cache
                .set_net_guid_path(guid, name, Some(NetworkGuid(outer)))
                .unwrap();
            refused(&cache, row);
        }
        for i in 0..6 {
            let (cache, mut row) = setup();
            match i {
                0 => row.actor_net_guid = 6,
                1 => row.actor_net_guid = 0,
                2 => row.object_net_guid = None,
                3 => row.handle = 3,
                4 => row.compatible_checksum = None,
                _ => row.value = FieldValue::Bool(false),
            }
            refused(&cache, row);
        }
        let (cache, mut row) = setup();
        row.bit_count -= 1;
        let mut capture = Capture::new(BUILD, Routes::ALL);
        capture.block(&cache, &[row]);
        assert!(matches!(capture.rows[0].value, Err(Error::Array(_))));
        assert_eq!(capture.counts.get(Route::AbilityTunings).wire_errors, 1);
    }
}

#[track_caller]
fn one_property(
    cache: &NetGuidCache,
    build: &str,
    route: Route,
    row: &FieldRecord,
) -> Result<Value, Error> {
    let mut capture = Capture::new(build, Routes::only(&[route]));
    let fields = std::slice::from_ref(row);
    capture.block(cache, fields);
    assert_eq!(capture.rows.len(), 1);
    let obs = capture.rows.pop().unwrap();
    assert_eq!(obs.route, route);
    assert_eq!(obs.fields, 0..1);
    assert!(std::ptr::eq(obs.source(fields).unwrap(), fields));
    let counts = capture.counts.get(route);
    assert_eq!(counts.observed, 1);
    assert_eq!(counts.decoded, u64::from(obs.value.is_ok()));
    assert_eq!(
        counts.consumed_bits,
        counts.decoded * u64::from(row.bit_count)
    );
    assert_eq!(
        counts.unmeasured,
        u64::from(matches!(obs.value, Err(Error::Unmeasured)))
    );
    assert_eq!(
        counts.declaration_refusals,
        u64::from(matches!(obs.value, Err(Error::Declaration)))
    );
    assert_eq!(
        counts.wire_errors + counts.unmeasured + counts.declaration_refusals + counts.decoded,
        1
    );
    obs.value
}

const BLIND_MANAGER: &str = "/Script/ShooterGame.BlindManagerComponent";

fn blind_cache(
    swap: bool,
    owner: u32,
    config: bool,
    missing: Option<u32>,
    size: u32,
) -> NetGuidCache {
    use vrf_net::types::NetworkGuid;
    let mut cache = NetGuidCache::new();
    let mut members = [
        ("ActiveBlinds", 3853965310),
        ("BlindId", 2836858544),
        ("SourceID", 4130766059),
        ("EffectID", 3321413110),
        ("bLocalEffect", 2802682995),
        ("bTransient", 815378154),
        ("InitialDuration", 1370668337),
        ("StartNetMovementTime", 2358118895),
        ("BlindConfig", 4121438116),
        ("CausingActor", 2370661694),
    ];
    if swap {
        members.swap(2, 3);
    }
    let fields = members
        .into_iter()
        .enumerate()
        .map(|(i, (n, c))| (i as u32 + 2, n, c))
        .chain([(13, "LongestActiveBlindDuration", 3_668_710_569)])
        .filter(|(h, _, _)| Some(*h) != missing);
    crate::gameplay::tests::group_sized(&mut cache, 1, BLIND_MANAGER, size, fields);
    cache
        .set_net_guid_path(6, "BlindManagerComponent", Some(NetworkGuid(owner)))
        .unwrap();
    if config {
        cache.set_net_guid_path(129, "BlindConfig", None).unwrap();
    }
    cache
}

#[test]
fn blind_capture_checks_the_live_source_order_owner_and_config() {
    let mut w = BitWriter::new();
    let (raw, bits) = w
        .int_packed(1)
        .int_packed(1)
        .int_packed(5)
        .int_packed(9)
        .bit(true)
        .int_packed(0)
        .int_packed(11)
        .int_packed(16)
        .int_packed(129)
        .int_packed(0)
        .int_packed(0)
        .finish();
    let mut row = field(BLIND_MANAGER, 2, "ActiveBlinds", 3853965310, &raw);
    row.bit_count = bits;
    let run = |build: &str, swap, owner, config| {
        let cache = blind_cache(swap, owner, config, None, 15);
        one_property(&cache, build, Route::ActiveBlinds, &row)
    };
    let old = "++Ares-Core+release-12.04";
    let Ok(Value::ActiveBlinds(update)) = run(old, false, 4, true) else {
        panic!()
    };
    assert_eq!(update.writes[0].source_id, Some(EffectSource::IndexedZero));
    assert_eq!(update.writes[0].blind_config_net_guid, Some(129));
    assert_eq!(run(old, true, 4, true), Err(Error::Declaration));
    assert_eq!(run(old, false, 8, true), Err(Error::Declaration));
    assert_eq!(run(old, false, 4, false), Err(Error::Declaration));
    assert_eq!(
        run("++Ares-Core+release-12.11", true, 4, true),
        Err(Error::Unmeasured)
    );
    assert_eq!(
        run(BUILD, true, 4, true),
        Err(Error::ContinuousEffect(EffectError::Framing))
    );
}

#[test]
fn blind_profile_requires_complete_declarations_even_on_a_clear() {
    let row = field(BLIND_MANAGER, 2, "ActiveBlinds", 3853965310, &[0, 0]);
    let run = |missing, size| {
        one_property(
            &blind_cache(true, 4, false, missing, size),
            BUILD,
            Route::ActiveBlinds,
            &row,
        )
    };
    assert!(matches!(run(None, 15), Ok(Value::ActiveBlinds(_))));
    for h in (3..=11).chain([13]) {
        assert_eq!(run(Some(h), 15), Err(Error::Declaration), "missing {h}");
    }
    for n in [14, 16] {
        assert_eq!(run(None, n), Err(Error::Declaration));
    }
    for handle in [0, 1, 12, 13, 14] {
        let mut cache = blind_cache(true, 4, false, None, 15);
        assert!(
            cache
                .set_field_on_group(
                    1,
                    NetFieldExport {
                        handle,
                        name: "Extra".into(),
                        compatible_checksum: 1
                    }
                )
                .unwrap()
        );
        assert_eq!(
            one_property(&cache, BUILD, Route::ActiveBlinds, &row),
            Err(Error::Declaration)
        );
    }
}

#[test]
fn selected_v2_checks_legacy_layout_and_local_asset_registrations() {
    use vrf_net::types::NetworkGuid;
    const GROUP: &str = "/Script/ShooterGame.PersonalizationComponent";
    let members = [
        ("SelectedV2", 4218721055),
        ("EquippableDataAsset", 1793937854),
        ("EquippableSkinDataAsset", 3765038216),
        ("EquippableSkinLevelDataAsset", 603923741),
        ("EquippableSkinChromaDataAsset", 3166589204),
        ("EquippableCharmDataAsset", 3345806642),
        ("EquippableCharmLevelDataAsset", 1087985310),
        ("A", 3055317389),
        ("B", 3032643242),
        ("C", 3044510647),
        ("D", 2977855716),
        ("DynamicMappings", 149045687),
        ("EquippableAttachments", 3137596882),
        ("SocketAsset", 3666994016),
        ("AttachmentAsset", 856446005),
    ];
    let mut cache = NetGuidCache::new();
    declare(&mut cache, 1, GROUP, 2, &members);
    cache
        .set_net_guid_path(6, "PersonalizationComponent", Some(NetworkGuid(4)))
        .unwrap();
    let mut table = BitWriter::new();
    table.int_packed(1).int_packed(1);
    for (i, guid) in [3, 5, 7, 9, 0, 0].into_iter().enumerate() {
        table
            .int_packed(4 + i as u32)
            .int_packed(8)
            .int_packed(guid);
    }
    for h in 9..=12 {
        table.int_packed(h + 1).int_packed(32).i32(0);
    }
    let (raw, _) = table
        .int_packed(14)
        .int_packed(0)
        .int_packed(0)
        .int_packed(0)
        .finish();
    let fields = [field(GROUP, 2, members[0].0, members[0].1, &raw)];
    let read = |cache: &NetGuidCache, version: &str| {
        let mut wire = Capture::new(version, Routes::only(&[Route::SelectedV2]));
        wire.block(cache, &fields);
        wire.rows.pop().unwrap().value
    };
    let old = "++Ares-Core+release-11.08";
    assert_eq!(read(&cache, old), Err(Error::Declaration));
    for id in [3, 5, 7, 9] {
        cache.set_net_guid_path(id, "StaticAsset", None).unwrap();
    }
    let Ok(Value::SelectedV2(items)) = read(&cache, old) else {
        panic!()
    };
    assert!(items[0].dynamic_mappings_present);
    assert_eq!(read(&cache, BUILD), Err(Error::Declaration));
}
