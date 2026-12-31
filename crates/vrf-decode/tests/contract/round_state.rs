#![forbid(unsafe_code)]

use super::support::{RELEASE, registry, row};
use vrf_base::Cursor;
use vrf_decode::{
    DecodedValue::{self, Bool, F64, I64},
    OVERLAY_TABLE, Scope, decode_field,
    notifications::Notification,
    reflection::{Decoder, DoorSounds},
};
use vrf_records::FieldValue;
use vrf_testkit::{
    BitWrite,
    replication::{array, dense, guid, layout, uint},
    schema::{Group, Snapshot},
};

const BOMB: &str = "/Game/GameModes/Bomb/BombGameState.BombGameState_C";
const CACHE: &str = "/Game/GameModes/Bomb/BombGameState.BombGameState_C_ClassNetCache";
const END: &str = "/Script/ShooterGame.ShooterGameState:MulticastEndRound";
const TEAM: &str = "/Script/ShooterGame.BaseTeamState";
const WINDOW: &str = "/Game/Interactable/WindowShield.WindowShield_C:PlayDoorSounds";

fn check(key: (&str, &str, u32, u32), bytes: &[u8], bits: u32, expected: DecodedValue) {
    let (group, field, slot, crc) = key;
    let decision = OVERLAY_TABLE.resolve(group, Some(field), Some(slot), Some(crc));
    let ty = decision.field_type().unwrap();
    assert_eq!(decode_field(ty, bytes, bits).unwrap(), expected);
    assert!(decode_field(ty, bytes, bits - 1).is_err());
    let mut extra = bytes.to_vec();
    extra.push(0);
    assert!(decode_field(ty, &extra, bits + 1).is_err());
}

#[test]
fn round_scalar_widths_are_exact_and_references_use_packed_integers() {
    for (slot, label, crc) in [(20, "Wins", 1645329855), (21, "Points", 438473869)] {
        check((TEAM, label, slot, crc), &13_i32.to_le_bytes(), 32, I64(13));
    }
    for value in [30_f32, 45., 100., 145.] {
        check(
            (BOMB, "LocalDisplayRemainingTime", 66, 1539086331),
            &value.to_le_bytes(),
            32,
            F64(value.into()),
        );
    }
    for key in [
        (BOMB, "bIsStoreEnabled", 76, 2088896265),
        (WINDOW, "isMoveTo", 2, 323528737),
    ] {
        for flag in [false, true] {
            check(key, &[u8::from(flag)], 1, Bool(flag));
        }
    }
    for key in [
        (BOMB, "GameStateHUDConfig", 79, 1566030155),
        (
            "/Script/ShooterGame.ShooterGameState:MulticastEnterPlayspace",
            "NewPlayspace",
            1,
            2470654279,
        ),
    ] {
        check(key, &[26], 8, I64(13));
        check(key, &[3, 4], 16, I64(257));
    }
    let player = "/Game/GameModes/Bomb/BombPlayerState.BombPlayerState_C";
    check((player, "B", 59, 2260609057), &[0], 8, I64(0));
    assert!(
        !OVERLAY_TABLE
            .resolve(player, Some("B"), Some(60), Some(2260609057))
            .is_typed()
    );
}

#[test]
fn three_bit_codes_keep_omitted_beeps_distinct() {
    let group = "/Game/GameModes/Bomb/PlantedBomb.PlantedBomb_C:MulticastBeep";
    for k in 1..=4 {
        check(
            (group, "BombTickState", 0, 1266963872),
            &[k],
            3,
            I64(k.into()),
        );
    }
    for key in [
        (WINDOW, "New State", 0, 330103867),
        (WINDOW, "Old State", 1, 1474932876),
        (END, "Type", 1, 3239582843),
    ] {
        check(key, &[2], 3, I64(2));
    }
    let (raw, bits) = layout(&[]).finish();
    assert_eq!(bits, 9);
    let payload = Cursor::with_bit_len(&raw, bits.into()).unwrap();
    assert_eq!(
        Notification::MulticastBeep.decode_rpc(payload).unwrap(),
        None
    );
}

#[test]
fn sparse_roster_edits_preserve_null_writes_and_indices() {
    let tables = registry(Snapshot {
        groups: vec![
            Group::new(1, TEAM, 27)
                .field(14, "TeamPlayerStates", 980191012)
                .field(15, "TeamPlayerStates", 3871860030),
        ],
        ..Snapshot::default()
    });
    let delta = array(10, &[(1, vec![(15, guid(300))]), (5, vec![(15, guid(0))])]);
    let field = row(TEAM, 14, "TeamPlayerStates", 980191012, &delta);
    let update = Decoder::for_branch(RELEASE)
        .unwrap()
        .array(tables.packet_schema(), &field, Scope::Main)
        .unwrap()
        .unwrap();
    assert_eq!(
        update.team_player_states().unwrap().collect::<Vec<_>>(),
        [(1, Some(300)), (5, Some(0))]
    );
    assert!(update.teams_on_match_point().is_none());
    assert!(update.auth_playspaces().is_none());
}

#[test]
fn auth_playspaces_are_class_references_in_both_streams() {
    let component = "/Script/ShooterGame.PlayspaceComponent";
    let group = Group::new(1, component, 6)
        .field(2, "AuthPlayspaces", 3019321445)
        .field(3, "AuthPlayspaces", 2423962200);
    let tables = registry(Snapshot {
        groups: vec![group],
        ..Snapshot::default()
    });
    let decoder = Decoder::for_branch(RELEASE).unwrap();
    for (class, width) in [(13, 56), (257, 64)] {
        let edits = array(1, &[(0, vec![(3, guid(class))])]);
        assert_eq!(edits.len(), width);
        let mut field = row(component, 2, "AuthPlayspaces", 3019321445, &edits);
        field.object_net_guid = Some(68);
        for scope in Scope::ALL {
            let update = decoder
                .array(tables.packet_schema(), &field, scope)
                .unwrap()
                .unwrap();
            assert_eq!(
                update.auth_playspaces().unwrap().next(),
                Some((0, Some(class)))
            );
            assert!(update.team_player_states().is_none());
        }
    }
}

#[test]
fn round_banner_and_team_numbers_are_independently_optional() {
    for (branch, code, round, numbers) in [
        ("++Ares-Core+release-13.02", None, 1, &[][..]),
        (RELEASE, Some(0), 1, &[]),
        (RELEASE, Some(1), 11, &[]),
        (RELEASE, Some(2), 12, &[2]),
        (RELEASE, Some(3), 24, &[2, 1]),
        (RELEASE, Some(4), 25, &[2, 1]),
        (RELEASE, Some(5), 24, &[2, 1]),
    ] {
        let mut group = Group::new(2, END, if code.is_some() { 6 } else { 2 }).field(
            0,
            "NewRoundNumber",
            4009389030,
        );
        let mut fields = vec![(0, uint(round, 32))];
        let mut rows = vec![row(
            CACHE,
            14,
            "MulticastEndRound.NewRoundNumber",
            4009389030,
            &fields[0].1,
        )];
        if let Some(k) = code {
            group = group.field(1, "Type", 3239582843);
            let bits = uint(k, 3);
            let mut field = row(CACHE, 14, "MulticastEndRound.Type", 3239582843, &bits);
            field.value = FieldValue::I64(k as i64);
            rows.push(field);
            fields.push((1, bits));
            if !numbers.is_empty() {
                group = group.field(2, "TeamsOnMatchPoint", 3749552011).field(
                    3,
                    "TeamsOnMatchPoint",
                    3383395063,
                );
                // Overtime can carry both teams even with a one-round lead.
                let members: Vec<_> = numbers.iter().map(|&n| vec![(3, uint(n, 32))]).collect();
                let edits = dense(&members);
                assert_eq!(edits.len(), 16 + 64 * numbers.len());
                rows.push(row(
                    CACHE,
                    14,
                    "MulticastEndRound.TeamsOnMatchPoint",
                    3749552011,
                    &edits,
                ));
                fields.push((2, edits));
            }
        }
        let tables = registry(Snapshot {
            groups: vec![
                Group::new(1, CACHE, 36).field(14, "MulticastEndRound", 838897005),
                group,
            ],
            ..Snapshot::default()
        });
        let (wire, bits) = layout(&fields).finish();
        let call = Decoder::for_branch(branch)
            .unwrap()
            .method_call(tables.packet_schema(), Scope::Main, &rows, &wire, bits)
            .unwrap();
        let end = call.end_round().unwrap();
        assert_eq!(end.new_round_number, round as i32);
        assert_eq!(end.banner_type, code.map(|k| k as u8));
        assert!(call.play_door_sounds().is_none());
        assert_eq!(end.teams_on_match_point.is_some(), !numbers.is_empty());
        if let Some(teams) = end.teams_on_match_point {
            let writes = teams.teams_on_match_point().unwrap();
            assert_eq!(writes.len(), numbers.len());
            for ((index, value), (i, &num)) in writes.zip(numbers.iter().enumerate()) {
                assert_eq!((index, value), (i as u32, Some(num as i32)));
            }
            assert!(teams.team_player_states().is_none());
        }
    }
}

#[test]
fn checkpoint_match_point_uses_the_property_member() {
    let group = Group::new(1, BOMB, 142)
        .field(99, "TeamsOnMatchPoint", 2574452279)
        .field(100, "TeamsOnMatchPoint", 872622565);
    let tables = registry(Snapshot {
        groups: vec![group],
        ..Snapshot::default()
    });
    let edits = array(1, &[(0, vec![(100, uint(1, 32))])]);
    let field = row(BOMB, 99, "TeamsOnMatchPoint", 2574452279, &edits);
    let update = Decoder::for_branch(RELEASE)
        .unwrap()
        .array(tables.packet_schema(), &field, Scope::Checkpoint)
        .unwrap()
        .unwrap();
    assert_eq!(
        update.teams_on_match_point().unwrap().next(),
        Some((0, Some(1)))
    );
}

#[test]
fn window_call_retains_omitted_states() {
    let cache = "/Game/Interactable/WindowShield.WindowShield_C_ClassNetCache";
    let tables = registry(Snapshot {
        groups: vec![
            Group::new(1, cache, 5).field(3, "PlayDoorSounds", 992499355),
            Group::new(2, WINDOW, 4)
                .field(0, "New State", 330103867)
                .field(2, "isMoveTo", 323528737),
        ],
        ..Snapshot::default()
    });
    let mut new = row(cache, 3, "PlayDoorSounds.New State", 330103867, &uint(2, 3));
    new.value = FieldValue::I64(2);
    let mut field = row(cache, 3, "PlayDoorSounds.isMoveTo", 323528737, &vec![true]);
    field.value = FieldValue::Bool(true);
    let (raw, n) = layout(&[(0, uint(2, 3)), (2, vec![true])]).finish();
    let call = Decoder::for_branch(RELEASE)
        .unwrap()
        .method_call(tables.packet_schema(), Scope::Main, &[new, field], &raw, n)
        .unwrap();
    assert_eq!(
        call.play_door_sounds(),
        Some(DoorSounds {
            new_state: Some(2),
            old_state: None,
            is_move_to: Some(true)
        })
    );
    assert!(call.end_round().is_none());
}

#[test]
fn count_only_pass_checks_projections_and_preserves_base_coverage() {
    use vrf_decode::{OverlayStats, apply_overlay_resolved, validate_overlay_resolved};

    let mut validation = OverlayStats::default();
    let mut output = OverlayStats::default();
    for (group, field, slot, crc, byte, bits) in [
        (END, "Type", 1, 3239582843, 2, 3),
        (
            "/Script/ShooterGame.ShooterGameState:MulticastEnterPlayspace",
            "NewPlayspace",
            1,
            2470654279,
            26,
            8,
        ),
    ] {
        let choice = OVERLAY_TABLE.resolve(group, Some(field), Some(slot), Some(crc));
        let checked = |n, stats: &mut OverlayStats| {
            validate_overlay_resolved(choice, group, Some(field), Cursor::new(&[byte]), n, stats);
        };
        checked(bits, &mut validation);
        let value =
            apply_overlay_resolved(choice, group, Some(field), Some(&[byte]), bits, &mut output);
        assert!(matches!(value, Some(FieldValue::I64(_))));
        checked(bits - 1, &mut validation);
        let failed = apply_overlay_resolved(
            choice,
            group,
            Some(field),
            Some(&[byte]),
            bits - 1,
            &mut output,
        );
        assert_eq!(failed, Some(FieldValue::None));
    }
    assert_eq!(
        (
            validation.not_in_table,
            validation.raw_or_skip,
            validation.decoded_ok
        ),
        (1, 1, 0)
    );
    assert_eq!(
        (output.not_in_table, output.raw_or_skip, output.decoded_ok),
        (0, 0, 2)
    );
    assert_eq!(validation.decoded_err, 2);
    assert_eq!(validation.error_report, output.error_report);
}

#[test]
fn beep_capture_accepts_only_a_consistent_optional_projection() {
    use super::{calls::invoke, support::Plan};
    use vrf_decode::{Route, Value};

    let plan = Plan::new(Route::BombBeep);
    let ticks = uint(3, 3);
    let mut row = plan.arg(0, &ticks);
    let payload = layout(&[(0, ticks)]);
    let capture = |field| invoke(&plan, &[field], &payload, None);
    assert_eq!(capture(row.clone()), Ok(Value::BombBeep(Some(3))));
    row.value = FieldValue::I64(3);
    assert_eq!(capture(row.clone()), Ok(Value::BombBeep(Some(3))));
    let mut component = row.clone();
    component.object_net_guid = Some(72);
    assert!(capture(component).is_err());
    let mut invalid_actor = row.clone();
    invalid_actor.actor_net_guid = 1;
    assert!(capture(invalid_actor).is_err());
    row.value = FieldValue::I64(2);
    assert!(capture(row.clone()).is_err());
    row.value = FieldValue::Bool(true);
    assert!(capture(row).is_err());

    let omitted = layout(&[]);
    let mut marker = plan.field(&omitted);
    marker.compatible_checksum = None;
    marker.value = FieldValue::I64(0);
    assert!(invoke(&plan, &[marker], &omitted, None).is_err());
}
