#![forbid(unsafe_code)]
//! Contract checks for the immutable catalog and the code generator.

use vrf_data::{
    self as field, self as key, self as versions, enums as enum_facts, routes as route_facts,
};
#[path = "contract/abilities.rs"]
mod abilities;
#[path = "contract/admissions.rs"]
mod admissions;
#[path = "contract/catalog.rs"]
mod catalog;
#[path = "contract/classes.rs"]
mod classes;
#[path = "contract/combat.rs"]
mod combat;
#[path = "../src/compiler/mod.rs"]
mod compiler;
#[path = "contract/declarations.rs"]
mod declarations;
#[path = "contract/profiles.rs"]
mod profiles;
#[path = "contract/projection.rs"]
mod projection;
#[path = "contract/round_state.rs"]
mod round_state;
#[path = "contract/support.rs"]
mod support;
#[path = "contract/table_fields.rs"]
mod table_fields;

use vrf_data::{
    BOTH, BUILDS, BuildId, BuildMask, CHECKPOINT, Catalog, MAIN, Scope, TABLES, VERSIONS,
};

fn streams() -> impl Iterator<Item = Catalog> {
    BuildId::ALL
        .into_iter()
        .flat_map(|build| Scope::ALL.map(|scope| Catalog::new(build, scope)))
}

#[test]
fn exact_branch_columns_and_independent_two_bit_masks() {
    assert_eq!((MAIN, CHECKPOINT, BOTH), (1, 2, 3));
    assert_eq!(BUILDS.len(), 29);
    assert_eq!(BUILDS[28], "++Ares-Core+release-china-13.11");
    for (i, branch) in BUILDS.into_iter().enumerate() {
        let b = BuildId::for_branch(branch).unwrap();
        assert_eq!(BuildId::from_index(i), Some(b));
        assert_eq!(BuildId::for_version(VERSIONS[i]), Some(b));
        assert_eq!(b.branch(), branch);
        assert_eq!(vrf_data::measured_version(branch), Some(VERSIONS[i]));
        for bad in [
            branch.to_lowercase(),
            branch.to_uppercase(),
            format!("{branch} "),
            format!("{branch}.0"),
            b.version().to_string(),
        ] {
            assert!(BuildId::for_branch(&bad).is_none());
        }
        for (c, bits) in [('-', 0), ('M', 1), ('C', 2), ('B', 3)] {
            let mut column = vec![b'-'; BUILDS.len()];
            column[i] = c as u8;
            let mask = BuildMask::parse(std::str::from_utf8(&column).unwrap()).unwrap();
            assert_eq!(mask.bits(), (bits as u64) << (2 * i));
            assert_eq!(mask.streams(b), bits);
            for stream in streams() {
                assert_eq!(
                    stream.admits(mask),
                    stream.build == b && bits & stream.scope as u8 != 0
                );
            }
        }
    }
    for bad in [
        "++Ares-Core+release-13.03",
        "++Ares-Core+release-13.07",
        "++Ares-Core+release-13.12",
        "13.11",
        "",
    ] {
        assert!(Catalog::for_branch(bad, Scope::Main).is_none());
    }
    assert!(BuildId::from_index(29).is_none());
    assert!(BuildMask::from_bits(1 << 58).is_none());
    assert_eq!(BuildMask::parse(&"B".repeat(29)), Some(BuildMask::ALL));
    assert_eq!(BuildMask::parse(&"-".repeat(29)), Some(BuildMask::EMPTY));
    for s in [
        "C".repeat(28),
        "C".repeat(30),
        "b".repeat(29),
        "X".repeat(29),
    ] {
        assert!(BuildMask::parse(&s).is_none());
    }
}

#[test]
fn runtime_sources_keep_headers_hashes_whitespace_and_precedence() {
    use vrf_data::client as c;
    use vrf_data::reflection as r;
    let expected = [
        ("client/bodies", c::BODIES.len()),
        ("client/classes", c::CLASSES.len()),
        ("client/measurements", c::MEASUREMENTS.len()),
        ("client/tuning", c::TUNING.len()),
        ("reflection/analytics", r::ANALYTICS.len()),
        ("reflection/arguments", r::ARGUMENTS.len()),
        ("reflection/arrays", r::ARRAYS.len()),
        ("reflection/ground", r::GROUND.len()),
        ("reflection/ground_sources", r::GROUND_SOURCES.len()),
        ("reflection/instance_methods", r::INSTANCE_METHODS.len()),
        (
            "reflection/instance_parameters",
            r::INSTANCE_PARAMETERS.len(),
        ),
        (
            "reflection/instance_properties",
            r::INSTANCE_PROPERTIES.len(),
        ),
        ("reflection/instance_values", r::INSTANCE_VALUES.len()),
        ("reflection/labels", r::LABELS.len()),
        ("reflection/members", r::MEMBERS.len()),
        ("reflection/methods", r::METHODS.len()),
        ("reflection/properties", r::PROPERTIES.len()),
        ("reflection/resizes", r::RESIZES.len()),
        ("reflection/reward_shapes", r::REWARD_SHAPES.len()),
        ("reflection/spellings", r::SPELLINGS.len()),
    ];
    assert_eq!(TABLES.len(), expected.len());
    let mut sum = 0;
    for (input, (path, count)) in TABLES.iter().zip(expected) {
        assert_eq!(input.path, format!("data/{path}.tsv"));
        assert_eq!(input.sha256, compiler::digest::hex(input.source.as_bytes()));
        assert_eq!(input.row_count, count);
        assert_eq!(input.rows().count(), count);
        assert!(input.rows().all(|r| r.count() == input.header.len()));
        assert!(
            input
                .source
                .lines()
                .any(|s| s.strip_prefix("# ") == Some(&input.header.join("\t")))
        );
        sum += count;
    }
    assert_eq!(sum, 9439);
    assert_eq!(
        r::instance_value(3019321445).unwrap().child_type,
        Some("TSubclassOf<UPlayspace> ")
    );
}
