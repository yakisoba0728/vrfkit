#![forbid(unsafe_code)]

//! Physical signatures on the declaring class or RPC parameter group.

use vrf_data::{
    FieldType::{self, *},
    enums,
    overlay::{Origin, lookup_checksum, resolve},
    property_checksum,
    reflection::{Bindings, Kind},
};

const BOMB: &str = "/Game/GameModes/Bomb/BombGameState.BombGameState_C";
const PLAYER: &str = "/Game/GameModes/Bomb/BombPlayerState.BombPlayerState_C";
const SWIFT: &str = "/Game/GameModes/_Development/Swiftplay_EndOfRoundCredits/Swiftplay_EoRCredits_GameState.Swiftplay_EoRCredits_GameState_C";
const TEAM: &str = "/Script/ShooterGame.BaseTeamState";

fn scoped(group: &str, label: &str, slot: u32, crc: u32, ty: FieldType) {
    let hit = |g, n, c| resolve(g, n, Some(slot), c).entry;
    assert_eq!(
        hit(group, Some(label), Some(crc)),
        Some((ty, Origin::Scoped))
    );
    assert_eq!(hit(group, Some(label), Some(crc ^ 1)), None);
    assert_eq!(hit(group, Some(label), None), None);
    assert_eq!(hit(group, None, Some(crc)), None);
    assert_eq!(hit("Unrelated", Some(label), Some(crc)), None);
    assert_eq!(lookup_checksum(crc), None);
}

#[test]
fn round_properties_require_the_exact_owner_and_signature() {
    for g in [BOMB, SWIFT] {
        scoped(g, "bIsStoreEnabled", 64, 2088896265, Bool);
        scoped(g, "GameStateHUDConfig", 78, 1566030155, ObjectNetGuid);
    }
    scoped(BOMB, "LocalDisplayRemainingTime", 65, 1539086331, Float);
    scoped(TEAM, "Wins", 20, 1645329855, Int32);
    scoped(TEAM, "Points", 21, 438473869, Int32);
    assert_eq!(
        resolve(
            SWIFT,
            Some("LocalDisplayRemainingTime"),
            Some(65),
            Some(1539086331)
        )
        .entry,
        None
    );
    for (crc, kind) in [
        (1645329855, Kind::I32),
        (438473869, Kind::I32),
        (2088896265, Kind::Flag),
        (1539086331, Kind::F32),
        (2260609057, Kind::Code(8)),
    ] {
        let mut declarations = Bindings::Properties.by_checksum(crc);
        assert_ne!(declarations.len(), 0);
        assert!(declarations.all(|d| d.kind() == Some(kind)));
    }
    for (field, spelling, crc) in [
        (
            "GameStateHUDConfig",
            "TSubclassOf<UGameStateHUDConfig> ",
            1566030155,
        ),
        ("NewPlayspace", "TSubclassOf<UPlayspace> ", 2470654279),
    ] {
        assert_eq!(property_checksum(field, spelling, 0), Some(crc), "{field}");
    }
}

#[test]
fn rpc_codes_are_bound_to_parameter_groups_and_enum_signatures() {
    let window = "/Game/Interactable/WindowShield.WindowShield_C:PlayDoorSounds";
    for (g, label, slot, crc) in [
        (
            "/Game/GameModes/Bomb/PlantedBomb.PlantedBomb_C:MulticastBeep",
            "BombTickState",
            0,
            1266963872,
        ),
        (
            "/Script/ShooterGame.ShooterGameState:MulticastEndRound",
            "Type",
            1,
            3239582843,
        ),
        (window, "New State", 0, 330103867),
        (window, "Old State", 1, 1474932876),
    ] {
        scoped(g, label, slot, crc, SerializedInt { max: 8 });
        let signature = enums::signature(crc).unwrap();
        assert!(signature.verifies(label));
        assert_eq!(signature.width, 3);
    }
    scoped(window, "isMoveTo", 2, 323528737, Bool);
    scoped(
        "/Script/ShooterGame.ShooterGameState:MulticastEnterPlayspace",
        "NewPlayspace",
        1,
        2470654279,
        ObjectNetGuid,
    );
}

#[test]
fn legacy_player_byte_does_not_override_other_b_declarations() {
    scoped(PLAYER, "B", 59, 2260609057, SerializedInt { max: 256 });
    for slot in [None, Some(58), Some(60)] {
        assert_eq!(
            resolve(PLAYER, Some("B"), slot, Some(2260609057)).entry,
            None
        );
    }
    let swift = SWIFT.replace("GameState", "PlayerState");
    assert_eq!(
        resolve(&swift, Some("B"), Some(59), Some(2260609057)).entry,
        None
    );
    assert_eq!(
        resolve(PLAYER, Some("B"), Some(59), Some(943211507)).field_type(),
        Some(UInt32)
    );
    assert_eq!(
        resolve(PLAYER, Some("B"), Some(59), Some(379198054)).field_type(),
        Some(Byte)
    );
}
