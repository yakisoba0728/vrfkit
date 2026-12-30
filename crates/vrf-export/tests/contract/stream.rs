#![forbid(unsafe_code)]

use std::fs::{self, File};
use std::io;
use std::path::Path;

use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
use vrf_export::*;
use vrf_net::NetStats;
use vrf_records::{NetGuid, Registry, SchemaLimits, read_checkpoint_declarations};
use vrf_testkit::TestDir;
use vrf_testkit::event::{event_body, event_payload};
use vrf_testkit::schema::{Group, Guid, Snapshot};

use super::fixtures::*;

fn assert_file<T: Table>(directory: &Path, rows: &[T::Row], stats: FileStats) {
    let file = File::open(directory.join(T::FILE_NAME)).unwrap();
    assert_eq!(file.metadata().unwrap().len(), stats.bytes);
    let source = ParquetRecordBatchReaderBuilder::try_new(file).unwrap();
    assert_eq!(source.metadata().num_row_groups(), stats.row_groups);
    assert_eq!(
        source.metadata().file_metadata().num_rows(),
        stats.rows as i64
    );
    assert_eq!(stats.rows, rows.len() as u64);
    let batches: Vec<_> = source.build().unwrap().collect::<Result<_, _>>().unwrap();
    assert_eq!(batches, [T::build_batch(rows).unwrap()], "{}", T::FILE_NAME);
}

fn write(directory: &Path, serial: bool) -> TableStats {
    let mut main = MainWriters::create(directory, serial).unwrap();
    let mut saved = CheckpointWriters::create(directory, serial).unwrap();
    main.records(&[field(0)], &[movement(0)], &[actor(0)], &[partial(1)])
        .unwrap();
    let layout = event_payload(8, &[17, 29], "CharacterDeath", 1.5);
    for (group, payload) in [
        ("characterDeath", layout.as_slice()),
        ("newGroup", &[4, 5]),
        ("characterDeath", &[1]),
        ("characterDeath", &[]),
    ] {
        let mut bytes = event_body("item", group, "tag", 1500, 1500, payload);
        bytes.extend_from_slice(&[1, 2, 3]);
        main.event(vrf_container::parse_event_chunk(&bytes).unwrap())
            .unwrap();
    }

    // Physical order and ordinal identity are independent of the wire ID.
    let snapshot = Snapshot {
        guids: vec![Guid::new(30, 0, "Scene"), Guid::indexed(9, 30, 0)],
        groups: vec![Group::new(2, "Test.Route", 4).field(2, "Active", 111)],
    }
    .encode(&[]);
    let mut counts = manifest::CheckpointStats::default();
    for index in 0..2 {
        let identity = &id(index);
        let (registry, tables) =
            read_checkpoint_declarations(&snapshot, SchemaLimits::default(), identity, |row| {
                saved.declaration(&row)
            })
            .unwrap();
        counts.absorb_tables(&tables);
        saved
            .records(
                identity,
                &[field(index)],
                &[actor(index)],
                &[block(index)],
                &[partial(20 + index)],
            )
            .unwrap();
        saved.registry(identity, &registry).unwrap();
    }
    assert_eq!(
        (
            counts.guid_entries,
            counts.group_records,
            counts.exported_fields
        ),
        (4, 2, 2)
    );
    assert_eq!(
        (
            counts.literal_paths,
            counts.indexed_paths,
            counts.resolved_path_indices
        ),
        (2, 2, 2)
    );
    main.records(&[field(1)], &[], &[], &[]).unwrap();
    let mut last = partial(2);
    last.source = "";
    main.records(&[], &[], &[], &[last]).unwrap();
    let mut registry = Registry::new();
    registry.set_net_guid_path(33, "Outer", None).unwrap();
    registry
        .set_net_guid_path(12, "Inner", Some(NetGuid(33)))
        .unwrap();
    let pending = main.finish_registry(&registry).unwrap();
    let stats = pending.finish(Some(saved.finish().unwrap())).unwrap();
    let preamble = vrf_container::preamble(&vrf_testkit::replay_preamble()).unwrap();
    let net = NetStats::default();
    let mut manifest = Manifest::new("synthetic", 56, &preamble, &registry, &net, &stats);
    manifest.checkpoints = counts;
    manifest.write_file(&directory.join(MANIFEST)).unwrap();
    stats
}

#[test]
fn staging_preserves_packet_order_and_appends_saved_rejections_last() {
    let serial = TestDir::temp();
    let threaded = TestDir::temp();
    let stats = write(&serial, true);
    assert_eq!(stats, write(&threaded, false));
    assert_eq!(fs::read_dir(&serial).unwrap().count(), 14);
    for name in output_names(true) {
        assert_eq!(
            fs::read(serial.join(name)).unwrap(),
            fs::read(threaded.join(name)).unwrap(),
            "{name}"
        );
    }
    assert_eq!(stats.main_partials, PartialStats { rows: 2, bits: 22 });
    let cp = stats.checkpoints.unwrap();
    assert_eq!(cp.partials, PartialStats { rows: 2, bits: 22 });
    assert_eq!(stats.event_stats, EventStats {
        trailing_bytes: 12, layout_mismatches: 2, payloads_decoded: 1, payload_unknown_groups: 1,
        first_layout_mismatch: Some("characterDeath declared 2 word(s), public tag/name and millisecond time but its 1-byte payload does not fit that layout".into()),
    });
    let mut partials = [partial(1), partial(2), partial(20), partial(21)];
    for row in &mut partials[2..] {
        row.source = "checkpoint";
        row.checkpoint_id = Some("same-id".into());
    }
    assert_file::<PartialsTable>(&serial, &partials, stats.partials);
    assert_file::<FieldsTable>(&serial, &[field(0), field(1)], stats.fields);
    assert_file::<NetGuidsTable>(
        &serial,
        &[
            NetGuidRecord {
                net_guid: 12,
                path: "Inner".into(),
                outer_net_guid: Some(33),
            },
            NetGuidRecord {
                net_guid: 33,
                path: "Outer".into(),
                outer_net_guid: None,
            },
        ],
        stats.net_guids,
    );
    let fields = [0, 1].map(|i| CheckpointFieldRecord {
        checkpoint: id(i),
        field: field(i),
    });
    let actors = [0, 1].map(|i| CheckpointActorRecord {
        checkpoint: id(i),
        actor: actor(i),
    });
    assert_file::<CheckpointFieldsTable>(&serial, &fields, cp.fields);
    assert_file::<CheckpointActorsTable>(&serial, &actors, cp.actors);
    assert_file::<CheckpointBlocksTable>(&serial, &[block(0), block(1)], cp.blocks);
    let guids: Vec<_> = [0, 1]
        .into_iter()
        .flat_map(|i| {
            [9, 30].map(|key| CheckpointNetGuidRecord {
                checkpoint: id(i),
                net_guid: NetGuidRecord {
                    net_guid: key,
                    path: "Scene".into(),
                    outer_net_guid: (key == 9).then_some(30),
                },
            })
        })
        .collect();
    assert_file::<CheckpointNetGuidsTable>(&serial, &guids, cp.net_guids);
    assert_eq!(
        (
            cp.guid_entries.rows,
            cp.export_groups.rows,
            cp.export_fields.rows
        ),
        (4, 2, 2)
    );
}

#[test]
fn end_of_main_can_precede_an_empty_checkpoint_pass() {
    for checkpoints in [true, false] {
        let directory = TestDir::temp();
        let main = MainWriters::create(&directory, true).unwrap();
        let pending = main.finish(&[guid(0)]).unwrap();
        let saved = checkpoints.then(|| {
            CheckpointWriters::create(&directory, false)
                .unwrap()
                .finish()
                .unwrap()
        });
        let stats = pending.finish(saved).unwrap();
        assert_eq!(stats.checkpoints.is_some(), checkpoints);
        assert_eq!(stats.partials.rows, 0);
        assert_eq!(stats.partials.row_groups, 0);
        assert_file::<NetGuidsTable>(&directory, &[guid(0)], stats.net_guids);
        assert_eq!(
            fs::read_dir(&directory).unwrap().count(),
            output_names(checkpoints).count() - 1
        );
        for name in output_names(checkpoints).filter(|&name| name != MANIFEST) {
            assert!(directory.join(name).is_file());
        }
    }
}

#[test]
fn movement_slices_match_row_writes_across_batches_and_groups() {
    let root = TestDir::temp();
    let expected = root.join("direct");
    let mut direct = MovementWriter::new(File::create_new(&expected).unwrap()).unwrap();
    let mut tables = MainWriters::create(&root, false).unwrap();
    let total = DEFAULT_MOVEMENT_ROW_GROUP_SIZE + 123;
    let mut start = 0;
    for count in [1, 0, 8190, 2, 23_001, 77].into_iter().cycle() {
        let end = total.min(start + count);
        let rows = (start as u32..end as u32).map(movement).collect::<Vec<_>>();
        direct.push_slice(&rows).unwrap();
        tables.records(&[], &rows, &[], &[]).unwrap();
        if end == total {
            break;
        }
        start = end;
    }
    let stats = tables.finish(&[]).unwrap().finish(None).unwrap();
    assert_eq!(stats.movement, direct.finish().unwrap());
    assert!(fs::read(expected).unwrap() == fs::read(root.join(MovementTable::FILE_NAME)).unwrap());
}

#[test]
fn finishing_overlaps_both_encoders_and_preserves_table_error_order() {
    use std::io::Write;
    use std::sync::mpsc::{Receiver, Sender, channel};
    use std::time::Duration;

    enum Sink {
        Fields(Receiver<()>),
        Movement(Sender<()>),
        Other,
    }

    impl Write for Sink {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            match self {
                Self::Fields(rx) => {
                    rx.recv_timeout(Duration::from_secs(5))
                        .map_err(io::Error::other)?;
                    Err(io::Error::other("field close failure"))
                }
                Self::Movement(tx) => {
                    tx.send(()).map_err(io::Error::other)?;
                    Err(io::Error::other("movement close failure"))
                }
                Self::Other => Ok(()),
            }
        }
    }

    let (tx, rx) = channel();
    let (mut tx, mut rx) = (Some(tx), Some(rx));
    let main = MainWriters::new(
        |name| {
            Ok(match name {
                FieldsTable::FILE_NAME => Sink::Fields(rx.take().unwrap()),
                MovementTable::FILE_NAME => Sink::Movement(tx.take().unwrap()),
                _ => Sink::Other,
            })
        },
        false,
    )
    .unwrap();
    let error = main.finish(&[]).err().unwrap().to_string();
    assert!(
        error.contains("fields.parquet") && error.contains("field close failure"),
        "{error}"
    );
}

#[test]
fn borrowed_payload_charges_the_exact_event_budget_and_outlives_the_chunk() {
    use arrow_array::cast::AsArray;

    let directory = TestDir::temp();
    let mut main = MainWriters::create(&directory, true).unwrap();
    let limit = EventsTable::MAX_BUFFERED_BYTES;
    let sizes = [limit - 3, 11, limit + 1, 3];
    for (n, size) in sizes.into_iter().enumerate() {
        // Each of the three string columns adds one byte.
        let mut bytes = event_body("a", "b", "c", 0, 0, &vec![n as u8; size]);
        main.event(vrf_container::parse_event_chunk(&bytes).unwrap())
            .unwrap();
        bytes.fill(0xff);
    }
    let stats = main.finish(&[]).unwrap().finish(None).unwrap();
    assert_eq!(stats.events.row_groups, 4);
    assert_eq!(stats.event_stats.payload_unknown_groups, 4);
    let reader = ParquetRecordBatchReaderBuilder::try_new(
        File::open(directory.join(EventsTable::FILE_NAME)).unwrap(),
    )
    .unwrap()
    .with_batch_size(1)
    .build()
    .unwrap();
    let mut rows = 0;
    for batch in reader {
        let batch = batch.unwrap();
        let payload = batch.column(6).as_binary::<i32>().value(0);
        assert_eq!(payload.len(), sizes[rows]);
        assert!(payload.iter().all(|&byte| byte == rows as u8));
        rows += 1;
    }
    assert_eq!(rows, 4);
}

#[test]
fn conflicting_files_and_wrong_stream_identity_fail_without_overwriting() {
    let directory = TestDir::temp();
    let conflict = directory.join(ActorsTable::FILE_NAME);
    fs::write(&conflict, b"unrelated").unwrap();
    let error = MainWriters::create(&directory, false).err().unwrap();
    assert!(error.to_string().contains(ActorsTable::FILE_NAME));
    assert!(matches!(error, ExportError::Io(e) if e.kind() == io::ErrorKind::AlreadyExists));
    assert_eq!(fs::read(&conflict).unwrap(), b"unrelated");
    let mut main = MainWriters::new(|_| Ok(io::sink()), false).unwrap();
    let mut misplaced = partial(1);
    misplaced.checkpoint_id = Some("wrong".into());
    assert!(matches!(
        main.records(&[], &[], &[], &[misplaced]),
        Err(ExportError::Usage(_))
    ));
}

#[test]
fn draining_partials_preserves_empty_payloads_and_admits_a_whole_packet_at_the_cap() {
    let mut saved = CheckpointWriters::new(|_| Ok(io::sink()), true).unwrap();
    let n = 1024;
    let fixed = size_of::<PartialRecord>();
    let identity = CheckpointIdentity::new(1, "x".repeat(MAX_CHECKPOINT_PARTIAL_BYTES / n - fixed));
    let mut empty = partial(0);
    empty.bit_count = 0;
    empty.raw_bits.clear();
    let mut rows = vec![empty.clone(); n];
    let capacity = rows.capacity();
    rows[n - 1].raw_bits.push(0);
    rows[n - 1].bit_count = 1;
    assert!(matches!(
        saved.records_draining_partials(&identity, &[], &[], &[], &mut rows),
        Err(ExportError::Usage(_))
    ));
    assert_eq!(rows.len(), n);
    assert_eq!(rows[n - 1].raw_bits, [0]);
    rows[n - 1] = empty;
    saved
        .records_draining_partials(&identity, &[], &[], &[], &mut rows)
        .unwrap();
    assert!(rows.is_empty());
    assert_eq!(rows.capacity(), capacity);
    assert!(saved.records(&id(2), &[], &[], &[], &[partial(2)]).is_err());
    let pending = MainWriters::new(|_| Ok(io::sink()), true)
        .unwrap()
        .finish(&[])
        .unwrap();
    let stats = pending.finish(Some(saved.finish().unwrap())).unwrap();
    assert_eq!(stats.partials.rows, n as u64);
    assert_eq!(stats.checkpoints.unwrap().partials.bits, 0);
}

#[test]
fn saved_partial_budget_charges_shared_ids_before_copying_a_packet() {
    let mut saved = CheckpointWriters::new(|_| Ok(io::sink()), true).unwrap();
    let identity = CheckpointIdentity::new(1, "x".repeat(128 << 10));
    let rows = vec![partial(1); MAX_CHECKPOINT_PARTIAL_BYTES / identity.checkpoint_id.len()];
    let error = saved.records(&identity, &[], &[], &[], &rows).unwrap_err();
    assert!(error.to_string().contains("checkpoint partial rows exceed"));
    // A refused packet must not leave a prefix queued for the shared writer.
    saved.records(&id(2), &[], &[], &[], &[partial(2)]).unwrap();
    let pending = MainWriters::new(|_| Ok(io::sink()), true)
        .unwrap()
        .finish(&[])
        .unwrap();
    let stats = pending.finish(Some(saved.finish().unwrap())).unwrap();
    assert_eq!(stats.partials.rows, 1);
    assert_eq!(stats.checkpoints.unwrap().partials.bits, 11);
}
