use vrf_schema::{NetFieldExport, NetFieldExportGroup};

fn declarations(name: &str, parent: u32, child: u32) -> NetFieldExportGroup {
    let mut group = NetFieldExportGroup::new("test".into(), 1, 4);
    for (handle, compatible_checksum) in [(2, parent), (3, child)] {
        assert!(group.set_field(NetFieldExport {
            handle,
            compatible_checksum,
            name: name.into(),
        }));
    }
    group
}

#[test]
fn byte_suffix_and_parent_seed_both_matter() {
    let mut group = declarations("GameRuleBoolValues", 2281685007, 3120757323);
    for width in [None, Some(0), Some(1), Some(7), Some(9)] {
        assert!(group.repeated_array_element(2, "uint8", width).is_none());
    }
    let field = group.repeated_array_element(2, "uint8", Some(8)).unwrap();
    assert_eq!(field.handle, 3);
    group.fields[2].as_mut().unwrap().compatible_checksum ^= 1;
    assert!(group.repeated_array_element(2, "uint8", Some(8)).is_none());
}

#[test]
fn check_adjacency_exact_name_and_cpp_whitespace() {
    let cpp = "TSubclassOf<AGameplayVote> ";
    let mut group = declarations("AllowedVoteTypes", 4227353041, 1899868218);
    assert!(group.repeated_array_element(2, cpp, None).is_some());
    assert!(group.repeated_array_element(2, cpp.trim(), None).is_none());
    for parent in [0, 1, 3, u32::MAX] {
        assert!(group.repeated_array_element(parent, cpp, None).is_none());
    }
    group.fields[3]
        .as_mut()
        .unwrap()
        .name
        .make_ascii_lowercase();
    assert!(group.repeated_array_element(2, cpp, None).is_none());
    group.fields[2]
        .as_mut()
        .unwrap()
        .name
        .make_ascii_lowercase();
    assert!(group.repeated_array_element(2, cpp, None).is_some());
    group.fields[3].as_mut().unwrap().handle = 1;
    assert!(group.repeated_array_element(2, cpp, None).is_none());
    group.fields[3] = None;
    assert!(group.repeated_array_element(2, cpp, None).is_none());
}

#[test]
fn nested_parent_checksum_is_used_verbatim() {
    let group = declarations("PenalizedPlayers", 2079537864, 955739231);
    assert!(
        group
            .repeated_array_element(2, "AShooterPlayerState*", None)
            .is_some()
    );
    assert!(
        group
            .repeated_array_element(2, "APlayerState*", None)
            .is_none()
    );
}
