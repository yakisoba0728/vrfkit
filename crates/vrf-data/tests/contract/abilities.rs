#![forbid(unsafe_code)]

use super::streams;
use vrf_data::{
    FieldType::{self, *},
    Scope, aliases, enum_checksum,
    overlay::{Origin, SCOPED, resolve},
    property_checksum,
    reflection::{InstanceSource, Kind, Layout},
};

fn scoped(name: &str, crc: Option<u32>, ty: FieldType, owners: &[&str]) {
    let crc = crc.unwrap();
    let rows: Vec<_> = SCOPED
        .iter()
        .filter(|r| r.field_name == name && r.compatible_checksum == crc)
        .collect();
    assert_eq!(rows.len(), owners.len());
    for suffix in owners {
        let row = rows
            .iter()
            .find(|r| r.group_path.ends_with(suffix))
            .unwrap();
        let group = row.group_path;
        assert_eq!(
            resolve(group, Some(name), None, Some(crc)).entry,
            Some((ty, Origin::RecordProjection))
        );
        for wrong in [None, Some(crc ^ 1)] {
            assert_eq!(resolve(group, Some(name), None, wrong).entry, None);
        }
        assert_eq!(resolve("Other", Some(name), None, Some(crc)).entry, None);
        assert_eq!(resolve(group, Some("Other"), None, Some(crc)).entry, None);
    }
}

#[test]
fn ability_overlays_are_scoped_to_the_parameter_owner_and_wire_type() {
    for (name, property, cpp, bits, owners) in [
        (
            "StopEffectType",
            "StopEffectType",
            "EStopEffectType",
            2,
            &[".EffectManagerComponent:MulticastStopContinuousEffect"][..],
        ),
        (
            "CommActionEnum",
            "CommActionEnum",
            "TEnumAsByte<NonVerbalCommTypesEnum>",
            7,
            &[".BasePlayerCharacter_C:UpdateHalosEvent"],
        ),
        (
            "NewState",
            "NewState",
            "ETrapState",
            3,
            &[".TrapComponent:MulticastTransitionToState"],
        ),
        (
            "200",
            "State",
            "TEnumAsByte<SmokeState>",
            3,
            &[
                ".GameObject_Mage_E_WorldSmoke_C",
                ".GameObject_Smonk_NewSmoke_C",
                ".GameObject_Smonk_NewSmoke_PDS_C",
                ".Zone_Wraith_4_Smoke_C",
            ],
        ),
    ] {
        scoped(
            name,
            enum_checksum(property, cpp, 0, bits),
            SerializedInt { max: 1 << bits },
            owners,
        );
    }
    for (name, cpp, ty, owner) in [
        (
            "NewDuration",
            "float",
            Float,
            ".SyncedTimerComponent:MulticastSetTimerDuration",
        ),
        (
            "Subequippable",
            "AAresEquippable*",
            ObjectNetGuid,
            ".AbilitySubequippableComponent",
        ),
        (
            "DistanceRemaining",
            "double",
            Double,
            ".GameObject_Cashew_E_MapMissileMarker_C:Trigger Zone Warning",
        ),
        (
            "NewLocation",
            "FVector",
            VectorDouble,
            ".GameObject_Segment_C:Reset Segment",
        ),
    ] {
        scoped(name, property_checksum(name, cpp, 0), ty, &[owner]);
    }
    let parent = property_checksum("ValveSetTransform", "FTransform", 0).unwrap();
    scoped(
        "249",
        property_checksum("Rotation", "FQuat", parent),
        VectorDouble,
        &[
            ".GameObject_Pandemic_E_SmokeScreenManager_C:MulticastAddSmokeScreenPoint",
            ".GameObject_Phoenix_Q_FlameWallManager_Production_C:MulticastAddSmokeScreenPoint",
        ],
    );
}

#[test]
fn anonymous_ability_bindings_preserve_the_alias_and_actor_boundaries() {
    for (name, h, kind, widths, slots) in [
        (
            "Comp_Equippable_Subequippable",
            2,
            Kind::NetGuid,
            &[8, 16, 24][..],
            4,
        ),
        ("Usable_FakeRift", 1, Kind::Flag, &[1], 9),
    ] {
        let alias = aliases::lookup(name, h).unwrap();
        let d = alias.declaration;
        assert_eq!(resolve(name, None, Some(h), None).entry, None);
        for c in streams() {
            let bindings: Vec<_> = c.instance_bindings(name, h).collect();
            assert_eq!(!bindings.is_empty(), c.admits(alias.coverage));
            for b in bindings {
                assert_eq!(b.group.instance.source, InstanceSource::Component);
                assert_eq!((b.group.support, b.group.slots), (d.group(), slots));
                assert_eq!(
                    (b.value.name, b.value.compatible_checksum),
                    (d.name(), d.crc())
                );
                assert_eq!(b.value.layout, Layout::Scalar(kind));
                assert_eq!(b.value.widths, widths);
                if name == "Usable_FakeRift" {
                    assert_eq!(c.scope, Scope::Main);
                } else if b.group.instance.context.contains("/Ability_X/") {
                    assert!(matches!(c.build.version(), "13.02" | "13.04"));
                }
            }
            assert!(c.instance_bindings("Usable_FakeRift", 2).next().is_none());
        }
    }
}
