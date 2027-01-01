#![forbid(unsafe_code)]

use super::*;
use std::io::Cursor;
use vrfkit::{
    ByteLimit, CheckpointEvent, CheckpointMode, CheckpointReader, Decoded, Fault, MovementMode,
    Preamble, ReadError, ReadOptions, RecordSink, ReplayEvent, ReplayHeader, ReplayInfo,
    ReplayReader, ReplaySummary, ReplayVisitor, Routes, ValidationVerdict,
};

#[test]
fn checkpoint_comparisons_are_available_from_the_facade() {
    use vrfkit::{
        ActorListComparator, ActorListComparison, ActorListHistory, ActorListState,
        CheckpointComparator, CheckpointComparison, ComparisonError,
    };

    let bytes = stream();
    let lists: ActorListHistory = ReplayReader::new(ActorListComparator::requirements())
        .project(&bytes, ActorListComparator::default())
        .unwrap()
        .value;
    let comparisons: &[ActorListComparison] = lists.comparisons();
    assert_eq!(comparisons, &[ActorListComparison::default()]);
    let state: Option<&ActorListState> = lists.at(1, 2, 1500);
    assert!(state.is_none());

    let comparisons: Vec<CheckpointComparison> =
        ReplayReader::new(CheckpointComparator::requirements())
            .project(&bytes, CheckpointComparator::default())
            .unwrap()
            .value;
    assert_eq!(comparisons.len(), 1);
    assert!(matches!(
        ReplayReader::default().project(&bytes, CheckpointComparator::default()),
        Err(ReadError::Consumer(ComparisonError::Incomplete))
    ));
}

#[derive(Default)]
struct Projection {
    fields: u64,
    snapshots: u64,
}

impl ReplayVisitor for Projection {
    type Error = &'static str;
    fn visit(&mut self, event: ReplayEvent<'_>) -> Result<(), Self::Error> {
        match event {
            ReplayEvent::Records(batch) => {
                self.fields += batch.fields.len() as u64;
                assert!(batch.wire_values.is_some());
            }
            ReplayEvent::Checkpoint(CheckpointEvent::Summary(_)) => self.snapshots += 1,
            _ => {}
        }
        Ok(())
    }
}

impl RecordSink for Projection {
    type Output = (u64, u64);
    fn finish(self, summary: &ReplaySummary) -> Result<Self::Output, Self::Error> {
        assert_eq!(summary.field_rows, self.fields);
        assert_eq!(summary.checkpoints.chunks, self.snapshots);
        Ok((self.fields, self.snapshots))
    }
}

#[test]
fn native_and_portable_sinks_share_the_same_reader_contract() {
    let dir = TestDir::temp();
    let path = replay(&dir);
    let bytes = stream();
    let options = ReadOptions::default()
        .with_checkpoints(CheckpointMode::Include)
        .with_routes(Routes::GAMEPLAY)
        .with_movement(MovementMode::Counts);
    let reader = ReplayReader::new(options);
    let direct: Decoded<_> = reader.project(&bytes, Projection::default()).unwrap();
    assert_eq!(direct.value.1, 1);
    assert!(direct.value.0 > 0);
    let native = reader.project_path(&path, Projection::default()).unwrap();
    let from_seek = reader
        .project_seek(Cursor::new(&bytes), Projection::default())
        .unwrap();
    assert_eq!(direct.value, native.value);
    assert_eq!(native.value, from_seek.value);
    assert_eq!(native.summary.event_chunks, 2);
    assert_eq!(native.summary.block_verdict(), ValidationVerdict::Passed);
    let pre: &Preamble = &native.summary.metadata;
    let _: (&ReplayInfo, &ReplayHeader) = (&pre.info, &pre.header);
    assert_eq!(reader.read_metadata(&bytes).unwrap(), *pre);
    assert_eq!(vrfkit::preamble(&bytes).unwrap(), *pre);
}

#[test]
fn callback_rejection_input_budget_and_bad_replay_remain_distinct() {
    let reader = ReplayReader::default();
    let bytes = stream();
    let limit = ByteLimit::new(bytes.len() - 1);
    let mut stop = |_: ReplayEvent<'_>| Err::<(), _>("stop");
    assert!(matches!(
        reader.read_bounded(&bytes[..], limit, &mut stop),
        Err(ReadError::InputLimit { limit: n }) if n == limit
    ));
    assert!(matches!(
        reader.read(&bytes, &mut stop),
        Err(ReadError::Consumer("stop"))
    ));
    assert!(matches!(
        reader.read(&[], &mut stop),
        Err(ReadError::Replay(Fault::Container(_)))
    ));
}

#[test]
fn checkpoint_index_retries_the_same_ordinal_after_consumer_stop() {
    let dir = TestDir::temp();
    let mut index = CheckpointReader::open(replay(&dir)).unwrap();
    let location = index.at_or_before(1500).unwrap();
    assert_eq!(location, index.at_or_after(1500).unwrap());
    let options = ReadOptions::default();
    assert!(matches!(
        index.read(0, options, |_| Err("halt")),
        Err(ReadError::Consumer("halt"))
    ));
    let summary = index
        .read(location.checkpoint_index, options, |_| Ok::<_, ()>(()))
        .unwrap();
    assert_eq!(summary.metadata.identity.checkpoint_index, 0);
    assert_eq!(summary.field_rows, 1);
}

#[test]
fn seek_indexes_and_reads_are_available_from_the_facade() {
    use vrfkit::seek::{CheckpointIndex, TimeInterval, index_checkpoints, read_interval};

    let bytes = stream();
    let index: CheckpointIndex = index_checkpoints(&bytes).unwrap();
    assert_eq!(index.replay_data.len(), 1);
    assert_eq!(index.checkpoints.len(), 1);
    let interval = TimeInterval {
        start_ms: 0,
        end_ms: 1000,
    };
    let summary = read_interval(&bytes, interval, &mut |_: ReplayEvent<'_>| {
        Ok::<_, std::convert::Infallible>(())
    })
    .unwrap();
    assert_eq!(summary.chunks_decoded, 1);
    assert_eq!(summary.checkpoint_used, None);
}
