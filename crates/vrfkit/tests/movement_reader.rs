//! Synthetic movement through the real public Reader and partial-bunch path.

#![forbid(unsafe_code)]

mod common;

use std::convert::Infallible;

use common::*;
use vrfkit::{
    CheckpointEvent, FieldRecord, MovementProvenance, MovementRecord, MovementWire, ReadOptions,
    ReplayEvent, ReplayReader, ReplayRecords, ReplaySummary, ValidationVerdict,
};

const ACTOR: u32 = 3;
const CHARACTER: u32 = 54;
const RPC: &str = "ReplaysClientReceiveRemoteCharacterUpdatesSingleArrayNoAutonomous";
const CLASS: &str = "/Script/Test.ReaderMovement";

fn movement_rpc(input_body: &[bool]) -> BitWriter {
    let mut data = BitWriter::new();
    data.u8(0x52);
    for index in 0..2 {
        data.bits(index + 1, 3)
            .bit(true)
            .u8(16 + 2 * index as u8)
            .u8(3)
            .u8(1 + 2 * index as u8)
            .u16(32_768)
            .u16(65_535 - index as u16)
            .u16(32_768)
            .int_packed(500 + index as u32)
            .serialized_int(0, 128)
            .f32(1.0 + index as f32)
            .f32(-2.0)
            .f32(3.0)
            .bit(index == 1);
        if index == 1 {
            data.u8(7);
        }
        data.bit(index == 0)
            .u16(8_192)
            .u16(16_384)
            .bit(index == 1)
            .serialized_int(0, 128)
            .f32(4.0)
            .f32(5.0)
            .f32(6.0)
            .bit(false);
    }
    data.bits(0, 3);
    // The input end is absolute within the native component.
    let input_end = data.len() + 16 + 8 + input_body.len();
    data.u16(input_end as u16)
        .u8(0xA3)
        .extend_bits(input_body)
        .u8(0xA4);
    let unused = (8 - data.len() % 8) % 8;
    data.repeat(false, unused);
    let mut component = BitWriter::new();
    component
        .i32((data.len() / 8) as i32)
        .extend_bits(&data)
        .u8(unused as u8);
    let mut update = BitWriter::new();
    update
        .int_packed(3)
        .int_packed(32)
        .u32(CHARACTER)
        .int_packed(4)
        .int_packed(component.bit_len())
        .extend_bits(&component)
        .int_packed(0);
    let mut array = BitWriter::new();
    array
        .int_packed(8)
        .int_packed(5)
        .extend_bits(&update)
        .int_packed(0);
    let mut rpc = BitWriter::new();
    rpc.bit(false)
        .int_packed(2)
        .int_packed(array.bit_len())
        .extend_bits(&array)
        .int_packed(0);
    rpc
}

fn content_block(input_body: &[bool]) -> BitWriter {
    let rpc = movement_rpc(input_body);
    let mut plain = BitWriter::new();
    plain
        .serialized_int(0, 2)
        .int_packed(rpc.bit_len())
        .extend_bits(&rpc);
    // Empty RPCs advance nine bits, reaching every residue modulo 64.
    while plain.len() % 64 != 0 {
        plain.serialized_int(0, 2).int_packed(0);
    }
    actor_block(&plain, ACTOR)
}

fn replay(input_body: &[bool]) -> Vec<u8> {
    let block = content_block(input_body);
    let mut opened = BitWriter::new();
    opened.int_packed(ACTOR).extend_bits(&block);
    // Skip packet IDs without breaking the channel sequence, then send a complete bunch.
    let packets = [
        reliable_packet(2, &opened[..8], true, Some((true, false))),
        vec![1],
        reliable_packet(2, &opened[8..16], false, Some((false, false))),
        vec![1],
        vec![1],
        reliable_packet(2, &opened[16..], false, Some((false, true))),
        reliable_packet(2, &block, false, None),
    ];
    let refs: Vec<_> = packets.iter().map(Vec::as_slice).collect();
    // The optional one-bit fast-forward flag is absent in this schema.
    let frames = actor_frame(
        1.25,
        &[
            declare_export_group(7, &format!("{CLASS}_ClassNetCache"), 1),
            export_field_with_checksum(7, 0, RPC, 1_292_596_038),
            declare_export_group(
                8,
                &format!("/Script/ShooterGame.ReplayPlayerController:{RPC}"),
                6,
            ),
            export_field_with_checksum(8, 1, "RemoteCharacterUpdates", 3_517_287_995),
            export_field_with_checksum(8, 2, "ShooterCharacterNetGuidValue", 1_346_155_746),
            export_field_with_checksum(8, 3, "ComponentDataStream", 639_077_222),
        ],
        ACTOR,
        CLASS,
        &refs,
    );
    replay_frames(&frames)
}

#[derive(Default, Debug, PartialEq)]
struct Pass {
    fields: Vec<FieldRecord>,
    moves: Vec<(MovementRecord, MovementProvenance)>,
}

impl Pass {
    fn record(&mut self, batch: ReplayRecords<'_>) {
        assert!(batch.movement_wire.is_none());
        assert_eq!(batch.movement.len(), batch.movement_provenance.len());
        assert_eq!(batch.movement.len() as u64, batch.movement_count);
        self.moves.extend(
            batch
                .movement
                .iter()
                .copied()
                .zip(batch.movement_provenance.iter().copied()),
        );
        self.fields.extend_from_slice(batch.fields);
    }

    fn check_unresolved(&self) {
        let rpc = movement_rpc(&[true]);
        let expected = pack(&rpc);
        let mut count = 0;
        for field in &self.fields {
            if field.field_name.as_deref() == Some(RPC) && field.bit_count > 0 {
                assert_eq!(field.bit_count, rpc.bit_len());
                assert_eq!(field.raw_bits.as_deref(), Some(expected.as_slice()));
                count += 1;
            }
        }
        assert_eq!(count, 2);
        assert_eq!(self.moves.len(), 4);
    }
}

fn read_main(input: &[bool]) -> (Pass, ReplaySummary) {
    let mut observed = Pass::default();
    let mut movement_batches = 0;
    let summary = ReplayReader::new()
        .read(&replay(input), |event| {
            if let ReplayEvent::Records(batch) = event {
                observed.record(batch);
                movement_batches += usize::from(!batch.movement.is_empty());
            }
            Ok::<(), Infallible>(())
        })
        .unwrap();
    assert_eq!(movement_batches, 2);
    assert_eq!(summary.movement_rows, 4);
    assert_eq!(observed.moves.len(), 4);
    assert_eq!(summary.packets, 7);
    assert_eq!(summary.network.partial_completed, 1);
    assert_eq!(summary.network.partial_errors, 0);
    assert_eq!(summary.network.lost_content_blocks(), 0);
    assert_eq!(summary.block_verdict(), ValidationVerdict::Passed);
    (observed, summary)
}

#[test]
fn reader_delivers_paired_movement_provenance_after_real_partial_reassembly() {
    let (pass, summary) = read_main(&[]);
    assert_eq!(summary.decode_counters["movement_rpc_errors"], 0);
    for (index, (movement, provenance)) in pass.moves.iter().enumerate() {
        let move_index = (index % 2) as u32;
        let completion = if index < 2 { 5 } else { 6 };
        let initial = if index < 2 { 0 } else { 6 };
        let source = provenance.source.expect("real framing supplies a source");
        assert_eq!(movement.packet_id, completion);
        assert_eq!(movement.character_net_guid, CHARACTER);
        assert_eq!(movement.timestamp, 500 + move_index);
        assert_eq!(movement.pos_x, 1.0 + move_index as f32);
        assert_eq!((movement.pos_y, movement.pos_z), (-2.0, 3.0));
        assert_eq!(
            (movement.vel_x, movement.vel_y, movement.vel_z),
            (4.0, 5.0, 6.0)
        );
        assert_eq!((movement.yaw, movement.pitch), (90.0, 45.0));
        assert_eq!(movement.movement_state, 3);
        assert_eq!(source.initial_packet_id, initial);
        assert_eq!(source.completion_packet_id, completion);
        assert_eq!(source.actor_net_guid, ACTOR);
        assert_eq!(source.object_net_guid, None);
        assert_eq!(source.channel_index, 2);
        assert_eq!(source.bunch_index, if index < 2 { 2 } else { 3 });
        assert_eq!(source.block_index, 0);
        assert_eq!(source.rpc_index, 0);
        assert_eq!(source.rpc_handle, 0);
        assert_eq!(provenance.array_ordinal, 0);
        assert_eq!(provenance.update_ordinal, 0);
        assert_eq!(provenance.update_index, 4);
        assert_eq!(provenance.component_ordinal, 0);
        assert_eq!(provenance.move_index, move_index);
    }
}

#[test]
fn reader_preserves_the_whole_rpc_when_input_component_body_is_unresolved() {
    let (pass, summary) = read_main(&[true]);
    pass.check_unresolved();
    assert_eq!(summary.decode_counters["movement_rpc_errors"], 2);
}

fn with_snapshots(main: Vec<u8>) -> Vec<u8> {
    let preamble = vrf_container::parse_preamble(&main).unwrap();
    let mut chunks = vrf_container::ChunkIterator::new(&main, preamble.remaining_offset);
    let data = chunks.next_chunk().unwrap().unwrap();
    let payload = &main[data.data_offset..][..data.size_in_bytes as usize];
    let (frames, unread) =
        vrf_container::decompress_replay_data_with_trailing(payload, false, false).unwrap();
    assert_eq!(unread, 0);
    let mut combined = main;
    for index in 0..2 {
        combined.extend(chunk(2, &checkpoint(index, &checkpoint_tables(&frames), 0)));
    }
    combined
}

fn check_move_wire(batch: ReplayRecords<'_>, enabled: bool) {
    let Some(wire) = batch.movement_wire else {
        assert!(!enabled);
        return;
    };
    assert!(enabled);
    assert_eq!(wire.len(), batch.movement.len());
    assert_eq!(wire.len(), batch.movement_provenance.len());
    for (i, raw) in wire.iter().enumerate() {
        let j = batch.movement_provenance[i].move_index;
        assert_eq!(batch.movement[i].timestamp, 500 + j);
        assert_eq!(
            *raw,
            MovementWire {
                rotation_input: 0x8000_ffff_8000 - (u64::from(j) << 16),
                rotation_yaw_multiplier: 16 + 2 * j as u8,
                unused_byte: 1 + 2 * j as u8,
                optional_byte: (j == 1).then_some(7),
                flag48: j == 0,
                variant1_flag: Some(j == 1),
            }
        );
    }
}

#[test]
fn movement_wire_is_optional_and_tracks_prefixes_in_each_pass() {
    for input in [&[][..], &[true][..]] {
        let data = with_snapshots(replay(input));
        let mut observations = Vec::new();
        for enabled in [false, true] {
            let options = ReadOptions::default()
                .with_movement_wire(true)
                .with_checkpoints(true)
                .with_movement_wire(enabled);
            let mut batches = Vec::new();
            let summary = ReplayReader
                .read_with_options(&data, options, |event| {
                    let batch = match event {
                        ReplayEvent::Records(rows) => rows,
                        ReplayEvent::Checkpoint(CheckpointEvent::Records { records, .. }) => {
                            records
                        }
                        _ => return Ok::<(), Infallible>(()),
                    };
                    check_move_wire(batch, enabled);
                    batches.push((
                        batch.fields.to_vec(),
                        batch.movement.to_vec(),
                        batch.movement_provenance.to_vec(),
                    ));
                    Ok(())
                })
                .unwrap();
            assert_eq!(
                (summary.movement_rows, summary.checkpoints.movement_rows),
                (4, 8)
            );
            assert_eq!(
                summary.decode_counters["movement_rpc_errors"],
                if input.is_empty() { 0 } else { 2 }
            );
            observations.push((batches, summary.decode_counters, summary.network.counters()));
        }
        assert_eq!(observations[0], observations[1]);
    }
}

#[test]
fn checkpoint_movement_keeps_provenance_raw_rpc_and_all_native_counters() {
    let combined = with_snapshots(replay(&[true]));
    let mut main = Pass::default();
    let mut snapshots = [Pass::default(), Pass::default()];
    let mut completed = Vec::new();
    let summary = ReplayReader
        .read_with_options(
            &combined,
            ReadOptions::default().with_checkpoints(true),
            |event| {
                match event {
                    ReplayEvent::Records(batch) => main.record(batch),
                    ReplayEvent::Checkpoint(CheckpointEvent::Records {
                        checkpoint,
                        records,
                        ..
                    }) => snapshots[checkpoint.identity.checkpoint_index as usize].record(records),
                    ReplayEvent::Checkpoint(CheckpointEvent::Summary(summary)) => {
                        completed.push(summary.clone())
                    }
                    _ => {}
                }
                Ok::<(), Infallible>(())
            },
        )
        .unwrap();
    main.check_unresolved();
    assert_eq!(summary.checkpoints.movement_rows, 8);
    check_diagnostic_counts(&combined, summary.checkpoints);
    assert_eq!(completed.len(), 2);
    for (index, snapshot) in snapshots.iter().enumerate() {
        assert_eq!(snapshot, &main);
        assert_eq!(completed[index].movement_rows, 4);
        assert_eq!(completed[index].decode_counters, summary.decode_counters);
        assert_eq!(
            completed[index].network.counters(),
            summary.network.counters()
        );
        assert_eq!(
            completed[index].decode_counters["movement_component_streams"],
            2
        );
    }
}

#[test]
fn count_only_preserves_every_prefix_field_and_checkpoint_total() {
    for input in [&[][..], &[true][..]] {
        let bytes = with_snapshots(replay(input));
        let mut reference = None;
        let base = ReadOptions::default().with_checkpoints(true);
        for (options, retained, wire) in [
            (base, true, false),
            (base.with_movement_rows(false), false, false),
            (
                base.with_movement_wire(true).with_movement_rows(false),
                false,
                false,
            ),
            (
                base.with_movement_rows(false).with_movement_wire(true),
                true,
                true,
            ),
            (
                base.with_movement_rows(false).with_movement_rows(true),
                true,
                false,
            ),
        ] {
            let mut batches = Vec::new();
            let mut moves = [0; 3];
            let mut snapshots = Vec::new();
            let summary = ReplayReader
                .read_with_options(&bytes, options, |event| {
                    let (scope, batch) = match event {
                        ReplayEvent::Records(batch) => (0, batch),
                        ReplayEvent::Checkpoint(CheckpointEvent::Records {
                            checkpoint,
                            records,
                            ..
                        }) => (1 + checkpoint.identity.checkpoint_index as usize, records),
                        ReplayEvent::Checkpoint(CheckpointEvent::Summary(snapshot)) => {
                            assert_eq!(snapshot.movement_rows, 4);
                            snapshots.push(format!("{snapshot:?}"));
                            return Ok::<_, Infallible>(());
                        }
                        _ => return Ok(()),
                    };
                    moves[scope] += batch.movement_count;
                    let n = if retained {
                        batch.movement_count as usize
                    } else {
                        0
                    };
                    assert_eq!(batch.movement.len(), n);
                    assert_eq!(batch.movement_provenance.len(), n);
                    check_move_wire(batch, wire);
                    batches.push((scope, batch.movement_count, batch.fields.to_vec()));
                    Ok(())
                })
                .unwrap();
            assert_eq!(moves, [4, 4, 4]);
            assert_eq!(summary.movement_rows, 4);
            assert_eq!(summary.checkpoints.movement_rows, 8);
            let observation = (batches, snapshots, format!("{summary:?}"));
            if let Some(expected) = &reference {
                assert_eq!(&observation, expected);
            } else {
                reference = Some(observation);
            }
        }
    }
}

#[cfg(feature = "export")]
fn with_roster(mut data: Vec<u8>, character: u32, subject: &str) -> Vec<u8> {
    const STATE: &str = "/Game/GameModes/Bomb/BombPlayerState.BombPlayerState_C";
    let mut plain = BitWriter::new();
    plain
        .bit(false)
        .int_packed(24)
        .int_packed(328)
        .fstring(subject)
        .int_packed(199)
        .int_packed(8)
        .int_packed(character)
        .int_packed(0);
    while plain.len() % 64 != 0 {
        plain.serialized_int(0, 2).int_packed(0);
    }
    let mut block = actor_block(&plain, 12);
    block[0] = true; // RepLayout before the empty calls
    let mut open = BitWriter::new();
    open.int_packed(12)
        .int_packed(5)
        .int_packed(0)
        .repeat(false, 4)
        .extend_bits(&block);
    let frames = actor_frame(
        1.5,
        &[
            declare_export_group(9, STATE, 199),
            export_field_with_checksum(9, 23, "Subject", 739_601_100),
            export_field_with_checksum(9, 198, "SpawnedCharacter", 1_413_303_948),
            declare_export_group(10, &format!("{STATE}_ClassNetCache"), 1),
            export_field(10, 0, "Empty"),
        ],
        5,
        STATE,
        &[&reliable_packet(4, &open, true, None)],
    );
    data.extend(chunk(1, &replay_data(&frames, frames.len())));
    data
}

#[test]
#[cfg(feature = "export")]
fn viewer_joins_a_later_roster_once_and_keeps_the_final_correction() {
    use vrfkit::vrfview::{Error, Options};
    let subject = [8, 4, 4, 4, 12].map(|n| "f".repeat(n)).join("-");
    let data = with_roster(with_snapshots(replay(&[])), CHARACTER, &subject);
    let (bundle, r) = Options::default().read(&data).unwrap();
    assert_eq!(r.skipped_checkpoint_chunks, 2);
    assert_eq!(r.movement_rows, 4);
    assert_eq!(bundle.counts()["movement"], 1);
    assert_eq!(bundle.layers()["ability"], "unavailable");
    assert_eq!(bundle.layers()["movement"], "present");
    assert_eq!(bundle.diagnostics()["duplicateTimes"], 3);
    let mut json = Vec::new();
    bundle.write_json(&mut json).unwrap();
    let parsed: serde_json::Value = serde_json::from_slice(&json).unwrap();
    assert_eq!(parsed["format"], "vrfview");
    assert_eq!(parsed["version"], 1);
    assert_eq!(
        parsed["players"],
        serde_json::json!([{"agent":null,"label":"Player 1","id":1,"team":null}])
    );
    assert_eq!(
        parsed["tracks"],
        serde_json::json!([{"p":1,"samples":[1250,2.0,-2.0,3.0,90.0,45.0]}])
    );
    assert_eq!(parsed["provenance"]["redacted"], true);
    let dir = scratch("vrfview", "join");
    let path = dir.join("input.vrf");
    std::fs::write(&path, &data).unwrap();
    let cli = vrfkit(&["vrfview", "--sample-hz=12", path_arg(&path)]);
    assert_eq!(cli.code, Some(0), "{}", cli.stderr);
    assert!(cli.stderr.is_empty());
    assert!(!cli.stdout.contains(&subject));
    assert!(!cli.stdout.contains(path_arg(&path)));
    json.push(b'\n');
    assert_eq!(cli.stdout.as_bytes(), json);
    let missing = with_roster(replay(&[]), CHARACTER + 2, &subject);
    assert!(matches!(
        Options::default().read(&missing),
        Err(vrfkit::ReadError::Consumer(Error::Movement))
    ));
}

#[cfg(feature = "export")]
#[test]
fn viewer_gzip_is_reproducible_anonymous_and_checks_the_trailer_and_flush() {
    use std::io::{self, Read, Write};
    use std::process::Command;
    let subject = [8, 4, 4, 4, 12].map(|n| "a".repeat(n)).join("-");
    let data = with_roster(replay(&[]), CHARACTER, &subject);
    let (bundle, _) = vrfkit::vrfview::Options::default().read(&data).unwrap();
    let dir = scratch("vrfview", "gzip");
    let path = dir.join("input.vrf");
    std::fs::write(&path, &data).unwrap();
    let mut compressed = Vec::new();
    bundle.write_gzip(&mut compressed).unwrap();
    let cli = Command::new(env!("CARGO_BIN_EXE_vrfkit"))
        .args(["vrfview", path_arg(&path), "--gzip"])
        .output()
        .unwrap();
    assert!(cli.status.success() && cli.stderr.is_empty());
    assert_eq!(cli.stdout, compressed);
    fn single_member(input: &[u8]) -> io::Result<String> {
        let mut member = flate2::bufread::GzDecoder::new(input);
        let header = member.header().unwrap();
        assert_eq!(header.mtime(), 0);
        assert_eq!(header.operating_system(), 255);
        assert_eq!(header.filename(), None);
        assert_eq!(header.comment(), None);
        assert_eq!(header.extra(), None);
        let mut plain = String::new();
        member.read_to_string(&mut plain)?;
        if !member.into_inner().is_empty() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(plain)
    }
    let plain = single_member(&compressed).unwrap();
    let mut expected = Vec::new();
    bundle.write_json(&mut expected).unwrap();
    expected.push(b'\n');
    assert_eq!(plain.as_bytes(), expected);
    assert_eq!(plain, vrfkit(&["vrfview", path_arg(&path)]).stdout);
    assert!(!plain.contains(&subject));
    let document: serde_json::Value = serde_json::from_str(&plain).unwrap();
    assert_eq!(document["format"], "vrfview");
    assert_eq!(document["version"], 1);
    assert_eq!(
        document["tracks"],
        serde_json::json!([
            {"p":1,"samples":[1250,2.0,-2.0,3.0,90.0,45.0]}
        ])
    );
    let counts = &document["provenance"]["counts"];
    assert_eq!(counts["movement"], 1);
    assert_eq!(counts["respawnPoses"], 0);
    for tail in [compressed.as_slice(), b"tail"] {
        let extra = [compressed.as_slice(), tail].concat();
        assert_eq!(
            single_member(&extra).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }
    let mut corrupt = compressed.clone();
    *corrupt.last_mut().unwrap() ^= 1;
    assert!(single_member(&corrupt).is_err());

    struct ShortWriter(Vec<u8>, usize);
    impl Write for ShortWriter {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if self.0.len() >= self.1 {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            let n = bytes.len().min(3).min(self.1 - self.0.len());
            self.0.extend_from_slice(&bytes[..n]);
            Ok(n)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut short = ShortWriter(Vec::new(), usize::MAX);
    bundle.write_gzip(&mut short).unwrap();
    assert_eq!(short.0, compressed);
    let mut broken = ShortWriter(Vec::new(), compressed.len() / 2);
    assert_eq!(
        bundle.write_gzip(&mut broken).unwrap_err().kind(),
        io::ErrorKind::BrokenPipe
    );
    assert_eq!(broken.0, compressed[..compressed.len() / 2]);

    struct FailingWriter(usize);
    impl Write for FailingWriter {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            let n = self.0.min(data.len());
            self.0 -= n;
            Ok(n)
        }
        fn flush(&mut self) -> io::Result<()> {
            Err(io::Error::other("flush failed"))
        }
    }
    for limit in [0, compressed.len() - 1] {
        assert_eq!(
            bundle.write_gzip(FailingWriter(limit)).unwrap_err().kind(),
            io::ErrorKind::WriteZero
        );
    }
    assert_eq!(
        bundle
            .write_gzip(FailingWriter(usize::MAX))
            .unwrap_err()
            .to_string(),
        "flush failed"
    );
}

#[cfg(feature = "export")]
#[test]
fn viewer_staged_output_matches_binary_pipes_and_replaces_only_on_request() {
    use std::fs;
    use std::process::Command;
    let dir = scratch("vrfview", "private-canary");
    let subject = [8, 4, 4, 4, 12].map(|n| "b".repeat(n)).join("-");
    let source = dir.join("-source-canary");
    let name = "bundle-canary.json.gz";
    let dest = dir.join(name);
    let data = with_roster(replay(&[]), CHARACTER, &subject);
    fs::write(&source, &data).unwrap();
    for (rate, gzip) in [(0, false), (12, true), (1000, false)] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_vrfkit"));
        command
            .current_dir(&dir)
            .args(["vrfview", path_arg(&source)])
            .arg(format!("--sample-hz={rate}"));
        if gzip {
            command.arg("--gzip");
        }
        let pipe = command.output().unwrap();
        assert!(pipe.status.success() && pipe.stderr.is_empty());
        assert_eq!(pipe.stdout.starts_with(b"\x1f\x8b"), gzip);
        if rate == 0 {
            command.arg(format!("--out={name}"));
        } else {
            command.args(["--out", name]);
            let before = fs::read(&dest).unwrap();
            let denied = command.output().unwrap();
            assert_eq!(denied.status.code(), Some(1));
            assert!(denied.stdout.is_empty());
            assert_eq!(
                denied.stderr,
                b"error: --out already exists, use --force to replace a regular file\n"
            );
            assert_eq!(fs::read(&dest).unwrap(), before);
            command.arg("--force");
        }
        let published = command.output().unwrap();
        assert!(published.status.success(), "{:?}", published.stderr);
        assert!(published.stdout.is_empty() && published.stderr.is_empty());
        let written = fs::read(&dest).unwrap();
        assert_eq!(written, pipe.stdout);
        let text = if gzip {
            use std::io::Read;
            let mut member = flate2::bufread::GzDecoder::new(&written[..]);
            assert_eq!(member.header().unwrap().filename(), None);
            let mut json = String::new();
            member.read_to_string(&mut json).unwrap();
            assert!(member.into_inner().is_empty());
            json
        } else {
            String::from_utf8(written).unwrap()
        };
        assert!(text.ends_with('\n'));
        assert!(!text.contains("canary") && !text.contains(&subject));
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&text).unwrap()["provenance"]["sampleHz"],
            rate
        );
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
    }

    let prior = fs::read(&dest).unwrap();
    let mut truncated = data;
    truncated.extend(chunk(1, &[0; 24]));
    truncated.pop();
    fs::write(&source, truncated).unwrap();
    let failed = vrfkit(&[
        "vrfview",
        "--out",
        path_arg(&dest),
        "--force",
        "--gzip",
        "--",
        path_arg(&source),
    ]);
    assert_eq!(failed.code, Some(1));
    assert!(failed.stdout.is_empty() && !failed.stderr.contains("canary"));
    assert_eq!(fs::read(&dest).unwrap(), prior);
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
}
