#![forbid(unsafe_code)]

use super::*;
use std::{
    cell::Cell,
    io::{self, Cursor, Read, Seek, SeekFrom},
};
use vrf_engine::{
    ByteLimit, Fault, MovementMode, ReadError, RecordSink, ReplaySummary, ReplayVisitor, Routes,
    SchemaLimits,
};
use vrf_testkit::{Header, Info};

#[test]
fn immutable_options_and_measured_branch_precede_callbacks() {
    let defaults = ReadOptions::default();
    let limits = SchemaLimits::default().with_max_field_slots(2);
    let changed = defaults
        .with_schema_limits(limits)
        .with_checkpoints(CheckpointMode::Include)
        .with_routes(Routes::ALL)
        .with_movement(MovementMode::Counts);
    assert_eq!(changed.schema_limits(), limits);
    assert_eq!(changed.checkpoints(), CheckpointMode::Include);
    assert_eq!(changed.movement(), MovementMode::Counts);
    assert_eq!(changed.routes(), Routes::ALL);
    assert_eq!(defaults.checkpoints(), CheckpointMode::Skip);
    assert_eq!(defaults.movement(), MovementMode::Rows);
    assert!(defaults.routes().is_empty());
    assert_eq!(ReplayReader::default().options(), defaults);

    let mut header = Header::for_build(BUILD);
    header.branch = "unmeasured";
    let unknown = Replay::from_parts(&Info::default(), &header).finish();
    let reader = ReplayReader::new(changed);
    assert!(reader.read_metadata(&unknown).is_ok());
    let result = reader.read(&unknown, &mut |_: ReplayEvent<'_>| Err("not expected"));
    assert!(matches!(
        result,
        Err(ReadError::Replay(Fault::UnsupportedBranch(_)))
    ));
    assert!(matches!(
        reader.read(&timeline(), &mut accept),
        Err(ReadError::Replay(_))
    ));
    assert!(
        ReplayReader::default()
            .read(&timeline(), &mut accept)
            .is_ok()
    );
}

struct Short {
    bytes: Cursor<Vec<u8>>,
    interrupt: bool,
    longest_request: usize,
    fail_at: Option<u64>,
}

impl Short {
    fn new(bytes: &[u8]) -> Self {
        Self {
            bytes: Cursor::new(bytes.to_vec()),
            interrupt: true,
            longest_request: 0,
            fail_at: None,
        }
    }
}

impl Read for Short {
    fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
        self.longest_request = self.longest_request.max(dst.len());
        if self.fail_at.is_some_and(|pos| self.bytes.position() >= pos) {
            return Err(io::ErrorKind::Other.into());
        }
        if std::mem::take(&mut self.interrupt) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let len = dst.len().min(3);
        self.bytes.read(&mut dst[..len])
    }
}

#[test]
fn count_only_event_reads_are_bounded_and_observe_body_errors() {
    let mut replay = Replay::stored(BUILD);
    replay.push_chunk(3, &vec![0xa5; 64 * 1024 + 7]);
    let bytes = replay.finish();
    let engine = reader();
    let mut input = Short::new(&bytes);
    let diag = engine.diagnose_seek(&mut input, false).unwrap();
    assert_eq!(diag.event_chunks, 1);
    assert_eq!(input.bytes.position(), bytes.len() as u64);
    assert!(input.longest_request <= 8192);
    input.fail_at = Some(bytes.len() as u64 - 100);
    input.bytes.set_position(0);
    assert!(matches!(
        engine.validate_seek(&mut input),
        Err(Fault::Io(_))
    ));
    input.bytes.set_position(0);
    assert!(matches!(
        engine.diagnose_seek(&mut input, false),
        Err(Fault::Io(_))
    ));
}

impl Seek for Short {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.bytes.seek(pos)
    }
}

#[test]
fn bounded_input_probes_before_metadata_and_accepts_short_reads() {
    let input = timeline();
    for n in [0, 1, 9, input.len() - 1] {
        let mut source = Short::new(&input);
        let mut calls = 0;
        let result = reader().read_bounded(&mut source, ByteLimit(n), &mut |_: ReplayEvent<'_>| {
            calls += 1;
            Ok::<_, ()>(())
        });
        assert!(matches!(result, Err(ReadError::InputLimit { limit }) if limit == ByteLimit(n)));
        assert_eq!(calls, 0);
        assert_eq!(source.bytes.position(), (n + 1) as u64);
    }
    for n in [input.len(), usize::MAX] {
        let mut source = Short::new(&input);
        let result = reader()
            .read_bounded(&mut source, ByteLimit(n), &mut accept)
            .unwrap();
        assert_eq!(result.checkpoints.chunks, 3);
        assert_eq!(source.bytes.position(), input.len() as u64);
        assert!(source.longest_request <= 8192);
    }
}

#[test]
fn seek_rewinds_and_survives_fragmented_reads() {
    let bytes = timeline();
    let mut source = Short::new(&bytes);
    source.bytes.set_position(bytes.len() as u64);
    let actual = reader().read_seek(&mut source, &mut accept).unwrap();
    let expected = reader().read(&bytes, &mut accept).unwrap();
    assert_eq!(actual.checkpoints, expected.checkpoints);
    assert_eq!(actual.decode, expected.decode);
    assert_eq!(actual.network.counters(), expected.network.counters());
    assert_eq!(actual.net_guids, expected.net_guids);
    assert_eq!(source.bytes.position(), bytes.len() as u64);
}

struct Invalid;

impl Read for Invalid {
    fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
        Ok(dst.len() + 1)
    }
}

impl Seek for Invalid {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        Ok(if let SeekFrom::Start(n) = pos {
            n
        } else {
            1024
        })
    }
}

#[test]
fn invalid_reader_counts_and_probe_errors_are_io_failures() {
    let mut fail = |_: ReplayEvent<'_>| Err(());
    assert!(matches!(
        reader().read_bounded(Invalid, ByteLimit(10), &mut fail),
        Err(ReadError::Replay(Fault::Io(_)))
    ));
    assert!(matches!(
        reader().read_seek(Invalid, &mut fail),
        Err(ReadError::Replay(_))
    ));
    struct Probe;
    impl Read for Probe {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::ErrorKind::Other.into())
        }
    }
    let bytes = timeline();
    let input = bytes.as_slice().chain(Probe);
    assert!(matches!(
        reader().read_bounded(input, ByteLimit(bytes.len()), &mut fail),
        Err(ReadError::Replay(Fault::Io(_)))
    ));
}

struct Count<'a> {
    done: &'a Cell<usize>,
    fields: u64,
    stop: Option<&'static str>,
}

impl ReplayVisitor for Count<'_> {
    type Error = &'static str;
    fn visit(&mut self, event: ReplayEvent<'_>) -> Result<(), Self::Error> {
        if let ReplayEvent::Records(rows) = event {
            self.fields += rows.fields.len() as u64;
            if self.stop == Some("visit") {
                return Err("visit");
            }
        }
        Ok(())
    }
}

impl RecordSink for Count<'_> {
    type Output = u64;
    fn finish(self, summary: &ReplaySummary) -> Result<u64, Self::Error> {
        self.done.set(self.done.get() + 1);
        assert_eq!(self.fields, summary.field_rows);
        if self.stop == Some("finish") {
            Err("finish")
        } else {
            Ok(self.fields)
        }
    }
}

#[test]
fn projection_finishes_once_only_after_success_and_preserves_both_errors() {
    let bytes = timeline();
    let done = Cell::new(0);
    let sink = |stop| Count {
        done: &done,
        fields: 0,
        stop,
    };
    assert!(matches!(
        reader().project(&bytes, sink(Some("visit"))),
        Err(ReadError::Consumer("visit"))
    ));
    assert!(
        reader()
            .project(&bytes[..bytes.len() - 1], sink(None))
            .is_err()
    );
    assert!(
        reader()
            .project_bounded(&bytes[..], ByteLimit(1), sink(None))
            .is_err()
    );
    assert_eq!(done.get(), 0);
    assert!(matches!(
        reader().project(&bytes, sink(Some("finish"))),
        Err(ReadError::Consumer("finish"))
    ));
    assert_eq!(done.get(), 1);
    let a = reader().project(&bytes, sink(None)).unwrap();
    let b = reader()
        .project_seek(Cursor::new(&bytes), sink(None))
        .unwrap();
    let c = reader()
        .project_bounded(&bytes[..], ByteLimit(bytes.len()), sink(None))
        .unwrap();
    assert_eq!((a.value, b.value, c.value), (2, 2, 2));
    assert_eq!(done.get(), 4);
    #[cfg(all(feature = "native", not(target_arch = "wasm32")))]
    {
        let dir = vrf_testkit::TestDir::temp();
        let path = dir.join("synthetic.vrf");
        std::fs::write(&path, &bytes).unwrap();
        let d = reader().project_path(&path, sink(None)).unwrap();
        assert_eq!(d.value, a.value);
        assert_eq!(d.summary.checkpoints, a.summary.checkpoints);
        assert_eq!(done.get(), 5);
    }
}

#[test]
fn first_callback_error_wins_over_later_structural_failure() {
    let mut body = first_frame();
    body.extend_from_slice(&[0; 5]);
    let bad = data_replay(&body);
    assert!(matches!(
        reader().read(&bad, &mut accept),
        Err(ReadError::Replay(_))
    ));
    let mut calls = 0;
    let mut visitor = |event: ReplayEvent<'_>| {
        calls += 1;
        if matches!(event, ReplayEvent::Records(_)) {
            Err(17)
        } else {
            Ok(())
        }
    };
    assert!(matches!(
        reader().read(&bad, &mut visitor),
        Err(ReadError::Consumer(17))
    ));
    assert_eq!(calls, 2);
}

#[test]
fn each_truncated_prefix_delivers_the_same_events_from_all_portable_sources() {
    fn collect(data: &[u8], source: usize) -> (bool, Vec<u8>) {
        let mut events = Vec::new();
        let mut consumer = |event: ReplayEvent<'_>| {
            use vrf_engine::CheckpointEvent as Cp;
            events.push(match event {
                ReplayEvent::Metadata(_) => 0,
                ReplayEvent::ContainerEvent(_) => 1,
                ReplayEvent::Records(_) => 2,
                ReplayEvent::Checkpoint(event) => match event {
                    Cp::Metadata(_) => 3,
                    Cp::GuidEntry(_) => 4,
                    Cp::ExportGroup(_) => 5,
                    Cp::ExportField(_) => 6,
                    Cp::Records { .. } => 7,
                    Cp::Summary(_) => 8,
                },
            });
            Ok::<_, ()>(())
        };
        let engine = reader();
        #[cfg(all(feature = "native", not(target_arch = "wasm32")))]
        let engine = ReplayReader::new(engine.options().with_serial(true));
        let result = match source {
            0 => engine.read(data, &mut consumer),
            1 => engine.read_seek(Cursor::new(data), &mut consumer),
            _ => engine.read_bounded(data, ByteLimit(data.len()), &mut consumer),
        };
        (result.is_ok(), events)
    }
    let data = timeline();
    for end in 0..=data.len() {
        let prefix = &data[..end];
        let expected = collect(prefix, 0);
        assert_eq!(collect(prefix, 1), expected, "seek at {end}");
        assert_eq!(collect(prefix, 2), expected, "bounded at {end}");
    }
}

// Each regional word encodes the same 32-bit actor RepLayout for GUID 5:
// clear checksum, handle 1, seven data bits (0x55), then the zero terminator.
// The header uses the base build's version numbers and the exact wire branch.
fn regional_replays() -> impl Iterator<Item = (&'static str, Vec<u8>)> {
    [
        (
            Build::V1302,
            "++Ares-Core+release-china-13.02",
            0xad89_5afbu32,
        ),
        (Build::V1304, "++Ares-Core+release-china-13.04", 0x7094_5500),
        (Build::V1305, "++Ares-Core+release-china-13.05", 0x0154_13a4),
        (Build::V1308, "++Ares-Core+release-china-13.08", 0x1641_6ce1),
        (Build::V1309, "++Ares-Core+release-china-13.09", 0x27c2_2e10),
        (Build::V1310, "++Ares-Core+release-china-13.10", 0xa018_e94c),
    ]
    .into_iter()
    .map(|(base, branch, word)| {
        use vrf_testkit::{BitWrite, unpack};
        let header = Header {
            branch,
            ..Header::for_build(base)
        };
        let mut replay = Replay::from_parts(&Info::default(), &header);
        let actor = Actor::new(base, 3, 5);
        let mut block = vec![true, true];
        block.sized(&unpack(&word.to_le_bytes()));
        let open = actor.open(None, &block);
        let main = Frame::new(1.0)
            .schema(&declarations(MAIN, "MainValue"))
            .bunch(open.clone())
            .encode();
        let saved = Frame::new(2.0).bunch(open).encode();
        replay.data(0, 1000, &main).checkpoint(
            0,
            2000,
            &declarations(SAVED, "SavedValue").encode(&saved),
        );
        (branch, replay.finish())
    })
}

#[test]
fn regional_profiles_survive_main_and_checkpoint_reads() {
    use vrf_engine::{CheckpointEvent, Verdict};
    for (branch, bytes) in regional_replays() {
        let engine = reader();
        let meta = engine.read_metadata(&bytes).unwrap();
        assert_eq!(meta.header.replay_version.branch, branch);
        let validation = engine.validate(&bytes).unwrap();
        assert_eq!(validation.metadata.header.replay_version.branch, branch);
        assert_eq!(validation.block_verdict(), Verdict::Passed, "{branch}");
        let diag = engine.diagnose(&bytes, true).unwrap();
        assert_eq!(diag.metadata.header.replay_version.branch, branch);
        assert_eq!(diag.net_main.fields, 1, "{branch}");
        assert_eq!(diag.checkpoint.field_rows, 1, "{branch}");

        let mut groups = Vec::new();
        engine
            .read(&bytes, &mut |event: ReplayEvent<'_>| {
                match event {
                    ReplayEvent::Metadata(meta) => {
                        assert_eq!(meta.header.replay_version.branch, branch)
                    }
                    ReplayEvent::Records(rows)
                    | ReplayEvent::Checkpoint(CheckpointEvent::Records { records: rows, .. }) => {
                        for row in rows.fields {
                            assert_eq!((row.handle, row.bit_count), (1, 7));
                            assert_eq!(row.raw_bits.as_deref(), Some([0x55].as_slice()));
                            groups.push(row.group_path.clone());
                        }
                    }
                    _ => {}
                }
                Ok::<_, ()>(())
            })
            .unwrap();
        assert_eq!(
            groups.iter().map(AsRef::as_ref).collect::<Vec<&str>>(),
            [MAIN, SAVED],
            "{branch}"
        );
    }
}

#[cfg(all(feature = "native", not(target_arch = "wasm32")))]
#[test]
fn indexed_checkpoints_retain_regional_profiles() {
    let dir = vrf_testkit::TestDir::temp();
    let path = dir.join("regional");
    for (branch, bytes) in regional_replays() {
        std::fs::write(&path, bytes).unwrap();
        let mut index = vrf_engine::CheckpointReader::open(&path).unwrap();
        assert_eq!(index.metadata().header.replay_version.branch, branch);
        let summary = index
            .read(0, ReadOptions::default(), |_| Ok::<_, ()>(()))
            .unwrap();
        assert_eq!(summary.field_rows, 1, "{branch}");
    }
}
