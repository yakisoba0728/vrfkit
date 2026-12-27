//! Synthetic movement through the real public Reader and partial-bunch path.

#![forbid(unsafe_code)]

mod common;

use std::convert::Infallible;

use common::*;
use vrfkit::{
    CheckpointEvent, MovementWire, ReadOptions, ReplayEvent, ReplayReader, ReplayRecords,
    ValidationVerdict,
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
    // Native component envelope: movement, the absolute input-section end,
    // and the component headers with an optional unresolved input body.
    // No replay bytes are embedded.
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
    // Empty RPCs are legal and emit no movement. Nine bits per record can
    // reach any residue modulo64, so the inverse only needs one word width.
    while plain.len() % 64 != 0 {
        plain.serialized_int(0, 2).int_packed(0);
    }
    actor_block(&plain, ACTOR)
}

fn replay(input_body: &[bool]) -> Vec<u8> {
    let block = content_block(input_body);
    let mut opened = BitWriter::new();
    opened.int_packed(ACTOR).extend_bits(&block);
    // Empty packets create non-adjacent fragment IDs without changing the
    // reliable sequence on channel2. An ordinary packet then checks reset.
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
    let mut result = replay_preamble();
    result.extend(chunk(1, &replay_data(&frames, frames.len())));
    result
}

#[test]
fn reader_delivers_paired_movement_provenance_after_real_partial_reassembly() {
    let data = replay(&[]);
    let mut observed = Vec::new();
    let mut movement_batches = 0;
    let summary = ReplayReader::new()
        .read(&data, |event| {
            if let ReplayEvent::Records(batch) = event {
                assert!(batch.movement_wire.is_none());
                assert_eq!(batch.movement.len(), batch.movement_provenance.len());
                if !batch.movement.is_empty() {
                    movement_batches += 1;
                }
                for (movement, provenance) in batch.movement.iter().zip(batch.movement_provenance) {
                    observed.push((*movement, *provenance));
                }
            }
            Ok::<(), Infallible>(())
        })
        .unwrap();
    assert_eq!(movement_batches, 2);
    assert_eq!(summary.movement_rows, 4);
    assert_eq!(observed.len(), 4);
    assert_eq!(summary.packets, 7);
    assert_eq!(summary.network.partial_completed, 1);
    assert_eq!(summary.network.partial_errors, 0);
    assert_eq!(summary.network.lost_content_blocks(), 0);
    assert_eq!(summary.decode_counters["movement_rpc_errors"], 0);
    assert_eq!(summary.block_verdict(), ValidationVerdict::Passed);
    for (index, (movement, provenance)) in observed.iter().enumerate() {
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
    let input_body = [true];
    let rpc = movement_rpc(&input_body);
    let expected_raw = pack(&rpc);
    let data = replay(&input_body);
    let mut fields = Vec::new();
    let mut movement_rows = 0;
    let summary = ReplayReader::new()
        .read(&data, |event| {
            if let ReplayEvent::Records(batch) = event {
                assert_eq!(batch.movement.len(), batch.movement_provenance.len());
                movement_rows += batch.movement.len();
                fields.extend(
                    batch
                        .fields
                        .iter()
                        .filter(|field| {
                            field.field_name.as_deref() == Some(RPC) && field.bit_count > 0
                        })
                        .cloned(),
                );
            }
            Ok::<(), Infallible>(())
        })
        .unwrap();

    // Both the reassembled RPC and the later ordinary RPC keep their decoded
    // movement prefix plus every original raw bit of the unsupported body.
    assert_eq!(movement_rows, 4);
    assert_eq!(fields.len(), 2);
    for field in fields {
        assert_eq!(field.bit_count, rpc.bit_len());
        assert_eq!(field.raw_bits.as_deref(), Some(expected_raw.as_slice()));
    }
    assert_eq!(summary.movement_rows, 4);
    assert_eq!(summary.decode_counters["movement_rpc_errors"], 2);
    assert_eq!(summary.network.lost_content_blocks(), 0);
    assert_eq!(summary.network.partial_errors, 0);
    assert_eq!(summary.block_verdict(), ValidationVerdict::Passed);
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
                    batches.push(format!(
                        "{:?} {:?} {:?}",
                        batch.fields, batch.movement, batch.movement_provenance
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
    let mut main_moves = Vec::new();
    let mut checkpoint_moves = [Vec::new(), Vec::new()];
    let mut main_fields = Vec::new();
    let mut checkpoint_fields = [Vec::new(), Vec::new()];
    let mut completed = Vec::new();
    let summary = ReplayReader
        .read_with_options(
            &combined,
            ReadOptions::default().with_checkpoints(true),
            |event| {
                match event {
                    ReplayEvent::Records(batch) => {
                        main_moves.extend(
                            batch
                                .movement
                                .iter()
                                .zip(batch.movement_provenance)
                                .map(|(a, b)| (*a, *b)),
                        );
                        main_fields.extend_from_slice(batch.fields);
                    }
                    ReplayEvent::Checkpoint(CheckpointEvent::Records {
                        checkpoint,
                        records,
                        ..
                    }) => {
                        let index = checkpoint.identity.checkpoint_index as usize;
                        assert_eq!(records.movement.len(), records.movement_provenance.len());
                        checkpoint_moves[index].extend(
                            records
                                .movement
                                .iter()
                                .zip(records.movement_provenance)
                                .map(|(a, b)| (*a, *b)),
                        );
                        checkpoint_fields[index].extend_from_slice(records.fields);
                    }
                    ReplayEvent::Checkpoint(CheckpointEvent::Summary(summary)) => {
                        completed.push(summary.clone())
                    }
                    _ => {}
                }
                Ok::<(), Infallible>(())
            },
        )
        .unwrap();
    assert_eq!(main_moves.len(), 4);
    // Exact raw rows, so the checkpoint equality below carries preservation
    // into both snapshots instead of comparing two equally lossy passes.
    let rpc = movement_rpc(&[true]);
    let expected_raw = pack(&rpc);
    let raw_rpcs: Vec<_> = main_fields
        .iter()
        .filter(|field| field.field_name.as_deref() == Some(RPC) && field.bit_count > 0)
        .collect();
    assert_eq!(
        raw_rpcs.len(),
        2,
        "unresolved input body must retain raw RPCs"
    );
    for field in raw_rpcs {
        assert_eq!(field.bit_count, rpc.bit_len());
        assert_eq!(field.raw_bits.as_deref(), Some(expected_raw.as_slice()));
    }
    assert_eq!(summary.checkpoints.movement_rows, 8);
    check_diagnostic_counts(&combined, summary.checkpoints);
    assert_eq!(completed.len(), 2);
    for index in 0..2 {
        assert_eq!(
            format!("{:?}", checkpoint_moves[index]),
            format!("{main_moves:?}")
        );
        assert_eq!(
            format!("{:?}", checkpoint_fields[index]),
            format!("{main_fields:?}")
        );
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
                    batches.push((scope, batch.movement_count, format!("{:?}", batch.fields)));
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
