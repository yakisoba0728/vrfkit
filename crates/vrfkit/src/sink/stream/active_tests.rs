//! Check the live parent, sparse child and tag declarations at the same
//! point as a real packet. Refusals must leave the legacy field rows intact.
use super::*;
use crate::sink::test_fixtures::Rig;
use crate::wire::{Error, Route, Value};
use vrf_testkit::{
    BitWrite, BitWriter,
    effects::{Members, active, array, pair},
};

const GROUP: &str = "/Script/ShooterGame.EffectManagerComponent";
const TAGS: &str = "NetworkGameplayTagNodeIndex";
const FIELDS: &[(u32, &str, u32)] = &[
    (2, "ServerActiveEffects", 3301618856),
    (3, "EffectID", 1129645208),
    (4, "SourceID", 1889256837),
    (5, "bLocalEffect", 188844999),
    (6, "bTransient", 1050480628),
    (7, "EffectType", 3979845188),
    (8, "WaitOnReplicationActor", 379828422),
    (9, "FloatValues", 3597032544),
    (10, "58", 68903861),
    (11, "Float", 400309560),
    (13, "VectorValues", 3133045507),
    (14, "58", 3075005098),
    (15, "59", 1853709313),
    (17, "ObjectValues", 865691585),
    (18, "58", 2655104283),
    (19, "100", 2185215010),
    (29, "249", 4117640325),
    (30, "Translation", 2319708401),
    (31, "Scale3D", 1718874636),
    (32, "Socket", 1606293411),
    (33, "StartTimeStamp", 3801979459),
    (34, "AllianceFilter", 4140995033),
];

fn fixture(version: &str, skip: &[u32]) -> Rig {
    let mut rig = Rig::default();
    rig.records.set_wire_capture(
        crate::wire::Routes::ALL,
        &format!("++Ares-Core+release-{version}"),
    );
    rig.declare_group(
        1,
        GROUP,
        37,
        FIELDS
            .iter()
            .copied()
            .filter(|entry| !skip.contains(&entry.0)),
    );
    rig.declare_group(
        2,
        TAGS,
        7,
        [
            (3, "FiringState.AmmoRemaining", 0),
            (4, "FXC.FinalLocation", 0),
            (5, "FXC", 0),
            (6, "FXC", 0),
        ],
    );
    for (id, name, parent) in [
        (42, "EffectManager", Some(22)),
        (501, "MyEffect_C", Some(503)),
        (503, "/Game/Synthetic/myeffect", None),
    ] {
        rig.cache
            .set_net_guid_path(id, name, parent.map(NetworkGuid))
            .unwrap();
    }
    rig
}

fn emit(rig: &mut Rig, cp: bool, items: &[Members]) -> Result<Value, Error> {
    let mut sink = rig.sink();
    sink.enable_measured_array_routes("++Ares-Core+release-13.05");
    if cp {
        sink.enable_checkpoint_block_context(
            vrf_export::CheckpointIdentity::new(1, "snapshot"),
            0,
            0,
        );
    }
    sink.set_current_group_path(GROUP.into());
    sink.current_actor_guid = 22;
    sink.current_object_guid = Some(42);
    let (raw, n) = array(items).finish();
    sink.on_field(2, n, BitReader::with_bit_len(&raw, n.into()).unwrap());
    sink.records.finish_wire_block(sink.cache);
    let fields = &sink.records.fields;
    assert_eq!(
        fields.last().unwrap().raw_bits.as_deref(),
        Some(raw.as_slice())
    );
    let wire = sink.records.wire.as_ref().unwrap();
    assert_eq!(wire.rows.len(), 1);
    let obs = &wire.rows[0];
    assert_eq!(obs.route, Route::ActiveEffects);
    assert_eq!(obs.fields, fields.len() - 1..fields.len());
    obs.value.clone()
}

#[test]
fn only_an_empty_checkpoint_list_can_lack_both_vector_members() {
    let mut empty = active(false, false);
    empty.iter_mut().find(|entry| entry.0 == 13).unwrap().1 = array(&[]);
    for v in ["13.01", "13.02", "13.04", "13.05"] {
        let mut rig = fixture(v, &[14, 15]);
        let Ok(Value::ActiveEffects(items)) = emit(&mut rig, true, std::slice::from_ref(&empty))
        else {
            panic!()
        };
        assert_eq!(items[0].vectors.as_deref(), Some(&[][..]));
        assert!(matches!(
            emit(&mut rig, false, std::slice::from_ref(&empty)),
            Err(Error::ContinuousEffect(_))
        ));
        assert_eq!(
            emit(&mut rig, true, &[active(false, false)]),
            Err(Error::Declaration)
        );
    }
    for skipped in [&[14][..], &[15][..]] {
        assert_eq!(
            emit(
                &mut fixture("13.05", skipped),
                true,
                std::slice::from_ref(&empty)
            ),
            Err(Error::Declaration)
        );
    }
    for v in ["13.06", "13.11", "china-13.11"] {
        assert_eq!(
            emit(
                &mut fixture(v, &[14, 15]),
                true,
                std::slice::from_ref(&empty)
            ),
            Err(Error::Declaration)
        );
    }
}

#[test]
fn full_and_empty_snapshots_count_only_the_parent_bits_and_immediate_members() {
    let mut rig = fixture("13.05", &[]);
    let first = active(false, false);
    let mut sparse = first.clone();
    sparse.retain(|entry| matches!(entry.0, 3 | 7 | 33));
    let main = array(std::slice::from_ref(&first)).bit_len();
    assert!(matches!(
        emit(&mut rig, false, std::slice::from_ref(&first)),
        Ok(Value::ActiveEffects(_))
    ));
    assert_eq!(rig.records.fields.len(), 16);
    let items = [first, sparse];
    let cp = array(&items).bit_len();
    assert!(matches!(
        emit(&mut rig, true, &items),
        Ok(Value::ActiveEffects(_))
    ));
    assert_eq!(emit(&mut rig, true, &[]), Ok(Value::ActiveEffects(vec![])));
    assert!(matches!(
        emit(&mut rig, false, &[]),
        Err(Error::ContinuousEffect(_))
    ));
    let c = rig
        .records
        .wire
        .as_ref()
        .unwrap()
        .counts
        .get(Route::ActiveEffects);
    assert_eq!(
        (c.observed, c.decoded, c.wire_errors, c.declaration_refusals),
        (4, 3, 1, 0)
    );
    assert_eq!(
        (c.elements, c.leaves, c.consumed_bits),
        (3, 33, u64::from(main + cp + 16))
    );
}

#[test]
fn a_wrong_member_tag_or_package_refuses_the_complete_value() {
    for &(slot, name, _) in FIELDS {
        let mut rig = fixture("13.05", &[]);
        rig.cache
            .set_field_on_group(
                1,
                vrf_schema::NetFieldExport {
                    handle: slot,
                    name: name.to_owned(),
                    compatible_checksum: 1,
                },
            )
            .unwrap();
        assert_eq!(
            emit(&mut rig, false, &[active(false, false)]),
            Err(Error::Declaration),
            "slot {slot}"
        );
    }
    for (id, name, parent) in [
        (503, "/Game/Other", None),
        (503, "/Game/MyEffect", Some(507)),
        (501, "MyEffect", Some(503)),
        (501, "MyEffect_C", Some(504)),
        (42, "Other", Some(22)),
        (42, "EffectManager", Some(12)),
    ] {
        let mut rig = fixture("13.05", &[]);
        rig.cache
            .set_net_guid_path(id, name, parent.map(NetworkGuid))
            .unwrap();
        assert_eq!(
            emit(&mut rig, false, &[active(false, false)]),
            Err(Error::Declaration),
            "{name}"
        );
    }
    for (slot, name, crc) in [
        (4, "FiringState.AmmoRemaining", 0),
        (3, "FXC", 1),
        (5, "Unrelated", 0),
    ] {
        let mut rig = fixture("13.05", &[]);
        rig.cache
            .set_field_on_group(
                2,
                vrf_schema::NetFieldExport {
                    handle: slot,
                    name: name.to_owned(),
                    compatible_checksum: crc,
                },
            )
            .unwrap();
        assert_eq!(
            emit(&mut rig, false, &[active(false, false)]),
            Err(Error::Declaration),
            "{name}"
        );
    }
    let mut aliased = active(false, false);
    let pairs = [5, 6].map(|tag| pair(17, tag, BitWriter::new().int_packed(22)));
    aliased.iter_mut().find(|entry| entry.0 == 17).unwrap().1 = array(&pairs);
    assert_eq!(
        emit(&mut fixture("13.05", &[]), false, &[aliased]),
        Err(Error::Declaration)
    );
}
