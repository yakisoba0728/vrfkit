use super::*;
use crate::gameplay::tests::{group_sized, set_field};
use crate::wire::{Capture, Route, tests::field};
use vrf_schema::{NetworkGuid, property_checksum};
use vrf_testkit::{BitWrite, BitWriter};

#[test]
fn both_arrays_and_source_reproduce_their_member_checksums() {
    let check = |(name, wire): Signature, cpp: &str, parent| {
        assert_eq!(property_checksum(name, cpp, parent), Some(wire));
    };
    check(CHARACTERS[0], "TArray", 0);
    check(
        CHARACTERS[1],
        "TWeakObjectPtr<AShooterCharacter>",
        CHARACTERS[0].1,
    );
    check(ACTORS[0], "TArray", 0);
    let seed = property_checksum(ACTORS[0].0, "FDebuffRevealedActor", ACTORS[0].1).unwrap();
    assert_eq!(seed, 632_019_273);
    check(("Actor", ACTORS[1].1), "AActor*", seed);
    check(ACTORS[2], "float", seed);
    check(ACTORS[3], "bool", seed);
    check(ACTORS[4], "UBaseTeamComponent*", seed);
    check(SOURCE, "TWeakObjectPtr<AActor>", 0);
}

fn fixture(members: &[Signature], source: u32) -> NetGuidCache {
    let mut cache = NetGuidCache::new();
    let fields = members
        .iter()
        .enumerate()
        .map(|(i, &(name, crc))| (i as u32 + 2, name, crc))
        .chain([(source, SOURCE.0, SOURCE.1)]);
    group_sized(&mut cache, 1, GROUP, source + 1, fields);
    cache
        .set_net_guid_path(6, "TeamReconInfoComponent", Some(NetworkGuid(4)))
        .unwrap();
    cache
}

fn capture(
    cache: &NetGuidCache,
    branch: &str,
    row: &FieldRecord,
    cp: bool,
) -> Result<Value, Error> {
    let route = match row.field_name.as_deref().unwrap() {
        "DebuffRevealedCharacters" => Route::DebuffRevealedCharacters,
        "DebuffRevealedActors" => Route::DebuffRevealedActors,
        "LastRevealSource" => Route::LastRevealSource,
        _ => panic!(),
    };
    Capture::scoped(branch, cp).one_property(cache, row, route)
}

#[test]
fn branch_and_declarations_are_checked_even_for_empty_lists_and_nulls() {
    for (tag, signatures, source) in [
        ("11.10", CHARACTERS, 5),
        ("12.02", &ACTORS[..4], 7),
        ("china-13.11", ACTORS, 8),
    ] {
        let mut cache = fixture(signatures, source);
        let (name, crc) = signatures[0];
        let empty = field(GROUP, 2, name, crc, &[0; 2]);
        let null = field(GROUP, source, SOURCE.0, SOURCE.1, &[0]);
        assert!(matches!(
            capture(&cache, tag, &empty, true),
            Ok(Value::Revealed(_))
        ));
        assert_eq!(
            capture(&cache, tag, &null, true),
            Ok(Value::LastRevealSource(0))
        );
        assert_eq!(
            capture(&cache, "12.04", &null, false),
            Err(Error::Unmeasured)
        );
        for other in ["11.10", "12.02", "china-13.11"] {
            assert_eq!(capture(&cache, other, &empty, false).is_ok(), tag == other);
        }
        set_field(&mut cache, 1, 3, signatures[1].0, signatures[1].1 ^ 1);
        assert_eq!(capture(&cache, tag, &empty, true), Err(Error::Declaration));
        assert_eq!(capture(&cache, tag, &null, false), Err(Error::Declaration));
    }
}

#[test]
fn slot_six_names_a_team_subobject_independent_of_the_source_actor() {
    let mut cache = fixture(ACTORS, 8);
    let mut w = BitWriter::new();
    let (raw, bits) = w
        .int_packed(1)
        .int_packed(1)
        .int_packed(4)
        .int_packed(16)
        .int_packed(246)
        .int_packed(7)
        .int_packed(8)
        .int_packed(22)
        .int_packed(0)
        .int_packed(0)
        .finish();
    let mut row = field(GROUP, 2, ACTORS[0].0, ACTORS[0].1, &raw);
    row.bit_count = bits;
    for (name, outer) in [
        ("BlueTeam", 240),
        ("BombTeam", 246),
        ("BombTeam", 4),
        ("BombTeam", 243),
    ] {
        cache
            .set_net_guid_path(22, name, Some(NetworkGuid(outer)))
            .unwrap();
        assert_eq!(
            capture(&cache, "13.10", &row, false),
            Err(Error::Declaration)
        );
    }
    cache
        .set_net_guid_path(22, "BombTeam", Some(NetworkGuid(240)))
        .unwrap();
    assert!(matches!(
        capture(&cache, "13.10", &row, false),
        Ok(Value::Revealed(_))
    ));
    assert_eq!(capture(&cache, "13.10", &row, true), Err(Error::Unmeasured));
    let (raw, _) = BitWriter::new().int_packed(282).finish();
    let source = field(GROUP, 8, SOURCE.0, SOURCE.1, &raw);
    assert_eq!(
        capture(&cache, "13.10", &source, false),
        Ok(Value::LastRevealSource(282))
    );
    assert!(capture(&cache, "13.10", &source, true).is_err());
    cache.set_net_guid_path(282, "Other", None).unwrap();
    assert!(capture(&cache, "13.10", &source, false).is_err());
}
