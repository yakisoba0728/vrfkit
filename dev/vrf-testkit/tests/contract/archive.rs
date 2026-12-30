#![forbid(unsafe_code)]

use super::Bytes;
use vrf_testkit::checksum::crc32;
use vrf_testkit::event::{Event, EventKind};
use vrf_testkit::mermaid::{BLOCK, Mermaid, stored_archive};
use vrf_testkit::replay::*;
use vrf_testkit::{
    Build, Header, Info, Replay, chunk, header_payload, header_payload_for_branch, replay_info,
    replay_preamble,
};

#[test]
fn default_preamble_matches_the_frozen_layout() {
    let info = replay_info(&Info::default());
    let header = header_payload();
    let bytes = replay_preamble();
    assert_eq!((info.len(), crc32(&info)), (78, 0x19a2_172b));
    assert_eq!((header.len(), crc32(&header)), (185, 0xe654_af37));
    assert_eq!((bytes.len(), crc32(&bytes)), (271, 0x1ccd_c00e));
    assert_eq!(bytes, [info, chunk(0, &header)].concat());
    assert_eq!(bytes, Replay::default().finish());
}

#[test]
fn custom_info_flags_and_header_tables_have_independent_lengths() {
    let info = Info {
        file_version: 7,
        custom_versions: vec![([7, 8, 9, 10], -1)],
        duration_ms: 123,
        friendly_name: "test",
        network_version: 99,
        changelist: 456,
        timestamp: -2,
        live: true,
        compressed: false,
        encrypted: true,
        encryption_key: &[0; 3],
        ..Info::default()
    };
    let buf = replay_info(&info);
    let mut r = Bytes(&buf);
    for word in [0x43f4_efdd, 7, 1, 7, 8, 9, 10, u32::MAX, 123, 99, 456] {
        assert_eq!(r.word(), word);
    }
    assert_eq!(r.text(), "test");
    assert_eq!(r.word(), 1);
    assert_eq!(r.take(8), (-2i64).to_le_bytes());
    assert_eq!((r.word(), r.word()), (0, 1));
    assert_eq!(r.blob(), [0; 3]);
    r.done();

    let raw = header_payload_for_branch("synthetic", 2, &[9, 8, 7]);
    let mut h = Bytes(&raw);
    h.take(8);
    assert_eq!(h.word(), 2);
    assert_eq!(h.take(40), [0; 40]);
    h.take(3 * 4 + 16 + 6 + 4);
    assert_eq!(h.text(), "synthetic");
    assert_eq!(h.take(3), [9, 8, 7]);
    assert_eq!(h.word(), 1001);
    assert_eq!(&header_payload_for_branch("", -1, &[])[8..12], &[255; 4]);
}

#[test]
fn all_profiles_choose_their_header_family_without_guessing_a_branch() {
    for (i, &build) in Build::ALL.iter().enumerate() {
        let bytes = Header::for_build(build).payload();
        let mut header = Bytes(&bytes);
        assert_eq!(header.word(), 0x2cf5_a13d);
        assert_eq!(header.word(), 19);
        assert_eq!(header.word(), 0);
        header.take(28);
        let major = u16::from_le_bytes(header.take(2).try_into().unwrap());
        let minor = u16::from_le_bytes(header.take(2).try_into().unwrap());
        header.take(6);
        let branch = header.text();
        assert_eq!(branch, build.branch());
        assert!(branch.ends_with(&format!("-{major}.{minor:02}")));
        if i >= 12 {
            assert_eq!(header.text(), "18");
        }
        assert_eq!(header.word(), 1001);
    }
}

#[test]
fn data_checkpoint_and_event_keep_physical_order_and_outer_trailing_bytes() {
    let f = frame(1.25, &[(9, 127)], 2, &[&[1]]);
    let plain = checkpoint_tables(&f);
    let e = Event {
        id: "custom".into(),
        group: "other".into(),
        metadata: "extra".into(),
        time1: 23,
        time2: 41,
        payload: vec![10, 20],
    };
    let mut replay = Replay::default();
    replay
        .data(5, 10, &f)
        .event(&e)
        .push_chunk(2, &checkpoint(2, &plain, 3));
    let bytes = replay.finish();
    let mut chunks = Bytes(bytes.strip_prefix(replay_preamble().as_slice()).unwrap());
    let mut data = chunks.chunk(1);
    assert_eq!((data.word(), data.word()), (5, 10));
    assert_eq!((data.word(), data.word()), (f.len() as u32, f.len() as u32));
    assert_eq!(data.take(f.len()), f);
    data.done();
    let mut event = chunks.chunk(3);
    assert_eq!(
        (event.text(), event.text(), event.text()),
        ("custom", "other", "extra")
    );
    assert_eq!((event.word(), event.word()), (23, 41));
    assert_eq!(event.blob(), [10, 20]);
    event.done();
    let mut saved = chunks.chunk(2);
    assert_eq!(
        (saved.text(), saved.text(), saved.text()),
        ("checkpoint2", "checkpoint", "3")
    );
    assert_eq!((saved.word(), saved.word()), (3000, 3000));
    assert_eq!(saved.blob(), plain);
    assert_eq!(saved.take(3), [0xcd; 3]);
    saved.done();
    chunks.done();
}

#[test]
fn stored_stream_ends_at_the_last_declared_output_byte() {
    for len in [0, 1, BLOCK - 1, BLOCK, BLOCK + 1, 2 * BLOCK, 2 * BLOCK + 3] {
        let bytes: Vec<u8> = (0..len).map(|i| (i ^ (i >> 18)) as u8).collect();
        let raw = stored_archive(&bytes);
        let mut outer = Bytes(&raw);
        assert_eq!(outer.word(), len as u32);
        let mut encoded = Bytes(outer.blob());
        outer.done();
        for block in bytes.chunks(BLOCK) {
            assert_eq!(encoded.take(2), [0xcc, 10]);
            assert_eq!(encoded.take(block.len()), block);
        }
        encoded.done();

        let kraken = vrf_testkit::archive_with_unread_input(&bytes, 3);
        let mut outer = Bytes(&kraken);
        assert_eq!(outer.word(), len as u32);
        let mut encoded = Bytes(outer.blob());
        outer.done();
        if bytes.is_empty() {
            assert_eq!(encoded.take(2), [0x4c, 6]);
        }
        for block in bytes.chunks(BLOCK) {
            assert_eq!(encoded.take(2), [0x4c, 6]);
            assert_eq!(encoded.take(block.len()), block);
        }
        assert_eq!(encoded.take(3), [0xab; 3]);
        encoded.done();
    }
}

#[test]
fn compressed_replay_applies_oodle_to_both_data_and_checkpoints() {
    let build = Build::V1311;
    let mut replay = Replay::stored(build);
    let frame = frame(0.5, &[], 0, &[]);
    let snapshot = checkpoint_tables(&frame);
    replay.data(0, 500, &frame).checkpoint(0, 500, &snapshot);
    let encoded = replay.finish();
    let mut chunks = Bytes(&encoded[Replay::stored(build).finish().len()..]);
    let mut data = chunks.chunk(1);
    data.take(8);
    let size = data.word();
    assert_eq!(data.word(), frame.len() as u32);
    assert_eq!(data.take(size as usize), stored_archive(&frame));
    data.done();
    let mut cp = chunks.chunk(2);
    for _ in 0..3 {
        cp.text();
    }
    cp.take(8);
    assert_eq!(cp.blob(), stored_archive(&snapshot));
    cp.done();
    chunks.done();
}

#[test]
fn mixed_mermaid_runs_and_malformed_extents_are_directly_controllable() {
    let mut m = Mermaid::new();
    m.rle(BLOCK, 0x55, true).copy_previous(100, 8);
    let mut raw = Bytes(&m.bytes);
    assert_eq!(raw.take(5), [0x8c, 10, 0, 0, 11]);
    for _ in 0..2 {
        assert_eq!(raw.take(6), [0x37, 255, 252, 0, 1, 0x55]);
    }
    assert_eq!(raw.take(8), [0x0c, 10, 0, 0, 17, 0x88, 0, 15]);
    assert_eq!(raw.take(7), [0, 0, 0, 0, 0, 1, 1]);
    assert_eq!(raw.take(8), [1, 0, 8, 0, 0, 0, 0, 9]);
    raw.done();

    let mut invalid = Mermaid::new();
    invalid
        .fill(0x10, true)
        .custom([0x0c, 0x8a], 0x03ffff, &[])
        .raw(&[0xcc]);
    let archive = invalid.archive(BLOCK + 1);
    let mut r = Bytes(&archive);
    assert_eq!(r.word(), (BLOCK + 1) as u32);
    assert_eq!(
        r.blob(),
        [0x8c, 10, 7, 255, 255, 16, 12, 0x8a, 3, 255, 255, 0xcc]
    );
    r.done();
}

#[test]
fn known_groups_carry_exact_tags_metadata_clock_and_word_counts() {
    use EventKind::*;
    for (kind, group, metadata, tag, words, label) in [
        (
            RoundStarted(5),
            "roundStarted",
            "5",
            2,
            &[5][..],
            "RoundStart",
        ),
        (SwitchTeams(5), "switchTeams", "5", 3, &[5], "SwitchTeams"),
        (SpikePlanted, "spikePlanted", "", 4, &[], "SpikePlanted"),
        (SpikeDefused, "spikeDefused", "", 5, &[], "SpikeDefused"),
        (SpikeExploded, "spikeExploded", "", 6, &[], "SpikeExploded"),
        (
            CharacterDeath {
                instigator: 0,
                victim: 54,
            },
            "characterDeath",
            "",
            8,
            &[0, 54],
            "CharacterDeath",
        ),
        (
            CharacterUltimateUsed(54),
            "characterUltimateUsed",
            "",
            11,
            &[54],
            "CharacterUltimateUsed",
        ),
        (Bookmark, "bookmark", "", 12, &[], "Bookmark"),
    ] {
        let bytes = kind.at(1250).chunk();
        let mut outer = Bytes(&bytes);
        let mut event = outer.chunk(3);
        outer.done();
        assert!(!event.text().is_empty());
        assert_eq!((event.text(), event.text()), (group, metadata));
        assert_eq!((event.word(), event.word()), (1250, 1250));
        let mut body = Bytes(event.blob());
        event.done();
        assert_eq!(body.word(), tag);
        for &n in words {
            assert_eq!(body.word(), n);
        }
        if kind == Bookmark {
            assert_eq!(
                body.text().split('-').map(str::len).collect::<Vec<_>>(),
                [8, 4, 4, 4, 12]
            );
        }
        assert_eq!(body.text(), format!("EReplayEventGroup::{label}"));
        assert_eq!(body.word(), 1.25f32.to_bits());
        body.done();
    }
}
