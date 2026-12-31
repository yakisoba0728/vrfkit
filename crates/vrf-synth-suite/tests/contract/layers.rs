#![forbid(unsafe_code)]
use std::io::Cursor as FileCursor;
use vrf_base::{BitSpan, Cursor};
use vrf_container::{
    ChunkIter, ChunkType, InflateContext, MermaidPolicy, inflate_reader_with_policy,
    inflate_seek_with_policy, inflate_with_policy,
};
use vrf_decode::{DecodedValue, FieldType, decode_span};
use vrf_net::{Transform, seed_for};
use vrf_records::Registry;
use vrf_synth_suite::generate;
use vrf_testkit::{
    Build,
    container::{DEFAULT_FLAGS, replay_data},
    mermaid::{BLOCK, Mermaid},
    pack,
};

#[test]
fn cross_block_dictionary_is_scoped_to_one_validated_archive() {
    let pattern: Vec<u8> = (0..BLOCK).map(|i| (i % 16) as u8).collect();
    let archive = Mermaid::new()
        .stored(&pattern, true)
        .copy_previous(128, 16)
        .archive(BLOCK + 128);
    let expected = [&pattern[..], &pattern[..128]].concat();
    let mut decoded = vec![0xff; 11];
    for (payload, context) in [
        (
            replay_data(&archive, expected.len()),
            InflateContext::replay_data(true, false),
        ),
        (archive, InflateContext::checkpoint(true, false)),
    ] {
        let size = payload.len();
        for policy in [MermaidPolicy::CheckedHistory, MermaidPolicy::StrictReset] {
            let allowed = policy == MermaidPolicy::CheckedHistory;
            let result = inflate_with_policy(&payload, context, policy, &mut decoded);
            assert_eq!(result.is_ok(), allowed);
            if allowed {
                let counts = result.unwrap();
                assert_eq!(
                    (
                        counts.decoded_bytes,
                        counts.consumed_bytes,
                        counts.trailing_bytes
                    ),
                    (expected.len(), size, 0)
                );
                assert!(decoded == expected);
            } else {
                assert!(decoded.is_empty());
            }
            for seek in [false, true] {
                let mut cursor = FileCursor::new([payload.as_slice(), b"next"].concat());
                let outcome = if seek {
                    inflate_seek_with_policy(&mut cursor, size, context, policy, &mut decoded)
                } else {
                    inflate_reader_with_policy(&mut cursor, size, context, policy, &mut decoded)
                };
                assert_eq!(outcome.is_ok(), allowed);
                assert!(cursor.position() <= size as u64);
                if allowed {
                    assert_eq!(cursor.position(), size as u64);
                    assert!(decoded == expected);
                } else {
                    assert!(decoded.is_empty());
                }
            }
        }
        // A successful previous call cannot supply the next stream's history.
        let missing = Mermaid::new().copy_previous(128, 16).archive(128);
        assert!(
            vrf_container::inflate(
                &missing,
                InflateContext::checkpoint(true, false),
                &mut decoded
            )
            .is_err()
        );
        assert!(decoded.is_empty());
        assert!(vrf_container::inflate(&payload[..size - 1], context, &mut decoded).is_err());
        assert!(decoded.is_empty());
        vrf_container::inflate(&payload, context, &mut decoded).unwrap();
        assert!(decoded == expected);
    }
}

#[test]
fn independent_transforms_preserve_unaligned_spans_and_neighbors() {
    for &build in Build::ALL {
        let transform = Transform::require(build.branch()).unwrap();
        for bits in [1usize, 7, 8, 9, 31, 32, 33, 63, 64, 65, 127, 129, 511] {
            let plain: Vec<_> = (0..bits).map(|i| (i * 17 + 3) % 13 < 6).collect();
            let mut wire = vec![true; 5];
            wire.extend(build.encode(54, &plain));
            wire.extend([false, true, false]);
            let packed = pack(&wire);
            let mut input = Cursor::with_bit_len(&packed, wire.len() as u64).unwrap();
            input.skip_bits(5).unwrap();
            let mut decoded = vec![0; bits.div_ceil(8)];
            transform
                .decode_from(&mut input, bits, seed_for(bits, 54), &mut decoded)
                .unwrap();
            assert_eq!(decoded, pack(&plain));
            assert_eq!(input.read_bits(3).unwrap(), 2);
            assert!(input.at_end());
            assert!(input.read_bit().is_err());
        }
    }
    assert!(Transform::require("++Ares-Core+release-14.00").is_err());
}

#[test]
fn scalar_requires_its_declared_width_even_on_an_unaligned_window() {
    let raw = 0xf0ed_1234_u32;
    let data = (u64::from(raw) << 5).to_le_bytes();
    let window = BitSpan::new(&data, 5, 32).unwrap();
    assert_eq!(
        decode_span(FieldType::Int32, window).unwrap(),
        DecodedValue::I64(i64::from(raw as i32))
    );
    for len in [31, 33] {
        assert!(decode_span(FieldType::Int32, BitSpan::new(&data, 5, len).unwrap()).is_err());
    }
    assert!(BitSpan::new(&data, u64::MAX, 2).is_err());
}

#[test]
fn saved_registry_is_independent_and_the_next_snapshot_recovers() {
    let bytes = generate("schema-loss");
    let preamble = vrf_container::preamble(&bytes).unwrap();
    let mut chunks = ChunkIter::new(&bytes, preamble.remaining_offset);
    let mut seen = vec![];
    while let Some(chunk) = chunks.next_chunk().unwrap() {
        let payload = chunk.payload(&bytes).unwrap();
        if chunk.chunk_type != ChunkType::Checkpoint {
            continue;
        }
        let saved = vrf_container::parse_checkpoint_chunk(payload).unwrap();
        let plain = vrf_container::decompress_checkpoint(saved.archive, true, false).unwrap();
        let mut registry = Registry::new();
        let tables = vrf_records::read_checkpoint_tables(&plain, &mut registry).unwrap();
        let key = format!("{}_ClassNetCache", vrf_testkit::movement::CONTROLLER);
        let schema = registry.packet_schema();
        assert_eq!(
            schema.field(vrf_testkit::movement::PLAYER_STATE, 23),
            Some(("Subject", 739601100))
        );
        assert_eq!(
            schema.guid(600),
            Some(("MoneyManagementComponent", Some(20)))
        );
        assert!(schema.field(&key, 0).is_some());
        let args = format!(
            "/Script/ShooterGame.ReplayPlayerController:{}",
            vrf_testkit::movement::RPC
        );
        seen.push((saved.time1, schema.field(&args, 3).is_some()));
        let walk = vrf_net::walk_demo_frames(
            &plain[tables.frame_offset..],
            DEFAULT_FLAGS,
            &mut registry,
            |_, _| {},
        )
        .unwrap();
        assert_eq!((walk.frames, walk.packets), (1, 23));
        assert!(
            vrf_records::read_checkpoint_tables(
                &plain[..tables.frame_offset - 1],
                &mut Registry::new()
            )
            .is_err()
        );
    }
    assert_eq!(seen, [(3000, true), (5000, false), (7000, true)]);
    assert_eq!(chunks.position(), bytes.len());
}

#[test]
fn view_transport_requires_a_single_complete_member_and_exact_payload() {
    use flate2::{Compression, write::GzEncoder};
    use std::io::Write;
    use vrf_synth_suite::check_gzip;

    let raw = b"{\"tracks\":[]}\n";
    let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
    encoder.write_all(raw).unwrap();
    let member = encoder.finish().unwrap();
    let size = member.len();
    let mut bad_crc = member.clone();
    bad_crc[size - 8] ^= 1;
    let mut bad_length = member.clone();
    bad_length[size - 4] ^= 1;
    let mut timestamp = member.clone();
    timestamp[4] = 1;
    for changed in [
        bad_crc,
        bad_length,
        timestamp,
        member[..size - 1].to_vec(),
        [member.as_slice(), b"x"].concat(),
        member.repeat(2),
        generate("bad-gzip"),
    ] {
        assert!(check_gzip(&changed, raw).is_err());
        check_gzip(&member, raw).unwrap();
    }
    assert!(check_gzip(&member, &raw[1..]).is_err());
    assert!(check_gzip(&member, b"").is_err());
}

#[test]
fn all_empty_tables_retain_their_public_arrow_schema_and_one_ipc_message() {
    use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
    use std::fs::File;
    use vrf_export::{Table, TableWriter, tables::*};
    use vrf_synth_suite::evidence::check_ipc;
    use vrf_testkit::TestDir;

    fn check<T: Table>(root: &TestDir) {
        let schema = T::schema();
        let empty = T::build_batch(&[]).unwrap();
        assert_eq!(empty.schema(), schema);
        assert_eq!(empty.num_rows(), 0);
        let path = root.join(T::FILE_NAME);
        let sink = File::create_new(&path).unwrap();
        let stats = TableWriter::<T, _>::new(sink).unwrap().finish().unwrap();
        assert_eq!((stats.rows, stats.row_groups), (0, 0));
        assert_eq!(stats.bytes, path.metadata().unwrap().len());
        let reader = ParquetRecordBatchReaderBuilder::try_new(File::open(path).unwrap()).unwrap();
        assert_eq!(reader.schema(), &schema, "{}", T::FILE_NAME);
        check_ipc(&reader).unwrap();
        assert_eq!(reader.metadata().num_row_groups(), 0);
        assert!(reader.build().unwrap().next().is_none());
    }

    let dir = TestDir::temp();
    check::<FieldsTable>(&dir);
    check::<MovementTable>(&dir);
    check::<ActorsTable>(&dir);
    check::<NetGuidsTable>(&dir);
    check::<EventsTable>(&dir);
    check::<PartialsTable>(&dir);
    check::<CheckpointFieldsTable>(&dir);
    check::<CheckpointActorsTable>(&dir);
    check::<CheckpointNetGuidsTable>(&dir);
    check::<CheckpointBlocksTable>(&dir);
    check::<CheckpointGuidEntriesTable>(&dir);
    check::<CheckpointExportGroupsTable>(&dir);
    check::<CheckpointExportFieldsTable>(&dir);
}

#[test]
fn small_groups_preserve_order_across_producer_and_reader_boundaries() {
    use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
    use std::fs::File;
    use vrf_export::{MovementTable, MovementWriter, Table};
    use vrf_synth_suite::evidence::Evidence;
    use vrf_testkit::TestDir;

    let dir = TestDir::temp();
    let path = dir.join(MovementTable::FILE_NAME);
    let input = Evidence::collect(&generate("s1")).unwrap().poses;
    assert!(MovementWriter::with_row_group_size(Vec::new(), 0).is_err());
    let mut writer = MovementWriter::with_row_group_size(File::create(&path).unwrap(), 5).unwrap();
    for part in input.chunks(7) {
        writer.push_slice(part).unwrap();
        assert!(writer.buffered_rows() < 5);
    }
    let stats = writer.finish().unwrap();
    assert_eq!((stats.rows, stats.row_groups), (24, 5));
    assert_eq!(stats.bytes, path.metadata().unwrap().len());
    let reader = ParquetRecordBatchReaderBuilder::try_new(File::open(path).unwrap()).unwrap();
    assert_eq!(reader.metadata().row_group(4).num_rows(), 4);
    let mut batches = reader.with_batch_size(3).build().unwrap();
    for rows in input.chunks(3) {
        assert_eq!(
            batches.next().unwrap().unwrap(),
            MovementTable::build_batch(rows).unwrap()
        );
    }
    assert!(batches.next().is_none());
}
