//! Independent wire fixtures and optional-projection failure contracts.

#![forbid(unsafe_code)]

mod common;

use common::*;
use smallvec::smallvec;
use vrf_container::parse_event_chunk;
use vrfkit::gameplay::{
    ActorReference, ActorReferenceStatus, DamageKind, GameplayError, GameplayEvidence,
    GameplayKind, GameplaySource, RoundPhase, damage_events, kill_events, native_event,
    round_info_events, round_phase_event, round_result_events, team_economy_events,
};
use vrfkit::{EventChunk, FieldRecord, FieldValue, ReadError, ReplayEvent, ReplayReader};

fn payload(tag: u32, words: &[u32], name: &str, seconds: f32, wide: bool) -> Vec<u8> {
    let mut bytes = tag.to_le_bytes().to_vec();
    for word in words {
        bytes.extend(word.to_le_bytes());
    }
    if wide {
        let units: Vec<u16> = name.encode_utf16().chain([0]).collect();
        bytes.extend((-(units.len() as i32)).to_le_bytes());
        for unit in units {
            bytes.extend(unit.to_le_bytes());
        }
    } else {
        bytes.extend((name.len() as i32 + 1).to_le_bytes());
        bytes.extend(name.as_bytes());
        bytes.push(0);
    }
    bytes.extend(seconds.to_le_bytes());
    bytes
}

/// An Event chunk body around `bytes`; `EventChunk` is non-exhaustive, so a
/// fixture comes from the container parser like a reader's would.
fn event_body(group: &str, bytes: &[u8]) -> Vec<u8> {
    let mut body = Vec::new();
    add_fstring(&mut body, "synthetic-native-event");
    add_fstring(&mut body, group);
    add_fstring(&mut body, "wire-metadata");
    add_u32(&mut body, 1250);
    add_u32(&mut body, 1260);
    add_i32(&mut body, bytes.len() as i32);
    body.extend(bytes);
    body
}

fn event(body: &[u8]) -> EventChunk<'_> {
    let raw = parse_event_chunk(body).unwrap();
    assert_eq!(raw.trailing_bytes, 0);
    raw
}

fn phase_field() -> FieldRecord {
    FieldRecord {
        time_ms: 1200,
        packet_id: 17,
        channel_index: 11,
        actor_net_guid: 7,
        object_net_guid: None,
        group_path: "/Game/GameModes/Bomb/BombGameState.BombGameState_C_ClassNetCache".into(),
        handle: 1,
        field_name: Some("MulticastSetPhase.NewPhase".into()),
        compatible_checksum: Some(3_954_716_686),
        bit_count: 8,
        raw_bits: Some(smallvec![3]),
        value: FieldValue::I64(3),
    }
}

#[test]
fn five_native_groups_preserve_values_and_borrowed_provenance() {
    let cases = [
        (
            "roundStarted",
            2,
            vec![17],
            "RoundStart",
            GameplayKind::RoundStarted { round_number: 17 },
        ),
        (
            "characterDeath",
            8,
            vec![0, 91],
            "CharacterDeath",
            GameplayKind::CharacterDeath {
                killer: ActorReference { net_guid: 0 },
                victim: ActorReference { net_guid: 91 },
            },
        ),
        (
            "spikePlanted",
            4,
            vec![],
            "SpikePlanted",
            GameplayKind::SpikePlanted,
        ),
        (
            "spikeDefused",
            5,
            vec![],
            "SpikeDefused",
            GameplayKind::SpikeDefused,
        ),
        (
            "spikeExploded",
            6,
            vec![],
            "SpikeExploded",
            GameplayKind::SpikeExploded,
        ),
    ];
    for (group, tag, words, name, expected) in cases {
        for wide in [false, true] {
            let bytes = payload(
                tag,
                &words,
                &format!("EReplayEventGroup::{name}"),
                1.25,
                wide,
            );
            let body = event_body(group, &bytes);
            let raw = event(&body);
            let projected = native_event(&raw).unwrap().unwrap();
            assert_eq!(projected.kind, expected);
            assert_eq!(projected.time_ms(), 1250);
            assert_eq!(
                projected.evidence(),
                GameplayEvidence::ValidatedNativePayload
            );
            let GameplaySource::NativeContainer(source) = projected.source else {
                panic!()
            };
            assert_eq!(source.time2_ms, 1260);
            assert_eq!(source.payload_seconds.to_bits(), 1.25_f32.to_bits());
            assert_eq!(
                (source.id, source.group, source.metadata),
                (raw.id.as_str(), raw.group.as_str(), raw.metadata.as_str())
            );
            assert_eq!(source.raw_payload.as_ptr(), raw.payload.as_ptr());
            assert_eq!(source.raw_payload, bytes);
        }
    }
}

#[test]
fn native_actor_references_never_claim_resolved_players() {
    assert_eq!(
        ActorReference { net_guid: 0 }.status(),
        ActorReferenceStatus::Null
    );
    assert_eq!(
        ActorReference { net_guid: 1 }.status(),
        ActorReferenceStatus::Unresolved
    );
    assert_eq!(
        ActorReference { net_guid: u32::MAX }.status(),
        ActorReferenceStatus::Unresolved
    );
}

#[test]
fn unsupported_native_groups_stay_uninterpreted() {
    for group in [
        "futureGroup",
        "characterUltimateUsed",
        "switchTeams",
        "RoundStarted",
    ] {
        let body = event_body(group, &[0xff]);
        assert!(native_event(&event(&body)).unwrap().is_none());
    }
}

#[test]
fn native_shape_mutations_fail_without_losing_raw_payload() {
    let original = payload(
        8,
        &[13, 27],
        "EReplayEventGroup::CharacterDeath",
        1.25,
        false,
    );
    for end in 0..original.len() {
        let truncated = &original[..end];
        let body = event_body("characterDeath", truncated);
        let raw = event(&body);
        assert_eq!(
            native_event(&raw).unwrap_err(),
            GameplayError::PayloadLayout
        );
        assert_eq!(raw.payload, truncated);
    }
    let mut bad_tag = original.clone();
    bad_tag[0] = 2;
    let mut bad_name = original.clone();
    bad_name[16] = b'X';
    let mut bad_arity = original.clone();
    bad_arity.splice(12..12, [0, 0, 0, 0]);
    let mut extra = original.clone();
    extra.push(0);
    let mut unterminated = original.clone();
    let terminator = unterminated.len() - 5;
    unterminated.remove(terminator);
    let length = i32::from_le_bytes(unterminated[12..16].try_into().unwrap()) - 1;
    unterminated[12..16].copy_from_slice(&length.to_le_bytes());
    for bytes in [bad_tag, bad_name, bad_arity, extra, unterminated] {
        let body = event_body("characterDeath", &bytes);
        let raw = event(&body);
        assert_eq!(
            native_event(&raw).unwrap_err(),
            GameplayError::PayloadLayout
        );
        assert_eq!(raw.payload, bytes);
    }
}

#[test]
fn native_declarations_and_time_are_checked_separately() {
    let bytes = payload(2, &[4], "EReplayEventGroup::RoundStart", 1.25, false);
    let body = event_body("roundStarted", &bytes);
    for size in [-1, bytes.len() as i32 - 1, bytes.len() as i32 + 1] {
        let mut raw = event(&body);
        raw.size_in_bytes = size;
        assert_eq!(native_event(&raw).unwrap_err(), GameplayError::PayloadSize);
    }
    let mut raw = event(&body);
    raw.trailing_bytes = 1;
    assert_eq!(
        native_event(&raw).unwrap_err(),
        GameplayError::TrailingBytes
    );
    for seconds in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 1.3, -1.25] {
        let bytes = payload(2, &[4], "EReplayEventGroup::RoundStart", seconds, false);
        assert_eq!(
            native_event(&event(&event_body("roundStarted", &bytes))).unwrap_err(),
            GameplayError::PayloadTime
        );
    }
}

#[test]
fn zero_and_quantized_native_time_remain_wire_values() {
    for (seconds, milliseconds) in [(0.0, 0), (1.2509, 1250)] {
        let bytes = payload(4, &[], "EReplayEventGroup::SpikePlanted", seconds, false);
        let body = event_body("spikePlanted", &bytes);
        let mut raw = event(&body);
        raw.time1 = milliseconds;
        let projected = native_event(&raw).unwrap().unwrap();
        assert_eq!(projected.time_ms(), milliseconds);
    }
}

#[test]
fn all_phase_bytes_round_trip_without_inventing_transitions() {
    for (byte, expected) in [
        (2, RoundPhase::Reset),
        (3, RoundPhase::RoundStart),
        (4, RoundPhase::BuyPhaseEnd),
        (5, RoundPhase::UnnamedPostRound),
        (6, RoundPhase::SideSwitch),
    ] {
        let mut field = phase_field();
        field.value = FieldValue::I64(i64::from(byte));
        field.raw_bits = Some(smallvec![byte]);
        assert_eq!(
            round_phase_event(&field).unwrap().unwrap().kind,
            GameplayKind::RoundPhaseObserved(expected)
        );
    }
    for byte in 0..=255_u8 {
        let mut field = phase_field();
        field.value = FieldValue::I64(i64::from(byte));
        field.raw_bits = Some(smallvec![byte]);
        let projected = round_phase_event(&field).unwrap().unwrap();
        assert_eq!(
            projected.evidence(),
            GameplayEvidence::ValidatedReplicationValue
        );
        assert_eq!(projected.time_ms(), 1200);
        let GameplayKind::RoundPhaseObserved(phase) = projected.kind else {
            panic!()
        };
        assert_eq!(phase.wire_value(), byte);
        if !(2..=6).contains(&byte) {
            assert_eq!(phase, RoundPhase::Unknown(byte));
        }
        let GameplaySource::MainField(source) = projected.source else {
            panic!()
        };
        assert!(std::ptr::eq(source, &field));
        assert_eq!(
            round_phase_event(&field).unwrap().unwrap().kind,
            projected.kind
        );
    }
}

#[test]
fn phase_schema_identity_is_not_inferred_from_field_name() {
    let original = phase_field();
    let mut cases = Vec::new();
    let mut changed = original.clone();
    changed.group_path = "/Game/Unrelated".into();
    cases.push(changed);
    let mut changed = original.clone();
    changed.object_net_guid = Some(0);
    cases.push(changed);
    let mut changed = original.clone();
    changed.compatible_checksum = None;
    cases.push(changed);
    let mut changed = original.clone();
    changed.compatible_checksum = Some(1);
    cases.push(changed);
    for field in cases {
        assert_eq!(
            round_phase_event(&field).unwrap_err(),
            GameplayError::PhaseIdentity
        );
    }
    let mut other = original;
    other.field_name = Some("CurrentPhase".into());
    assert!(round_phase_event(&other).unwrap().is_none());
    other.field_name = None;
    assert!(round_phase_event(&other).unwrap().is_none());
}

#[test]
fn phase_overlay_must_be_present_unique_and_in_byte_range() {
    for value in [None, Some(-1), Some(256), Some(i64::MAX)] {
        let mut field = phase_field();
        field.value = value.map_or(FieldValue::None, FieldValue::I64);
        assert_eq!(
            round_phase_event(&field).unwrap_err(),
            GameplayError::PhaseValue
        );
    }
    for column in 0..3 {
        let mut field = phase_field();
        match column {
            0 => field.value = FieldValue::F64(3.0),
            1 => field.value = FieldValue::Bool(true),
            _ => field.value = FieldValue::Str("3".into()),
        }
        assert_eq!(
            round_phase_event(&field).unwrap_err(),
            GameplayError::PhaseValue
        );
    }
}

#[test]
fn phase_raw_window_must_equal_the_overlay_exactly() {
    for bits in [0, 7, 9, u32::MAX] {
        let mut field = phase_field();
        field.bit_count = bits;
        assert_eq!(
            round_phase_event(&field).unwrap_err(),
            GameplayError::PhaseRawValue
        );
    }
    for raw in [
        None,
        Some(smallvec![]),
        Some(smallvec![4]),
        Some(smallvec![3, 0]),
    ] {
        let mut field = phase_field();
        field.raw_bits = raw;
        assert_eq!(
            round_phase_event(&field).unwrap_err(),
            GameplayError::PhaseRawValue
        );
    }
}

#[test]
fn swiftplay_phase_rows_use_the_same_measured_identity() {
    let mut field = phase_field();
    field.group_path = "/Game/GameModes/_Development/Swiftplay_EndOfRoundCredits/\
Swiftplay_EoRCredits_GameState.Swiftplay_EoRCredits_GameState_C_ClassNetCache"
        .into();
    field.value = FieldValue::I64(4);
    field.raw_bits = Some(smallvec![4]);
    let projected = round_phase_event(&field).unwrap().unwrap();
    assert_eq!(
        projected.kind,
        GameplayKind::RoundPhaseObserved(RoundPhase::BuyPhaseEnd)
    );
    let GameplaySource::MainField(source) = projected.source else {
        panic!()
    };
    assert!(std::ptr::eq(source, &field));
    let mut changed = field;
    changed.compatible_checksum = Some(1);
    assert_eq!(
        round_phase_event(&changed).unwrap_err(),
        GameplayError::PhaseIdentity
    );
}

fn native_chunk(group: &str, bytes: &[u8]) -> Vec<u8> {
    let mut body = Vec::new();
    add_fstring(&mut body, "synthetic-native-event");
    add_fstring(&mut body, group);
    add_fstring(&mut body, "");
    add_u32(&mut body, 1250);
    add_u32(&mut body, 1250);
    add_i32(&mut body, bytes.len() as i32);
    body.extend(bytes);
    chunk(3, &body)
}

#[test]
fn optional_projection_preserves_reader_order_and_checkpoint_scope() {
    let mut bytes = replay_preamble();
    bytes.extend(native_chunk(
        "roundStarted",
        &payload(2, &[7], "EReplayEventGroup::RoundStart", 1.25, false),
    ));
    bytes.extend(chunk(2, &[0xde, 0xad]));
    bytes.extend(native_chunk(
        "spikeDefused",
        &payload(5, &[], "EReplayEventGroup::SpikeDefused", 1.25, false),
    ));
    let mut kinds = Vec::new();
    let summary = ReplayReader::new()
        .read(&bytes, |event| {
            if let ReplayEvent::ContainerEvent(raw) = event {
                if let Some(projected) = native_event(&raw)? {
                    kinds.push(projected.kind);
                }
            }
            Ok::<(), GameplayError>(())
        })
        .unwrap();
    assert_eq!(
        kinds,
        [
            GameplayKind::RoundStarted { round_number: 7 },
            GameplayKind::SpikeDefused
        ]
    );
    assert_eq!(summary.event_chunks, 2);
    assert_eq!(summary.skipped_checkpoint_chunks, 1);
}

#[test]
fn supported_malformed_event_can_stop_consumer_without_changing_raw_reader() {
    let mut bytes = replay_preamble();
    bytes.extend(native_chunk("roundStarted", &[0xff]));
    bytes.extend(native_chunk("futureGroup", &[1, 2]));
    let mut raw_count = 0;
    let summary = ReplayReader::new()
        .read(&bytes, |event| {
            if matches!(event, ReplayEvent::ContainerEvent(_)) {
                raw_count += 1;
            }
            Ok::<(), GameplayError>(())
        })
        .unwrap();
    assert_eq!(summary.event_chunks, 2);
    assert_eq!(raw_count, 2);
    let mut seen = 0;
    let err = ReplayReader::new()
        .read(&bytes, |event| {
            if let ReplayEvent::ContainerEvent(raw) = event {
                seen += 1;
                native_event(&raw)?;
            }
            Ok::<(), GameplayError>(())
        })
        .unwrap_err();
    assert!(matches!(
        err,
        ReadError::Consumer(GameplayError::PayloadLayout)
    ));
    assert_eq!(seen, 1);
}

// ---- Typed projections of decoded records ----------------------------------
//
// Synthetic values exercise observed column shapes. A populated RoundInfos
// start balance models builds through 12.03. From 12.04 through 13.11 both
// start members were zero, including on exports with nonzero end balances.

const DAMAGE: &str = "/Script/ShooterGame.DamageableComponent_ClassNetCache";
const BOMB_STATE: &str = "/Game/GameModes/Bomb/BombGameState.BombGameState_C";
const KILLS: &str = "/Script/ShooterGame.PlayerMatchStatsComponent";
const OWNER_INFO: &str = "/Script/ShooterGame.OwnerExclusivePlayerInfo";

#[derive(Clone, Copy)]
struct Where {
    packet: u32,
    channel: u32,
    actor: u32,
    object: Option<u32>,
}

const DAMAGE_AT: Where = Where {
    packet: 18_883,
    channel: 99,
    actor: 1_148,
    object: Some(1_204),
};

fn row(at: Where, group: &str, name: &str, bits: u32, value: FieldValue) -> FieldRecord {
    FieldRecord {
        time_ms: 4_000 + at.packet,
        packet_id: at.packet,
        channel_index: at.channel,
        actor_net_guid: at.actor,
        object_net_guid: at.object,
        group_path: group.into(),
        handle: 0,
        field_name: Some(name.into()),
        compatible_checksum: None,
        bit_count: bits,
        raw_bits: None,
        value,
    }
}

fn int_row(at: Where, group: &str, name: &str, value: i64) -> FieldRecord {
    row(at, group, name, 8, FieldValue::I64(value))
}

fn text_row(at: Where, group: &str, name: &str, value: &str) -> FieldRecord {
    row(at, group, name, 0, FieldValue::Str(value.into()))
}

/// The leading members of a `MulticastNotifyDamage_Point` invocation.
fn damage_point(at: Where) -> Vec<FieldRecord> {
    let n = |member: &str| format!("MulticastNotifyDamage_Point.{member}");
    vec![
        row(at, DAMAGE, &n("DamageTaken"), 32, FieldValue::F64(30.0)),
        row(at, DAMAGE, &n("DamageDealt"), 32, FieldValue::F64(25.0)),
        row(
            at,
            DAMAGE,
            &n("bDamageKilledTarget"),
            1,
            FieldValue::Bool(false),
        ),
        row(
            at,
            DAMAGE,
            &n("bAliveAfterDamage"),
            1,
            FieldValue::Bool(true),
        ),
        int_row(at, DAMAGE, &n("EventInstigator"), 72),
        row(at, DAMAGE, &n("DamageCauser"), 16, FieldValue::I64(4_186)),
        row(at, DAMAGE, &n("EquippableUsed"), 16, FieldValue::I64(3_298)),
        row(at, DAMAGE, &n("LifeChangeEvents"), 338, FieldValue::None),
        row(
            at,
            DAMAGE,
            &n("LifeChangeEvents[0].ChangedComponent"),
            16,
            FieldValue::I64(1_224),
        ),
        row(
            at,
            DAMAGE,
            &n("LifeChangeEvents[0].LifeResult"),
            32,
            FieldValue::F64(0.0),
        ),
        row(
            at,
            DAMAGE,
            &n("LifeChangeEvents[0].bAliveAfterChange"),
            1,
            FieldValue::Bool(true),
        ),
        row(
            at,
            DAMAGE,
            &n("LifeChangeEvents[1].LifeResult"),
            32,
            FieldValue::F64(55.5),
        ),
        int_row(at, DAMAGE, &n("DamagerPlayerState"), 96),
        int_row(at, DAMAGE, &n("KillCreditPlayerState"), 0),
        int_row(at, DAMAGE, &n("Character"), 1_148),
        text_row(at, DAMAGE, &n("DamagedBone"), "L_Shoulder"),
        row(
            at,
            DAMAGE,
            &n("bIsWallPenetration"),
            1,
            FieldValue::Bool(false),
        ),
    ]
}

#[test]
fn damage_events_read_each_invocation_whole_and_keep_absence_visible() {
    let second = Where {
        packet: 22_715,
        ..DAMAGE_AT
    };
    let mut rows = damage_point(DAMAGE_AT);
    // An unrelated row between them, another group and an unread member.
    rows.push(int_row(DAMAGE_AT, BOMB_STATE, "Unrelated", 1));
    rows.push(row(
        second,
        DAMAGE,
        "MulticastNotifyDamage_Base.DamageTaken",
        32,
        FieldValue::F64(12.5),
    ));
    let found = damage_events(&rows);
    assert_eq!(found.refused, 0);
    assert_eq!(found.items.len(), 2);

    let point = &found.items[0];
    assert_eq!(point.kind, DamageKind::Point);
    assert_eq!(point.source.packet_id, 18_883);
    assert_eq!(point.source.object_net_guid, Some(1_204));
    assert_eq!(point.damage_taken, Some(30.0));
    assert_eq!(point.damage_dealt, Some(25.0));
    assert_eq!(point.killed_target, Some(false));
    assert_eq!(point.alive_after_damage, Some(true));
    assert_eq!(point.wall_penetration, Some(false));
    assert_eq!(point.damaged_bone.as_deref(), Some("L_Shoulder"));
    assert_eq!(
        point.event_instigator,
        Some(ActorReference { net_guid: 72 })
    );
    assert_eq!(
        point.kill_credit_player_state.map(|r| r.status()),
        Some(ActorReferenceStatus::Null)
    );
    assert_eq!(
        point.damager_player_state.map(|r| r.status()),
        Some(ActorReferenceStatus::Unresolved)
    );
    // One entry per index; members the wire omitted are None, not zero.
    assert_eq!(point.life_changes.len(), 2);
    assert_eq!(point.life_changes[0].life_result, Some(0.0));
    assert_eq!(point.life_changes[0].delta_life, None);
    assert_eq!(point.life_changes[1].index, 1);
    assert_eq!(point.life_changes[1].changed_component, None);
    assert_eq!(point.life_changes[1].life_result, Some(55.5));
    // Members never sent stay absent.
    assert_eq!(point.event_instigator_pawn, None);

    let base = &found.items[1];
    assert_eq!(base.kind, DamageKind::Base);
    assert_eq!(base.damage_taken, Some(12.5));
    assert_eq!(base.damage_dealt, None);
    assert_eq!(base.damaged_bone, None);
    assert!(base.life_changes.is_empty());
}

#[test]
fn a_repeated_member_or_a_changed_key_starts_a_new_damage_event() {
    // Two invocations in one packet: DamageTaken repeats.
    let mut rows = damage_point(DAMAGE_AT);
    rows.extend(damage_point(DAMAGE_AT));
    assert_eq!(damage_events(&rows).items.len(), 2);
    // The other members under one changed key are another event even without a
    // repeat.
    let (mut packet, mut channel, mut actor, mut object) =
        (DAMAGE_AT, DAMAGE_AT, DAMAGE_AT, DAMAGE_AT);
    packet.packet += 1;
    channel.channel += 1;
    actor.actor += 2;
    object.object = None;
    for (key, other) in [
        ("packet", packet),
        ("channel", channel),
        ("actor", actor),
        ("object", object),
    ] {
        let rows: Vec<_> = damage_point(DAMAGE_AT)
            .into_iter()
            .take(3)
            .chain(damage_point(other).into_iter().skip(3).take(3))
            .collect();
        let found = damage_events(&rows);
        assert_eq!(found.items.len(), 2, "{key}");
        let source = found.items[1].source;
        assert_eq!(
            (
                source.packet_id,
                source.channel_index,
                source.actor_net_guid,
                source.object_net_guid
            ),
            (other.packet, other.channel, other.actor, other.object),
            "{key}"
        );
    }
    assert_eq!(damage_events(&[]).items.len(), 0);
}

#[test]
fn damage_events_refuse_whole_frames_and_other_identities() {
    // A member of the wrong type refuses the frame and counts it.
    let mut rows = damage_point(DAMAGE_AT);
    rows[0].value = FieldValue::I64(30);
    let found = damage_events(&rows);
    assert_eq!((found.items.len(), found.refused), (0, 1));
    // A negative reference is not a GUID.
    let mut rows = damage_point(DAMAGE_AT);
    rows[4].value = FieldValue::I64(-1);
    assert_eq!(damage_events(&rows).refused, 1);
    // The same names under another group are not this RPC's.
    let rows: Vec<_> = damage_point(DAMAGE_AT)
        .into_iter()
        .map(|mut row| {
            row.group_path = "/Script/ShooterGame.SomethingElse".into();
            row
        })
        .collect();
    let found = damage_events(&rows);
    assert_eq!((found.items.len(), found.refused), (0, 0));
    // A name that merely starts like a prefix is not matched.
    let mut rows = damage_point(DAMAGE_AT);
    for row in &mut rows {
        row.field_name = row.field_name.as_deref().map(|name| {
            name.replace(
                "MulticastNotifyDamage_Point",
                "MulticastNotifyDamage_Pointer",
            )
            .into()
        });
    }
    assert_eq!(damage_events(&rows).items.len(), 0);
}

fn round_result_rows(at: Where) -> Vec<FieldRecord> {
    let mut rows = vec![row(at, BOMB_STATE, "RoundResults", 0, FieldValue::None)];
    for (round, winner, role, reason) in [
        (0, "Red", "attacker", "elimination"),
        (1, "Blue", "defender", "defuse"),
    ] {
        let p = |member: &str| format!("RoundResults[{round}].{member}");
        rows.extend([
            int_row(at, BOMB_STATE, &p("RoundNumber"), round),
            text_row(at, BOMB_STATE, &p("WinningTeam"), winner),
            text_row(at, BOMB_STATE, &p("WinningTeamRole"), role),
            text_row(at, BOMB_STATE, &p("RoundResult"), reason),
            int_row(at, BOMB_STATE, &p("WinningTeamMode"), 1),
            text_row(at, BOMB_STATE, &p("TeamResults[0].TeamName"), winner),
            int_row(at, BOMB_STATE, &p("TeamResults[0].TeamNumber"), 2),
            text_row(at, BOMB_STATE, &p("TeamResults[0].TeamRole"), role),
            int_row(at, BOMB_STATE, &p("TeamResults[0].TeamOutcome"), 1),
            text_row(at, BOMB_STATE, &p("TeamResults[1].TeamName"), "Other"),
        ]);
    }
    rows
}

#[test]
fn round_results_keep_each_element_and_its_team_entries() {
    let at = Where {
        packet: 26_601,
        channel: 43,
        actor: 268,
        object: None,
    };
    let rows = round_result_rows(at);
    let found = round_result_events(&rows);
    assert_eq!((found.items.len(), found.refused), (2, 0));
    let first = &found.items[0];
    assert_eq!(first.index, 0);
    assert_eq!(first.round_number, Some(0));
    assert_eq!(first.winning_team.as_deref(), Some("Red"));
    assert_eq!(first.winning_team_role.as_deref(), Some("attacker"));
    assert_eq!(first.result.as_deref(), Some("elimination"));
    assert_eq!(first.winning_team_mode, Some(1));
    assert_eq!(first.teams.len(), 2);
    assert_eq!(first.teams[0].team_number, Some(2));
    assert_eq!(first.teams[0].team_outcome, Some(1));
    // A team entry the wire sent partly: the rest is None.
    assert_eq!(first.teams[1].team_name.as_deref(), Some("Other"));
    assert_eq!(first.teams[1].team_number, None);
    assert_eq!(found.items[1].round_number, Some(1));
    assert_eq!(found.items[1].result.as_deref(), Some("defuse"));
    assert_eq!(first.source.object_net_guid, None);

    // A wrong-typed member refuses that element only.
    let mut rows = round_result_rows(at);
    rows[1].value = FieldValue::Str("zero".into());
    let found = round_result_events(&rows);
    assert_eq!((found.items.len(), found.refused), (1, 1));
    assert_eq!(found.items[0].index, 1);
    // Another group's `RoundResults` is not read.
    let rows: Vec<_> = round_result_rows(at)
        .into_iter()
        .map(|mut row| {
            row.group_path = KILLS.into();
            row
        })
        .collect();
    assert_eq!(round_result_events(&rows), Default::default());
}

#[test]
fn swiftplay_canonical_bomb_game_state_rows_are_matched() {
    let swiftplay = "/Game/GameModes/_Development/Swiftplay_EndOfRoundCredits/\
Swiftplay_EoRCredits_GameState.Swiftplay_EoRCredits_GameState_C";
    let at = Where {
        packet: 26_601,
        channel: 43,
        actor: 268,
        object: None,
    };
    let rows: Vec<_> = round_result_rows(at)
        .into_iter()
        .map(|mut row| {
            row.group_path = swiftplay.into();
            row
        })
        .collect();
    let found = round_result_events(&rows);
    assert_eq!(found.items.len(), 2);
    let first = &found.items[0];
    assert_eq!(first.round_number, Some(0));
    assert_eq!(first.winning_team.as_deref(), Some("Red"));
    assert_eq!(first.result.as_deref(), Some("elimination"));
    assert_eq!(first.teams[0].team_number, Some(2));
    assert_eq!(first.teams[1].team_name.as_deref(), Some("Other"));
    assert_eq!(found.items[1].round_number, Some(1));
    assert_eq!(found.items[1].result.as_deref(), Some("defuse"));
    let economy: Vec<_> = [
        ("TeamEconomy[0].Index", 0),
        ("TeamEconomy[0].LoadoutValue", 4_000),
        ("TeamEconomy[0].AverageLoadoutValue", 800),
    ]
    .into_iter()
    .map(|(name, value)| int_row(at, swiftplay, name, value))
    .collect();
    let found = team_economy_events(&economy);
    assert_eq!(found.items.len(), 1);
    assert_eq!(found.items[0].loadout_value, Some(4_000));
    assert_eq!(found.items[0].average_loadout_value, Some(800));
}

#[test]
fn a_parent_row_after_children_ends_the_invocation_even_with_disjoint_members() {
    let at = Where {
        packet: 28_377,
        channel: 21,
        actor: 150,
        object: None,
    };
    let rows = vec![
        int_row(at, OWNER_INFO, "RoundInfos[0].RoundNumber", 0),
        row(at, OWNER_INFO, "RoundInfos", 0, FieldValue::None),
        int_row(at, OWNER_INFO, "RoundInfos[0].StartOfRoundMoney", 800),
        row(at, OWNER_INFO, "RoundInfos", 0, FieldValue::None),
    ];
    let found = round_info_events(&rows);
    assert_eq!(found.items.len(), 2);
    assert_eq!(found.items[0].round_number, Some(0));
    assert_eq!(found.items[0].start_of_round_money, None);
    assert_eq!(found.items[1].start_of_round_money, Some(800));
    assert_eq!(found.items[1].round_number, None);
}

#[test]
fn unknown_nested_members_do_not_create_empty_array_elements() {
    let rows = vec![row(
        DAMAGE_AT,
        DAMAGE,
        "MulticastNotifyDamage_Point.LifeChangeEvents[0].FutureMember",
        8,
        FieldValue::I64(1),
    )];
    let found = damage_events(&rows);
    assert_eq!(found.items.len(), 1);
    assert!(found.items[0].life_changes.is_empty());
    let rows = vec![row(
        DAMAGE_AT,
        BOMB_STATE,
        "RoundResults[0].TeamResults[0].FutureMember",
        8,
        FieldValue::I64(1),
    )];
    let found = round_result_events(&rows);
    assert_eq!(found.items.len(), 1);
    assert!(found.items[0].teams.is_empty());
}

#[test]
fn noncanonical_indices_cannot_overwrite_array_members() {
    for index in ["00", "+0"] {
        let outer = [
            int_row(DAMAGE_AT, OWNER_INFO, "RoundInfos[0].RoundNumber", 3),
            int_row(
                DAMAGE_AT,
                OWNER_INFO,
                &format!("RoundInfos[{index}].RoundNumber"),
                7,
            ),
        ];
        let found = round_info_events(&outer);
        assert_eq!((found.items.len(), found.refused), (1, 0));
        assert_eq!(found.items[0].round_number, Some(3));

        let nested = ["0", index].map(|i| {
            let name = format!("RoundResults[0].TeamResults[{i}].TeamNumber");
            int_row(DAMAGE_AT, BOMB_STATE, &name, if i == "0" { 1 } else { 2 })
        });
        let found = round_result_events(&nested);
        assert_eq!((found.items.len(), found.refused), (1, 0));
        let teams = &found.items[0].teams;
        assert_eq!(teams.len(), 1);
        assert_eq!(teams[0].team_number, Some(1));
    }
}

#[test]
fn an_unrelated_row_of_the_same_group_ends_the_frame() {
    let rows = vec![
        row(
            DAMAGE_AT,
            DAMAGE,
            "MulticastNotifyDamage_Point.DamageTaken",
            32,
            FieldValue::F64(30.0),
        ),
        row(DAMAGE_AT, DAMAGE, "SomeOtherField", 8, FieldValue::I64(1)),
        row(
            DAMAGE_AT,
            DAMAGE,
            "MulticastNotifyDamage_Point.DamageDealt",
            32,
            FieldValue::F64(25.0),
        ),
    ];
    let found = damage_events(&rows);
    assert_eq!(found.items.len(), 2);
    assert_eq!(found.items[0].damage_taken, Some(30.0));
    assert_eq!(found.items[0].damage_dealt, None);
    assert_eq!(found.items[1].damage_taken, None);
    assert_eq!(found.items[1].damage_dealt, Some(25.0));
}

#[test]
fn array_coverage_distinguishes_a_parent_only_frame_from_a_refusal_or_no_match() {
    let at = DAMAGE_AT;
    let missing = kill_events(&[int_row(at, "Other", "KillData[0].Victim", 9)]);
    assert_eq!((missing.refused, missing.parents_without_elements), (0, 0));
    let parent = row(at, KILLS, "KillData", 8, FieldValue::None);
    let mut rows = vec![parent.clone()];
    let raw = kill_events(&rows);
    assert_eq!(
        (raw.items.len(), raw.refused, raw.parents_without_elements),
        (0, 0, 1)
    );
    rows.push(text_row(at, KILLS, "KillData[0].Victim", "wrong type"));
    let wrong = kill_events(&rows);
    assert_eq!(
        (
            wrong.items.len(),
            wrong.refused,
            wrong.parents_without_elements
        ),
        (0, 1, 0)
    );
    let children_first = kill_events(&[int_row(at, KILLS, "KillData[0].Victim", 7), parent]);
    assert_eq!(children_first.parents_without_elements, 0);
    assert_eq!(children_first.items.len(), 1);
}

#[test]
fn a_finisher_only_update_is_not_a_second_victim_observation() {
    let at = DAMAGE_AT;
    let rows = [
        int_row(at, KILLS, "KillData[0].Victim", 77),
        row(
            Where {
                packet: at.packet + 1,
                ..at
            },
            KILLS,
            "KillData[0].bDidKillTriggerFinisher",
            1,
            FieldValue::Bool(true),
        ),
    ];
    let found = kill_events(&rows);
    assert_eq!(found.items.len(), 2);
    assert_eq!(found.items[0].source.actor_net_guid, at.actor);
    assert_eq!(found.items[0].victim.unwrap().net_guid, 77);
    assert_eq!(found.items[1].triggered_finisher, Some(true));
    assert_eq!(
        found
            .items
            .iter()
            .filter(|kill| kill.victim.is_some())
            .count(),
        1
    );
}

#[test]
fn a_zero_start_is_a_wire_value_distinct_from_an_absent_member() {
    let rows = [
        int_row(DAMAGE_AT, OWNER_INFO, "RoundInfos[0].StartOfRoundMoney", 0),
        int_row(DAMAGE_AT, OWNER_INFO, "RoundInfos[1].EndOfRoundMoney", 800),
    ];
    let found = round_info_events(&rows);
    assert_eq!(found.items[0].start_of_round_money, Some(0));
    assert_eq!(found.items[1].start_of_round_money, None);
}

#[test]
fn team_economy_round_infos_and_kills_read_their_own_members() {
    let team = Where {
        packet: 10,
        channel: 5,
        actor: 6,
        object: None,
    };
    let rows: Vec<_> = [
        ("TeamEconomy[0].Index", 0),
        ("TeamEconomy[0].LoadoutValue", 4_000),
        ("TeamEconomy[0].AverageLoadoutValue", 800),
        ("TeamEconomy[1].Index", 1),
        ("TeamEconomy[1].ReplicationId", 7),
        ("TeamEconomy[1].LoadoutValue", 0),
    ]
    .into_iter()
    .map(|(name, value)| int_row(team, BOMB_STATE, name, value))
    .collect();
    let found = team_economy_events(&rows);
    assert_eq!((found.items.len(), found.refused), (2, 0));
    assert_eq!(found.items[0].loadout_value, Some(4_000));
    assert_eq!(found.items[0].average_loadout_value, Some(800));
    assert_eq!(found.items[0].replication_id, None);
    assert_eq!(found.items[0].team_component_net_guid(), None);
    assert_eq!(found.items[1].replication_id, Some(7));
    assert_eq!(found.items[1].team_component_net_guid(), None);
    // Zero on the wire is a value; an unsent member is not.
    assert_eq!(found.items[1].loadout_value, Some(0));
    assert_eq!(found.items[1].average_loadout_value, None);
    assert_eq!(found.items[1].index, Some(1));
    assert_eq!(found.items[1].element, 1);

    let owner = Where {
        packet: 28_377,
        channel: 21,
        actor: 150,
        object: None,
    };
    let rows: Vec<_> = [
        ("RoundInfos", None),
        ("RoundInfos[0].RoundNumber", Some(0)),
        ("RoundInfos[0].StartOfRoundMoney", Some(800)),
        ("RoundInfos[0].StartOfRoundLoadoutValue", Some(0)),
        ("RoundInfos[0].EndOfRoundMoney", Some(1_900)),
        ("RoundInfos[0].EndOfRoundLoadoutValue", Some(150)),
        ("RoundInfos[2].RoundNumber", Some(2)),
    ]
    .into_iter()
    .map(|(name, value)| match value {
        Some(value) => int_row(owner, OWNER_INFO, name, value),
        None => row(owner, OWNER_INFO, name, 0, FieldValue::None),
    })
    .collect();
    let found = round_info_events(&rows);
    assert_eq!((found.items.len(), found.refused), (2, 0));
    let info = &found.items[0];
    assert_eq!(info.start_of_round_money, Some(800));
    assert_eq!(info.start_of_round_loadout_value, Some(0));
    assert_eq!(info.end_of_round_money, Some(1_900));
    assert_eq!(info.end_of_round_loadout_value, Some(150));
    assert_eq!(found.items[1].element, 2);
    assert_eq!(found.items[1].end_of_round_money, None);

    let stats = Where {
        packet: 19_523,
        channel: 47,
        actor: 260,
        object: Some(406),
    };
    let float = |name: &str, value| row(stats, KILLS, name, 32, FieldValue::F64(value));
    let rows = vec![
        row(stats, KILLS, "KillData", 0, FieldValue::None),
        int_row(stats, KILLS, "KillData[0].Victim", 96),
        row(
            stats,
            KILLS,
            "KillData[0].KillingEquippableClass",
            16,
            FieldValue::I64(3_941),
        ),
        text_row(
            stats,
            KILLS,
            "KillData[0].WeaponTheme",
            "/Game/Themes/Theme_Galaxis_PrimaryAsset.Theme_Galaxis_PrimaryAsset_C",
        ),
        float("KillData[0].DamageTaken", 22.0),
        int_row(stats, KILLS, "KillData[0].DamageRegion", 1),
        float("KillData[0].GameTimeElapsed", 82.5),
        float("KillData[0].RoundTimestamp", 73.0),
        int_row(stats, KILLS, "KillData[0].RoundNumber", 0),
        row(
            stats,
            KILLS,
            "KillData[0].bDidKillTriggerFinisher",
            1,
            FieldValue::Bool(false),
        ),
        row(
            stats,
            KILLS,
            "KillData[0].AssistingPlayers",
            56,
            FieldValue::None,
        ),
        int_row(
            stats,
            KILLS,
            "KillData[0].AssistingPlayers[1].AssistingPlayers",
            98,
        ),
        int_row(
            stats,
            KILLS,
            "KillData[0].AssistingPlayers[0].AssistingPlayers",
            97,
        ),
        int_row(stats, KILLS, "KillData[1].Victim", 0),
    ];
    let found = kill_events(&rows);
    assert_eq!((found.items.len(), found.refused), (2, 0));
    let kill = &found.items[0];
    assert_eq!(kill.victim, Some(ActorReference { net_guid: 96 }));
    assert_eq!(kill.damage_taken, Some(22.0));
    assert_eq!(kill.game_time_elapsed, Some(82.5));
    assert_eq!(kill.round_timestamp, Some(73.0));
    assert_eq!(kill.round_number, Some(0));
    assert_eq!(kill.damage_region, Some(1));
    assert_eq!(kill.triggered_finisher, Some(false));
    assert!(
        kill.weapon_theme
            .as_deref()
            .unwrap()
            .ends_with("Galaxis_PrimaryAsset_C")
    );
    // Assist order follows the wire index, not the row order.
    assert_eq!(
        kill.assisting_players,
        [
            ActorReference { net_guid: 97 },
            ActorReference { net_guid: 98 }
        ]
    );
    assert_eq!(
        found.items[1].victim.map(|r| r.status()),
        Some(ActorReferenceStatus::Null)
    );
    assert_eq!(found.items[1].damage_taken, None);
    // A mistyped assist reference refuses its element.
    let mut bad = rows.clone();
    bad[11].value = FieldValue::F64(1.0);
    let found = kill_events(&bad);
    assert_eq!((found.items.len(), found.refused), (1, 1));
}

#[test]
fn long_round_info_frames_restart_on_repeated_first_member() {
    let number = |i, value| {
        int_row(
            DAMAGE_AT,
            OWNER_INFO,
            &format!("RoundInfos[{i}].RoundNumber"),
            value,
        )
    };
    let long = |base: i64| (0..70).rev().map(move |i| number(i, base + i % 25));
    let mut rows: Vec<_> = long(0).collect();
    rows.extend([number(69, 7), number(68, 8)]);
    rows.extend(long(10));

    // A later member must not replace the provenance of the first.
    rows[69].time_ms = 123;
    rows.insert(
        70,
        int_row(DAMAGE_AT, OWNER_INFO, "RoundInfos[0].EndOfRoundMoney", 7),
    );
    let found = round_info_events(&rows);
    assert_eq!((found.items.len(), found.refused), (142, 0));
    assert!(
        found
            .items
            .iter()
            .map(|e| e.element)
            .eq((0..70).chain([68, 69]).chain(0..70))
    );
    let numbers = [0, 69, 70, 71, 72, 141].map(|i| found.items[i].round_number.unwrap());
    assert_eq!(numbers, [0, 19, 8, 7, 10, 29]);
    assert_eq!(found.items[0].source.time_ms, 123);
    assert_eq!(found.items[0].end_of_round_money, Some(7));
}

#[test]
fn sparse_life_change_indices_sort_and_skip_future_only_members() {
    let rows = [
        (3, "LifeResult", 32, FieldValue::F64(20.0)),
        (0, "ChangedComponent", 16, FieldValue::I64(7)),
        (3, "bAliveAfterChange", 1, FieldValue::Bool(true)),
        (2, "FutureMember", 8, FieldValue::I64(1)),
        (0, "DeltaLife", 32, FieldValue::F64(-5.0)),
        (3, "ChangedComponent", 16, FieldValue::I64(8)),
        (0, "LifeResult", 32, FieldValue::F64(10.0)),
        (3, "DeltaLife", 32, FieldValue::F64(-15.0)),
        (0, "bAliveAfterChange", 1, FieldValue::Bool(true)),
    ]
    .map(|(i, member, bits, value)| {
        let path = format!("MulticastNotifyDamage_Point.LifeChangeEvents[{i}].{member}");
        row(DAMAGE_AT, DAMAGE, &path, bits, value)
    });
    let found = damage_events(&rows);
    assert_eq!((found.items.len(), found.refused), (1, 0));
    let changes = &found.items[0].life_changes;
    assert_eq!(changes.len(), 2);
    for (change, (index, net_guid, life, delta)) in changes
        .iter()
        .zip([(0, 7, 10.0, -5.0), (3, 8, 20.0, -15.0)])
    {
        assert_eq!(change.index, index);
        assert_eq!(change.changed_component, Some(ActorReference { net_guid }));
        assert_eq!(change.life_result, Some(life));
        assert_eq!(change.delta_life, Some(delta));
        assert_eq!(change.alive_after_change, Some(true));
    }
}

/// A replay whose one actor receives `MulticastNotifyDamage_Point` with the
/// parameter walks `calls`, typed by the declarations the sink reads them with.
fn damage_replay(calls: &[&[bool]]) -> Vec<u8> {
    const ACTOR: u32 = 3;
    const CLASS: &str = "/Script/ShooterGame.DamageableComponent";
    const FUNCTION: &str = "MulticastNotifyDamage_Point";
    let mut plain = BitWriter::new();
    for rpc in calls {
        plain
            .serialized_int(0, 2)
            .int_packed(rpc.len() as u32)
            .extend_bits(rpc);
    }
    let mut opened = BitWriter::new();
    opened
        .int_packed(ACTOR)
        .extend_bits(&actor_block(&plain, ACTOR));
    let packet = reliable_packet(2, &opened, true, None);
    let frames = actor_frame(
        1.25,
        &[
            declare_export_group(7, &format!("{CLASS}_ClassNetCache"), 1),
            declare_export_group(8, &format!("{CLASS}:{FUNCTION}"), 3),
            export_field(7, 0, FUNCTION),
            export_field(8, 0, "DamageTaken"),
            export_field(8, 1, "DamageDealt"),
        ],
        ACTOR,
        CLASS,
        &[&packet],
    );
    let mut data = replay_preamble();
    data.extend(chunk(1, &replay_data(&frames, frames.len())));
    data
}

/// The two named parameters of the call above, declared in the frame that
/// carries it. `rpc` is padded to the 119 bits that make its block two words.
fn damage_rpc(tail: impl FnOnce(&mut BitWriter)) -> BitWriter {
    let mut rpc = BitWriter::new();
    rpc.bit(false) // property checksum
        .int_packed(1) // handle 0: DamageTaken
        .int_packed(32)
        .f32(30.0);
    tail(&mut rpc);
    rpc.repeat(false, 119 - rpc.len());
    rpc
}

#[test]
fn a_separate_damage_call_without_parameters_cannot_cancel_the_previous_hit() {
    let mut found = Vec::new();
    for len in [0, 9, 20, 45] {
        // The first call ends exactly after an unknown member. Vary its
        // length to keep both calls in a single two-word content block.
        let mut first = BitWriter::new();
        first
            .bit(false)
            .int_packed(1)
            .int_packed(32)
            .f32(30.0)
            .int_packed(3)
            .int_packed(45 - len)
            .repeat(false, (45 - len) as usize);
        let mut next = BitWriter::new();
        match len {
            0 => {}
            9 => {
                next.bit(false).int_packed(0);
            }
            // Even a longer raw call can truncate before the first value.
            _ => {
                next.bit(false)
                    .int_packed(1)
                    .int_packed(32)
                    .repeat(false, (len - 17) as usize);
            }
        }
        let data = damage_replay(&[&first, &next]);
        ReplayReader::new()
            .read(&data, |event| {
                if let ReplayEvent::Records(batch) = event {
                    let raw = batch.fields.last().unwrap();
                    assert_eq!(
                        raw.field_name.as_deref(),
                        Some("MulticastNotifyDamage_Point")
                    );
                    assert_eq!(raw.bit_count, len);
                    let result = damage_events(batch.fields);
                    found.push((
                        result.items.len(),
                        result.refused,
                        result.items.first().and_then(|hit| hit.damage_taken),
                    ));
                }
                Ok::<(), std::convert::Infallible>(())
            })
            .unwrap();
    }
    assert_eq!(found, [(1, 0, Some(30.0)); 4]);
}

#[test]
fn missing_or_short_rpc_bytes_cannot_clear_a_refusal() {
    let mut rows = damage_point(DAMAGE_AT);
    let mut raw = row(
        DAMAGE_AT,
        DAMAGE,
        "MulticastNotifyDamage_Point",
        32,
        FieldValue::None,
    );
    for bytes in [None, Some(smallvec![0; 3])] {
        raw.raw_bits = bytes;
        rows.push(raw.clone());
        let found = damage_events(&rows);
        assert_eq!((found.items.len(), found.refused), (0, 1));
        rows.pop();
    }
    raw.bit_count = 0;
    raw.raw_bits = Some(smallvec![]);
    rows.push(raw);
    let found = damage_events(&rows);
    assert_eq!((found.items.len(), found.refused), (1, 0));
}

#[test]
fn a_damage_call_the_sink_could_not_walk_whole_is_refused_not_projected() {
    // A parameter longer than what is left, and bits after the terminator:
    // the sink keeps the parameters it read and adds the whole call as a raw
    // row. Without it, `DamageDealt` would read as not sent.
    let truncated = damage_rpc(|rpc| {
        rpc.int_packed(2).int_packed(10_000);
    });
    let suffixed = damage_rpc(|rpc| {
        rpc.int_packed(0);
    });
    // The complete walk of the same call, for contrast.
    let whole = damage_rpc(|rpc| {
        rpc.int_packed(2)
            .int_packed(32)
            .f32(25.0)
            .int_packed(3)
            .int_packed(6);
    });
    for (rpc, refused) in [(truncated, 1), (suffixed, 1), (whole, 0)] {
        let data = damage_replay(&[&rpc]);
        let (mut items, mut counted, mut raw_rows) = (Vec::new(), 0, 0);
        let summary = ReplayReader::new()
            .read(&data, |event| {
                if let ReplayEvent::Records(batch) = event {
                    let found = damage_events(batch.fields);
                    items.extend(found.items);
                    counted += found.refused;
                    raw_rows += batch
                        .fields
                        .iter()
                        .filter(|field| {
                            field.field_name.as_deref() == Some("MulticastNotifyDamage_Point")
                        })
                        .count();
                }
                Ok::<(), std::convert::Infallible>(())
            })
            .unwrap();
        let unexplained = summary.decode_counters["truncated_rpcs"] > 0
            || summary.decode_counters["rpc_suffix_bits_dropped"] > 0;
        assert_eq!((raw_rows, unexplained), (refused as usize, refused == 1));
        assert_eq!((items.len(), counted), (1 - refused as usize, refused));
        if let Some(event) = items.first() {
            assert_eq!(event.damage_taken, Some(30.0));
            assert_eq!(event.damage_dealt, Some(25.0));
        }
    }
}

fn match_replay(phase_crc: u32, first_round: u32) -> Vec<u8> {
    const GAME: &str = "/Game/GameModes/Bomb/BombGameState.BombGameState_C";
    let mut phase = BitWriter::new();
    phase
        .bit(false)
        .int_packed(1)
        .int_packed(8)
        .bits(3, 8)
        .int_packed(0);
    let mut plain = BitWriter::new();
    plain
        .serialized_int(23, 24)
        .int_packed(phase.bit_len())
        .extend_bits(&phase)
        .serialized_int(1, 24)
        .int_packed(0);
    // Each unassigned handle-0 call occupies thirteen bits.
    while plain.len() % 64 != 0 {
        plain.serialized_int(0, 24).int_packed(0);
    }
    let packet = reliable_packet(
        2,
        BitWriter::new()
            .int_packed(3)
            .extend_bits(&actor_block(&plain, 3)),
        true,
        None,
    );
    let f = actor_frame(
        1.25,
        &[
            declare_export_group(1, &format!("{GAME}_ClassNetCache"), 24),
            export_field(1, 1, "ClientRoundStart"),
            export_field(1, 23, "MulticastSetPhase"),
            declare_export_group(2, &format!("{GAME}:MulticastSetPhase"), 1),
            export_field_with_checksum(2, 0, "NewPhase", phase_crc),
        ],
        3,
        GAME,
        &[&packet, &[1]],
    );
    let mut replay = replay_preamble();
    replay.extend(native_chunk(
        "characterDeath",
        &payload(
            8,
            &[0, 42],
            "EReplayEventGroup::CharacterDeath",
            1.25,
            false,
        ),
    ));
    replay.extend(chunk(1, &replay_data(&f, f.len())));
    replay.extend(chunk(2, &checkpoint(0, &checkpoint_tables(&f), 0)));
    for (group, tag, words, name) in [
        ("roundStarted", 2, &[first_round][..], "RoundStart"),
        ("spikePlanted", 4, &[], "SpikePlanted"),
        ("characterUltimateUsed", 11, &[91], "CharacterUltimateUsed"),
        ("switchTeams", 3, &[0], "SwitchTeams"),
    ] {
        replay.extend(native_chunk(
            group,
            &payload(
                tag,
                words,
                &format!("EReplayEventGroup::{name}"),
                1.25,
                true,
            ),
        ));
    }
    replay.extend(native_chunk("Unmeasured", &[]));
    replay
}

#[test]
fn history_readers_preserve_their_routes_checkpoints_and_error_sources() {
    use vrfkit::gameplay::{MatchBuilder, abilities, connections, effects, health, targets};
    use vrfkit::wire::Routes;

    let dir = scratch("gameplay", "history");
    let path = dir.join("synthetic.vrf");
    assert!(matches!(
        abilities::read_path(&path),
        Err(ReadError::Replay(_))
    ));
    std::fs::write(&path, replay_preamble()).unwrap();
    assert!(matches!(
        abilities::read_path(&path),
        Err(ReadError::Consumer(abilities::Error::Round))
    ));

    std::fs::write(&path, match_replay(3_954_716_686, 0)).unwrap();
    for (replay, routes) in [
        (
            vrfkit::gameplay::read_path(&path).unwrap().1,
            MatchBuilder::WIRE_ROUTES,
        ),
        (
            effects::read_path(&path).unwrap().1,
            effects::Builder::WIRE_ROUTES,
        ),
        (
            health::read_path(&path).unwrap().1,
            health::Builder::WIRE_ROUTES,
        ),
        (
            abilities::read_path(&path).unwrap().1,
            abilities::Builder::WIRE_ROUTES,
        ),
        (
            abilities::contexts::read_path(&path).unwrap().1,
            abilities::contexts::Builder::WIRE_ROUTES,
        ),
    ] {
        assert_eq!(replay.skipped_checkpoint_chunks, 1);
        assert_eq!(replay.wire_counts.unwrap().routes, Routes::only(routes));
    }
    // This fixture has a round start but no PlayerState identity pair.
    assert!(matches!(
        connections::read_path(&path),
        Err(ReadError::Consumer(connections::Error::Identity))
    ));
    for enabled in [false, true] {
        let (_, replay) = targets::read_path(&path, enabled).unwrap();
        assert!(replay.wire_counts.is_none());
        assert_eq!(replay.checkpoints.chunks, u64::from(enabled));
        assert_eq!(replay.skipped_checkpoint_chunks, u64::from(!enabled));
    }
}

#[test]
fn match_readers_keep_independent_clocks_and_ignore_snapshots() {
    use vrfkit::gameplay::{DeathRound, IdentityStatus, KillMatch, MatchBuilder, MatchError};
    let bytes = match_replay(3_954_716_686, 17);
    let dir = scratch("gameplay", "match");
    let path = dir.join("synthetic.vrf");
    std::fs::write(&path, &bytes).unwrap();
    let (game, file) = vrfkit::gameplay::read_path(&path).unwrap();
    // The summary can retain a late first round. The cast comparisons
    // require a complete sequence of original round numbers.
    assert!(matches!(
        vrfkit::gameplay::abilities::read_path(&path),
        Err(ReadError::Consumer(
            vrfkit::gameplay::abilities::Error::Round
        ))
    ));
    assert_eq!(file.skipped_checkpoint_chunks, 1);
    assert_eq!(game.unknown_events, 1);
    assert_eq!(game.rewards, Some(Default::default()));
    assert_eq!(game.custody, Default::default());
    let mut builder = MatchBuilder::default();
    let replay = ReplayReader
        .read_with_options(
            &bytes,
            vrfkit::ReadOptions::default()
                .with_checkpoints(true)
                .with_wire_values(true),
            |event| builder.observe(&event),
        )
        .unwrap();
    assert_eq!(replay.checkpoints.chunks, 1);
    assert_eq!(builder.finish(&replay).unwrap(), game);
    let mut minimal = MatchBuilder::default();
    let replay = ReplayReader.read(&bytes, |e| minimal.observe(&e)).unwrap();
    assert!(minimal.finish(&replay).unwrap().rewards.is_none());
    assert_eq!(game.rounds.played.len(), 1);
    let round = game.rounds.at(1250).unwrap();
    assert_eq!(round.round_number(), Some(17));
    assert_eq!(round.start_ms, Some(1250));
    assert_eq!(round.reset_ms, None);
    assert_eq!(round.ultimates_used, Some(1));
    assert_eq!(round.switch_events, 1);
    assert_eq!(round.spike.plant_ms, Some(1250));
    assert_eq!(round.spike.site, None);
    assert_eq!(round.spike.defuse_taps, None);
    assert!(round.win.is_none());
    assert_eq!(game.ledger.deaths.len(), 1);
    let death = &game.ledger.deaths[0];
    assert_eq!(death.event_row_ordinal, 0);
    assert_eq!(death.round, DeathRound::Boundary);
    assert_eq!(death.killer.status, IdentityStatus::NullReference);
    assert_eq!(death.victim.status, IdentityStatus::NoPriorActorOpen);
    assert_eq!(death.corroboration, KillMatch::NoCandidate);
    assert!(!game.ledger.kill_data_supported);
    let mut skipped = MatchBuilder::default();
    let replay = ReplayReader
        .read(&bytes, |event| {
            if !matches!(event, ReplayEvent::Records(_)) {
                skipped.observe(&event)?;
            }
            Ok::<_, MatchError>(())
        })
        .unwrap();
    assert_eq!(skipped.finish(&replay), Err(MatchError::Incomplete));
}

#[test]
fn gameplay_cli_publishes_only_completed_reports_and_omits_native_identifiers() {
    let scratch = scratch("gameplay", "cli");
    let input = scratch.join("synthetic-name.vrf");
    let bytes = match_replay(3_954_716_686, 17);
    std::fs::write(&input, &bytes).unwrap();
    let run = vrfkit(&["gameplay", "--json", "--", path_arg(&input)]);
    assert_eq!(run.code, Some(0), "{}", run.stderr);
    assert!(run.stderr.is_empty());
    assert!(run.stdout.is_ascii());
    for absent in [
        "synthetic-name",
        "synthetic-native-event",
        "subject",
        "friendly_name",
    ] {
        assert!(!run.stdout.contains(absent));
    }
    let header = run.stdout.split_once("\"players\": [").unwrap().0;
    for key in ["played", "deaths", "unknown_events", "skipped_checkpoints"] {
        assert_eq!(json_u64(header, key), 1);
    }
    for key in [
        "team_pairs",
        "unmatched_team_pairs",
        "unpaired_team_fields",
        "spike_owner_writes",
        "spike_inventory_writes",
        "custody_intervals",
        "unknown_holders",
        "reward_windows",
        "reward_lives",
        "reward_actors",
        "linked_reward_actors",
        "unobserved_reward_slots_truncated",
    ] {
        assert_eq!(json_u64(header, key), 0);
    }
    assert!(run.stdout.contains("\"custody\": []"));
    assert!(run.stdout.contains("\"plant_custody_index\": null"));
    assert!(run.stdout.contains("\"rewards\": []"));
    assert!(run.stdout.contains("\"round_number\": 17"));
    assert!(run.stdout.contains("\"kill_data_supported\": false"));
    assert!(run.stdout.contains("\"team_reports_supported\": false"));
    assert!(
        run.stdout
            .contains("\"round_status\": \"event_time_round_boundary\"")
    );
    #[cfg(feature = "export")]
    {
        let doc: serde_json::Value = serde_json::from_str(&run.stdout).unwrap();
        assert_eq!(doc["rounds"][0]["plant_ms"], 1250);
        assert!(doc["rounds"][0]["plant_site"].is_null());
    }
    let text = vrfkit(&["gameplay", path_arg(&input)]);
    assert_eq!(text.code, Some(0));
    assert_eq!(line_value(&text.stdout, "Played rounds"), "1");
    assert_eq!(line_value(&text.stdout, "Players with team"), "0");
    assert_eq!(line_value(&text.stdout, "Spike intervals"), "0");
    assert_eq!(std::fs::read(&input).unwrap(), bytes);
    for data in [
        match_replay(12, 17),
        [&bytes[..], &native_chunk("roundStarted", &[])].concat(),
    ] {
        std::fs::write(&input, data).unwrap();
        let failed = vrfkit(&["gameplay", path_arg(&input), "--json"]);
        assert_eq!(failed.code, Some(1));
        assert!(failed.stdout.is_empty());
        assert!(
            failed.stderr.contains("gameplay evidence error"),
            "{}",
            failed.stderr
        );
    }
    assert_eq!(vrfkit(&["gameplay", "--json", "--help"]).code, Some(0));
}

#[test]
fn a_match_builder_cannot_publish_after_an_ignored_error() {
    use vrfkit::gameplay::{MatchBuilder, MatchError};
    let bytes = match_replay(12, 17);
    let mut builder = MatchBuilder::default();
    let mut refusal = None;
    let mut later = 0;
    let replay = ReplayReader
        .read(&bytes, |event| {
            let result = builder.observe(&event);
            if let Some(reason) = refusal {
                assert_eq!(result, Err(reason));
                later += 1;
            } else {
                refusal = result.err();
            }
            Ok::<_, std::convert::Infallible>(())
        })
        .unwrap();
    assert_eq!(
        refusal,
        Some(MatchError::Event(GameplayError::PhaseIdentity))
    );
    assert!(later > 0);
    assert_eq!(builder.finish(&replay), Err(refusal.unwrap()));
    let mut other = MatchBuilder::default();
    let meta = ReplayEvent::Metadata(&replay.metadata);
    other.observe(&meta).unwrap();
    assert_eq!(other.observe(&meta), Err(MatchError::Incomplete));
}

#[test]
fn opt_in_activity_events_check_both_clocks_words_names_and_exact_payloads() {
    use vrfkit::gameplay::native_event_with_activity as project;
    let uses = "characterUltimateUsed";
    let switches = "switchTeams";
    for (group, tag, word, name, expected) in [
        (
            uses,
            11,
            24,
            "CharacterUltimateUsed",
            GameplayKind::CharacterUltimateUsed {
                character: ActorReference { net_guid: 24 },
            },
        ),
        (
            switches,
            3,
            25,
            "SwitchTeams",
            GameplayKind::SwitchTeams {
                completed_round: 25,
            },
        ),
    ] {
        let name = format!("EReplayEventGroup::{name}");
        let bytes = payload(tag, &[word], &name, 1.25, false);
        let body = event_body(group, &bytes);
        let mut raw = event(&body);
        raw.metadata = word.to_string();
        assert_eq!(project(&raw).unwrap_err(), GameplayError::ActivityTime);
        raw.time2 = raw.time1;
        assert_eq!(project(&raw).unwrap().unwrap().kind, expected);
        assert!(native_event(&raw).unwrap().is_none());
        if group == switches {
            for invalid in ["", "1", "025", "+25", "25 "] {
                raw.metadata = invalid.into();
                assert_eq!(project(&raw).unwrap_err(), GameplayError::ActivityWord);
            }
            raw.metadata = word.to_string();
        }
        for invalid in [
            payload(tag + 1, &[word], &name, 1.25, false),
            payload(tag, &[], &name, 1.25, false),
            payload(tag, &[word], &name[1..], 1.25, false),
            payload(tag, &[word], &name, f32::NAN, false),
            payload(tag, &[word], &name, 1.26, false),
            [&bytes[..], &[0]].concat(),
        ] {
            let mut bad = raw.clone();
            bad.size_in_bytes = invalid.len() as i32;
            bad.payload = &invalid;
            assert!(project(&bad).is_err());
        }
        raw.trailing_bytes = 1;
        assert_eq!(project(&raw).unwrap_err(), GameplayError::TrailingBytes);
    }
    for bad in [0, 7] {
        let bytes = payload(
            11,
            &[bad],
            "EReplayEventGroup::CharacterUltimateUsed",
            1.25,
            false,
        );
        let body = event_body(uses, &bytes);
        let mut raw = event(&body);
        raw.time2 = raw.time1;
        assert_eq!(project(&raw).unwrap_err(), GameplayError::ActivityWord);
    }
}
