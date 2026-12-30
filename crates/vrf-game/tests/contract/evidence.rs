#![forbid(unsafe_code)]

//! The low-level projection admits only measured bytes. The public stream
//! owns the interpretation and drops each private source before advancing.
use super::support::phase;
use vrf_engine::{ReadError, ReplayEvent, ReplayReader, ReplayRecords, ReplayVisitor};
use vrf_game::{
    EventStream, GameplayError as Error, GameplayEvent, GameplayEvidence, GameplayKind as Kind,
    GameplaySource, RoundPhase, native_event, native_event_with_activity, round_phase_event,
    stream,
};
use vrf_records::FieldValue;
use vrf_testkit::{
    Build, Replay,
    event::{Event, EventKind as Native},
};

fn inspect(event: &Event, run: impl Fn(&mut vrf_engine::EventChunk<'_>)) {
    let mut replay = Replay::new(Build::V1311);
    replay.event(event);
    let mut calls = 0;
    ReplayReader::default()
        .read(&replay.finish(), &mut |e: ReplayEvent<'_>| {
            if let ReplayEvent::ContainerEvent(mut chunk) = e {
                calls += 1;
                run(&mut chunk);
            }
            Ok::<_, ()>(())
        })
        .unwrap();
    assert_eq!(calls, 1);
}

#[test]
fn exact_native_envelope_and_wide_name_preserve_wire_clocks() {
    let mut event = Native::RoundStarted(u32::MAX).at(0);
    event.time2 = 5_000;
    let wide: Vec<_> = "EReplayEventGroup::RoundStart\0".encode_utf16().collect();
    let mut payload = event.payload[..8].to_vec();
    payload.extend_from_slice(&(-(wide.len() as i32)).to_le_bytes());
    payload.extend(wide.into_iter().flat_map(u16::to_le_bytes));
    payload.extend_from_slice(&0.001f32.to_le_bytes());
    event.payload = payload;
    inspect(&event, |e| {
        let projected = native_event(e).unwrap().unwrap();
        assert_eq!(projected.time_ms(), 0);
        assert_eq!(
            projected.kind,
            Kind::RoundStarted {
                round_number: u32::MAX
            }
        );
        assert_eq!(
            projected.evidence(),
            GameplayEvidence::ValidatedNativePayload
        );
        let GameplaySource::NativeContainer(source) = projected.source else {
            panic!()
        };
        assert_eq!(source.time2_ms, 5_000);
        assert_eq!(source.raw_payload.as_ptr(), e.payload.as_ptr());
        e.size_in_bytes -= 1;
        e.trailing_bytes = 1;
        assert_eq!(native_event(e).unwrap_err(), Error::PayloadSize);
        e.size_in_bytes += 1;
        assert_eq!(native_event(e).unwrap_err(), Error::TrailingBytes);
        e.trailing_bytes = 0;
        e.time1 = 3;
        assert_eq!(native_event(e).unwrap_err(), Error::PayloadTime);
    });
}

#[test]
fn native_layout_is_complete_or_refused_and_unknown_groups_are_opaque() {
    let event = Native::SpikeDefused.at(500);
    for change in 0..7 {
        let mut bad = event.clone();
        let n = bad.payload.len();
        match change {
            0 => bad.payload[0] = 4,
            1 => bad.payload[n - 5] = 1,
            2 => bad.payload.push(0),
            3 => bad.payload.truncate(4),
            4 => bad.payload[n - 4..].copy_from_slice(&f32::NAN.to_le_bytes()),
            5 => bad.payload[n - 4..].copy_from_slice(&f32::INFINITY.to_le_bytes()),
            _ => bad.payload[10] ^= 1,
        }
        inspect(&bad, |e| {
            let err = native_event(e).unwrap_err();
            assert_eq!(
                err,
                if matches!(change, 4 | 5) {
                    Error::PayloadTime
                } else {
                    Error::PayloadLayout
                }
            );
            e.group.push('x');
            assert!(native_event_with_activity(e).unwrap().is_none());
        });
    }
    for kind in [Native::CharacterUltimateUsed(0), Native::SwitchTeams(3)] {
        inspect(&kind.at(200), |e| {
            e.time2 = 201;
            assert!(native_event(e).unwrap().is_none());
            assert_eq!(
                native_event_with_activity(e).unwrap_err(),
                Error::ActivityTime
            );
        });
    }
}

#[test]
fn every_phase_byte_round_trips_for_both_exact_rpc_groups() {
    const SWIFT: &str = "/Game/GameModes/_Development/Swiftplay_EndOfRoundCredits/Swiftplay_EoRCredits_GameState.Swiftplay_EoRCredits_GameState_C_ClassNetCache";
    for code in 0..=255 {
        let mut row = phase(code, 500).remove(0);
        for group in [row.group_path.clone(), SWIFT.into()] {
            row.group_path = group;
            let projected = round_phase_event(&row).unwrap().unwrap();
            assert_eq!(
                projected.kind,
                Kind::RoundPhaseObserved(RoundPhase::from_wire(code))
            );
            assert_eq!(
                projected.evidence(),
                GameplayEvidence::ValidatedReplicationValue
            );
            assert_eq!(RoundPhase::from_wire(code).wire_value(), code);
            assert!(
                matches!(projected.source, GameplaySource::MainField(f) if std::ptr::eq(f,&row))
            );
        }
    }
}

#[test]
fn a_phase_requires_consistent_overlay_source_and_raw_byte() {
    let good = phase(3, 500).remove(0);
    for change in 0..12 {
        let mut row = good.clone();
        match change {
            0 => row.group_path = "/other".into(),
            1 => row.compatible_checksum = None,
            2 => row.object_net_guid = Some(4),
            3 => row.value = FieldValue::None,
            4 => row.value = FieldValue::I64(-1),
            5 => row.value = FieldValue::I64(256),
            6 => row.value = FieldValue::Bool(true),
            7 => row.raw_bits = None,
            8 => row.bit_count = 7,
            9 => row.raw_bits = Some(vec![4].into()),
            10 => row.raw_bits = Some(vec![3, 0].into()),
            _ => row.value = FieldValue::F64(3.0),
        }
        let expected = match change {
            0..=2 => Error::PhaseIdentity,
            7..=10 => Error::PhaseRawValue,
            _ => Error::PhaseValue,
        };
        assert_eq!(round_phase_event(&row).unwrap_err(), expected);
        row.field_name = None;
        assert!(round_phase_event(&row).unwrap().is_none());
    }
}

#[test]
fn a_rejected_write_wins_over_later_invalid_rows_in_the_same_packet() {
    let mut rows = [3, 3, 3, 4].map(|b| phase(b, 0).remove(0));
    rows[2].raw_bits = None;
    let packet = ReplayEvent::Records(ReplayRecords {
        fields: &rows,
        ..Default::default()
    });
    let mut called = Vec::new();
    let mut sink = |e: GameplayEvent| {
        called.push(e.ordinal);
        if e.ordinal == 1 {
            Err(String::from("rejected"))
        } else {
            Ok(())
        }
    };
    let mut adapter = EventStream::new(&mut sink);
    assert_eq!(
        adapter.visit(packet),
        Err(ReadError::Consumer(String::from("rejected")))
    );
    assert_eq!(called, [0, 1]);
}

#[test]
fn many_stream_observations_have_fixed_storage_and_no_source_strings() {
    use std::mem::{needs_drop, size_of};
    assert!(!needs_drop::<GameplayEvent>());
    let mut replay = Replay::new(Build::V1311);
    let mut ev = Native::SpikeExploded.at(7);
    ev.metadata = "private-metadata".into();
    for _ in 0..4096 {
        replay.event(&ev);
    }
    let mut seen = 0;
    let mut sink = |e: GameplayEvent| {
        assert_eq!(e.ordinal, seen);
        if seen == 0 {
            assert!(!format!("{e:?}").contains("private"));
        }
        seen += 1;
        Ok::<_, ()>(())
    };
    assert_eq!(
        std::mem::size_of_val(&EventStream::new(&mut sink)),
        size_of::<(vrf_game::EventCounts, &mut ())>()
    );
    let counts = stream(&replay.finish(), &mut sink).unwrap();
    assert_eq!(
        (counts.spike_exploded, counts.emitted, seen),
        (4096, 4096, 4096)
    );
}

#[test]
fn switch_metadata_must_be_the_exact_unsigned_decimal_word() {
    for n in [0, 1, 100, u32::MAX] {
        inspect(&Native::SwitchTeams(n).at(0), |chunk| {
            chunk.metadata = n.to_string();
            let projected = native_event_with_activity(chunk).unwrap().unwrap();
            assert_eq!(projected.kind, Kind::SwitchTeams { completed_round: n });
            for text in [
                format!("+{n}"),
                format!("0{n}"),
                format!("{n} "),
                String::new(),
            ] {
                chunk.metadata = text;
                assert_eq!(
                    native_event_with_activity(chunk).unwrap_err(),
                    Error::ActivityWord
                );
            }
        });
    }
}

#[test]
fn a_wide_event_name_must_match_both_bytes_of_every_unit() {
    let mut event = Native::RoundStarted(1).at(0);
    let mut payload = event.payload[..8].to_vec();
    let name = "EReplayEventGroup::RoundStart\0";
    payload.extend_from_slice(&(-(name.len() as i32)).to_le_bytes());
    payload.extend(name.encode_utf16().flat_map(u16::to_le_bytes));
    payload.extend_from_slice(&0f32.to_le_bytes());
    for index in [13, payload.len() - 5, payload.len() - 6] {
        event.payload.clone_from(&payload);
        event.payload[index] = 1;
        inspect(&event, |chunk| {
            assert_eq!(native_event(chunk).unwrap_err(), Error::PayloadLayout);
        });
    }
}
