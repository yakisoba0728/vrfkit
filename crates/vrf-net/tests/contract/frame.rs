#![forbid(unsafe_code)]

use vrf_base::{Fault, MAX_ARCHIVE_FSTRING_BYTES, MAX_PACKET_SIZE_BYTES};
use vrf_net::frame::*;
use vrf_records::{Registry, SchemaError, SchemaLimits, read_checkpoint_tables};
use vrf_testkit::frame::{External, Frame, Level};
use vrf_testkit::schema::{Group, Guid, Snapshot, export_field};
use vrf_testkit::{add_fstring, add_i32, add_int_packed};

fn walk(bytes: &[u8], flags: u32) -> Result<FrameWalk, FrameError> {
    walk_demo_frames(bytes, flags, &mut Registry::new(), |_, _| {})
}

fn detailed(bytes: &[u8], flags: u32) -> Result<FrameWalk, FrameError> {
    walk_frames_detailed(bytes, flags, &mut Registry::new(), |_, _| {})
}

fn sample(flags: u32) -> Frame {
    let mut frame = Frame::new(0.0625);
    frame.flags = flags;
    frame.level = -31;
    frame.levels = vec![Level::new("Zone"), Level::new("Lobby")];
    frame.levels[1].package = "Other".to_string();
    frame.levels[1].transform = [0xfa; 40];
    frame.external_offset = u64::MAX;
    frame.external = vec![
        External {
            guid: 0,
            bit_len: 1,
            bytes: vec![0xff],
        },
        External {
            guid: 701,
            bit_len: 17,
            bytes: vec![1, 2, 3],
        },
    ];
    frame.game_data = vec![0x5a; 23];
    frame.packets = vec![(1007, vec![8, 1]), (7, vec![0x80])];
    frame
}

#[test]
fn both_section_formats_borrow_exact_packets_and_count_skips() {
    for flags in [0, 2, 8, 10, u32::MAX] {
        let frame = sample(flags);
        let data = frame.encode();
        let mut calls = 0;
        let summary = walk_frames_detailed(&data, flags, &mut Registry::new(), |p, _| {
            assert_eq!(p.frame.current_level_index, -31);
            assert_eq!(p.frame.time_seconds, 0.0625);
            assert_eq!(p.frame.time_ms, 63);
            assert_eq!(p.frame.streaming_levels, ["Zone", "Lobby"]);
            assert_eq!(p.frame.delta_ms, None);
            let pkt = p.packet;
            assert_eq!(pkt.time_ms, 63);
            assert_eq!(pkt.packet_index, calls as u32);
            let (seen, bytes) = &frame.packets[calls];
            assert_eq!(p.seen_level_index, (flags & 2 != 0).then_some(*seen));
            assert_eq!(pkt.data, bytes);
            assert_eq!(pkt.data.as_ptr(), data[pkt.byte_offset..].as_ptr());
            calls += 1;
        })
        .unwrap();
        assert_eq!(calls, 2);
        assert_eq!(summary, walk(&data, flags).unwrap());
        assert_eq!((summary.frames, summary.packets), (1, 2));
        assert_eq!(summary.skipped.external_data_blobs, 2);
        assert_eq!(summary.skipped.external_data_bytes, 4);
        assert_eq!(
            summary.skipped.game_specific_bytes,
            if flags & 8 == 0 { 0 } else { 23 }
        );
    }
}

#[test]
fn at_every_truncation_both_walks_have_the_same_typed_failure() {
    for flags in [0, 2, 8, 10] {
        let mut frame = sample(flags);
        frame.schema(&Snapshot {
            groups: vec![Group::new(1, "Kit.Group", 3).field(1, "Slot", 11)],
            guids: vec![Guid::new(37, 0, "Outer")],
        });
        let data = frame.encode();
        for len in 1..data.len() {
            let a = walk(&data[..len], flags).unwrap_err();
            let b = detailed(&data[..len], flags).unwrap_err();
            assert_eq!(a.to_string(), b.to_string(), "flags={flags} len={len}");
            assert_eq!(std::mem::discriminant(&a), std::mem::discriminant(&b));
        }
    }
    assert_eq!(walk(&[], 2).unwrap(), FrameWalk::default());
}

#[test]
fn frame_times_include_empty_frames_and_preserve_clock_regressions() {
    let mut data = Vec::new();
    for time in [
        0.5,
        2.5,
        1.0,
        f32::NAN,
        1.2,
        f32::NEG_INFINITY,
        f32::INFINITY,
    ] {
        let mut frame = Frame::new(time);
        if time != 0.5 {
            frame.packet([1]);
        }
        frame.write_to(&mut data);
    }
    let mut clocks = vec![];
    let summary =
        walk_frames_detailed(&data, Frame::new(0.).flags, &mut Registry::new(), |p, _| {
            clocks.push((p.frame.frame_index, p.packet.time_ms, p.frame.delta_ms));
            if !p.frame.time_seconds.is_finite() {
                assert_eq!(p.packet.time_ms, 0);
            }
        })
        .unwrap();
    assert_eq!(summary.frames, 7);
    assert_eq!(summary.packets, 6);
    assert_eq!(summary.non_finite_times, 3);
    assert_eq!(
        summary.frame_times.unwrap(),
        FrameTimeRange::at(500).union(FrameTimeRange::at(2500))
    );
    assert_eq!(summary.frame_times.unwrap().single_ms(), None);
    assert_eq!(FrameTimeRange::at(2500).single_ms(), Some(2500));
    assert_eq!(
        clocks,
        [
            (1, 2500, Some(2000)),
            (2, 1000, Some(-1500)),
            (3, 0, None),
            (4, 1200, None),
            (5, 0, None),
            (6, 0, None)
        ]
    );
    for time in [-0.0005, -1., f32::MAX] {
        let frame = Frame::new(time);
        assert!(
            matches!(walk(&frame.encode(), frame.flags), Err(FrameError::TimeOutOfRange { seconds }) if seconds == time)
        );
    }
}

#[test]
fn live_exports_precede_packets_and_checkpoint_registries_stay_isolated() {
    let schema = Snapshot {
        groups: vec![Group::new(4, "FX", 3).field(1, "Old", 13)],
        guids: vec![Guid::new(5, 0, "Class")],
    };
    let mut bytes = Vec::new();
    let mut f = Frame::new(1.);
    f.schema(&schema).write_to(&mut bytes);
    let mut f = Frame::new(1.);
    f.commands.push(export_field(4, 2, "Second"));
    f.packet([1]).packet([1]).write_to(&mut bytes);
    f.commands[0] = export_field(4, 1, "New");
    f.packets.pop();
    f.write_to(&mut bytes);
    let mut reg = Registry::new();
    let mut exports = Vec::new();
    let mut names = Vec::new();
    walk_frames_with_exports(
        &bytes,
        f.flags,
        &mut reg,
        |e| {
            exports.push((
                e.frame_index,
                e.first_packet_index,
                e.command.command_index,
                e.command.field.map(|v| v.handle),
            ));
            assert_eq!(e.time_ms, 1000);
        },
        |p, reg| {
            let s = reg.packet_schema();
            assert_eq!(s.guid(5), Some(("Class", None)));
            assert_eq!(s.field("FX", 0), None);
            assert_eq!(s.field("FX", 2).unwrap().0, "Second");
            names.push(s.field("FX", 1).unwrap().0.to_string());
            if p.packet.packet_index == 0 {
                reg.set_net_guid_path(11, "Incremental", None).unwrap();
            } else {
                assert_eq!(s.guid(11), Some(("Incremental", None)));
            }
        },
    )
    .unwrap();
    assert_eq!(
        exports,
        [
            (0, 0, 0, None),
            (0, 0, 1, Some(1)),
            (1, 0, 0, Some(2)),
            (2, 2, 0, Some(1))
        ]
    );
    assert_eq!(names, ["Old", "Old", "New"]);

    let saved = schema.encode(&Frame::new(1.).packet([1]).encode());
    let mut isolated = Registry::new();
    let t = read_checkpoint_tables(&saved, &mut isolated).unwrap();
    let counts = iter_demo_frames(&saved[t.frame_offset..], f.flags, &mut isolated, |p, r| {
        assert_eq!(p.packet_index, 0);
        let view = r.packet_schema();
        assert_eq!(view.field("FX", 1), Some(("Old", 13)));
        assert!(view.field("FX", 2).is_none());
        assert!(view.guid(11).is_none());
    })
    .unwrap();
    assert_eq!(counts, (1, 1));
}

#[test]
fn packet_extent_and_quota_errors_keep_their_types() {
    let mut prefix = Frame::new(0.);
    prefix.flags = 2;
    let mut prefix = prefix.encode();
    prefix.truncate(prefix.len() - 4);
    let probe = |size: i32| {
        let mut body = prefix.clone();
        add_i32(&mut body, size);
        body.extend([1, 2]);
        walk_demo_frames(&body, 2, &mut Registry::new(), |_, _| {
            panic!("bad packet reached consumer")
        })
        .unwrap_err()
    };
    assert!(matches!(
        probe(-42),
        FrameError::NegativePacketSize { size: -42 }
    ));
    assert!(matches!(
        probe(3),
        FrameError::Truncated {
            context: "packet data",
            needed: 3,
            available: 2
        }
    ));
    assert!(matches!(
        probe(MAX_PACKET_SIZE_BYTES + 1),
        FrameError::PacketTooLarge {
            size: 2049,
            max: 2048
        }
    ));
    let mut ok = Frame::new(1.);
    ok.packet(vec![1; MAX_PACKET_SIZE_BYTES as usize]);
    assert_eq!(walk(&ok.encode(), ok.flags).unwrap().packets, 1);
    let mut f = Frame::new(0.);
    f.commands = Group::new(1, "X", 4).commands();
    let mut registry = Registry::with_limits(SchemaLimits::default().with_max_field_slots(3));
    let err = walk_demo_frames(&f.encode(), f.flags, &mut registry, |_, _| {}).unwrap_err();
    assert!(matches!(
        err,
        FrameError::Schema(SchemaError::ResourceLimit {
            requested: 4,
            limit: 3,
            ..
        })
    ));
    let Fault::Frame(source) = Fault::from(err) else {
        panic!("lost frame source")
    };
    assert!(source.downcast_ref::<FrameError>().is_some());
}

#[test]
fn external_length_overflow_never_wraps_and_level_names_are_validated() {
    let mut bytes = vec![0; 12];
    bytes.extend(u64::MAX.to_le_bytes());
    bytes.extend([0; 4]);
    let err = walk(&bytes, 8).unwrap_err();
    assert!(matches!(err, FrameError::Bit(_)));
    assert!(err.to_string().contains(&u64::MAX.to_string()));
    for accepted in [false, true] {
        let len = MAX_ARCHIVE_FSTRING_BYTES as usize - usize::from(accepted);
        let mut bytes = vec![0; 10];
        add_int_packed(&mut bytes, 1);
        add_fstring(&mut bytes, &"a".repeat(len));
        bytes.extend([0; 14]);
        assert_eq!(walk(&bytes, 2).is_ok(), accepted);
        assert_eq!(detailed(&bytes, 2).is_ok(), accepted);
    }
}
