#![forbid(unsafe_code)]

use vrf_data::{
    BuildId, Scope, enums, property_checksum,
    reflection::{Kind, PROPERTIES},
};

#[test]
fn table_codes_match_their_cpp_signatures_and_declared_widths() {
    let mut verified = 0;
    for binding in PROPERTIES.iter().filter(|b| {
        matches!(
            b.name,
            "241"
                | "AuthCurrentState"
                | "CurrentState"
                | "EquipSpeed"
                | "EquipSpeedOverride"
                | "InitialRole"
                | "MulticastReceivePlayerTemporaryDeathEvent_Base.RegionalDamage"
                | "MulticastReceivePlayerTemporaryDeathEvent_Point.RegionalDamage"
                | "NewGamePhase"
                | "SpeedUnit"
                | "TargetSlot"
                | "TeamRole"
                | "TraceChannel"
                | "UpdateNavLinks.NewState"
                | "UpdateNavLinks.OldState"
        )
    }) {
        let signature = enums::signature(binding.compatible_checksum).unwrap();
        assert!(!signature.nested);
        assert!(signature.verifies(binding.field_name()));
        assert_eq!(binding.kind(), Some(Kind::Code(signature.width)));
        verified += 1;
    }
    assert_eq!(verified, 27);
}

#[test]
fn numeric_property_moves_with_the_team_component_layout() {
    let bindings = PROPERTIES
        .iter()
        .filter(|b| b.compatible_checksum == 965928656);
    for build in BuildId::ALL {
        for scope in Scope::ALL {
            let mut active = bindings
                .clone()
                .filter(|b| b.coverage.contains(build, scope));
            let field = active.next().unwrap();
            assert!(active.next().is_none());
            assert_eq!(field.receiver, "/Script/ShooterGame.BombTeamComponent");
            assert_eq!(field.name, "241");
            assert!(field.component);
            let old = matches!(build.version(), "12.10" | "12.11");
            assert_eq!(
                (field.handle, field.slots),
                if old { (3, 5) } else { (2, 4) }
            );
        }
    }
}

#[test]
fn timer_double_checksums_and_stream_scope_are_independent_of_width() {
    let mut seen = Vec::new();
    for b in PROPERTIES
        .iter()
        .filter(|b| b.name.starts_with("MultiCastStartTimer."))
    {
        let arg = b.argument.unwrap();
        assert_eq!((b.handle, b.slots, arg.slots), (1, 2, 3));
        assert_eq!(arg.function_checksum, 2854659980);
        assert_eq!(b.kind(), Some(Kind::F64));
        assert_eq!(
            property_checksum(b.field_name(), "double", 0),
            Some(b.compatible_checksum)
        );
        for build in BuildId::ALL {
            assert!(!b.coverage.contains(build, Scope::Checkpoint));
            assert_eq!(
                b.coverage.contains(build, Scope::Main),
                matches!(build.version(), "12.04" | "12.05" | "13.02")
            );
        }
        seen.push((arg.handle, b.field_name()));
    }
    assert_eq!(seen, [(0, "NewRefeshTime"), (1, "TotalRefreshTime")]);
}
