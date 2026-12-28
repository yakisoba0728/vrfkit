//! Compare only actor lists actually recorded in a checkpoint.

use super::{CheckpointEvent, ComparisonError, sequence::Inputs};
use crate::wire::{Counts, ReferenceList, Route, RouteCounts, Value};
use crate::{ReadError, ReadOptions, ReplayEvent, ReplayReader, ReplaySummary};
use std::collections::BTreeMap;
use vrf_schema::{FxHashMap, FxHashSet};

type Key = (u32, u32);
type Result<T> = std::result::Result<T, ComparisonError>;

/// One main-stream update after applying its explicit writes in order.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct ActorListState {
    pub field_row_ordinal: u64,
    pub time_ms: u32,
    /// A missing baseline leaves a hole. `Some(0)` is an explicit null.
    pub slots: Vec<Option<u32>>,
}

/// Per-checkpoint counts for ActorListTransitionContext.Actors. An equal
/// prediction says nothing about contexts absent from the snapshot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct ActorListComparison {
    pub checked: u64,
    pub no_stream: u64,
    pub no_prior: u64,
    /// A prior list exists but has a slot without a baseline.
    pub unknown: u64,
    pub length_changed: u64,
    /// The last main list at or before the chunk's first header time agrees.
    pub header_equal: u64,
    /// The unmodified list at the inclusive frame cutoff agrees.
    pub frame_equal: u64,
    /// Agreement after nulling references closed through the frame.
    pub projected_equal: u64,
    /// Independent agreement after nulling actors absent from this snapshot.
    pub membership_equal: u64,
    /// Lists matched only after applying the inclusive close rule.
    pub gained: u64,
    /// Exact lists lost after applying the rule.
    pub lost: u64,
    /// Positive-to-null slot changes in equal-length lists.
    pub cleared: u64,
    /// Subset of `cleared` whose first recorded close was at the cutoff.
    pub closed_at_frame: u64,
    /// Saved positive references differing from known, same-index main slots.
    pub positive_changes: u64,
}

/// Main-stream histories and comparisons with every recorded checkpoint.
/// Keys are local (item actor, transition context) pairs. A null active
/// context pointer does not discard a stored list.
#[derive(Default)]
pub struct ActorListHistory {
    lists: BTreeMap<Key, Vec<ActorListState>>,
    closes: FxHashMap<u32, u32>,
    comparisons: Vec<ActorListComparison>,
}

impl ActorListHistory {
    /// Observed (item actor, context object) pairs in numeric order.
    pub fn contexts(&self) -> impl ExactSizeIterator<Item = (u32, u32)> + '_ {
        self.lists.keys().copied()
    }

    /// All updates for this item and context, in physical order.
    #[must_use]
    pub fn updates(&self, item: u32, context: u32) -> &[ActorListState] {
        self.lists.get(&(item, context)).map_or(&[], Vec::as_slice)
    }

    /// Last main update through the given frame millisecond.
    #[must_use]
    pub fn at(&self, item: u32, context: u32, time_ms: u32) -> Option<&ActorListState> {
        let rows = self.updates(item, context);
        rows[..rows.partition_point(|r| r.time_ms <= time_ms)].last()
    }

    fn project(&self, guid: u32, time_ms: u32) -> u32 {
        if self.closes.get(&guid).is_some_and(|&t| t <= time_ms) {
            0
        } else {
            guid
        }
    }

    /// Predict saved slots from the main stream alone. The first recorded
    /// close through the cutoff nulls the slot without changing its index.
    #[must_use]
    pub fn predict_at(&self, item: u32, context: u32, time_ms: u32) -> Option<Vec<Option<u32>>> {
        let list = self.at(item, context, time_ms)?;
        Some(
            list.slots
                .iter()
                .map(|slot| slot.map(|id| self.project(id, time_ms)))
                .collect(),
        )
    }

    /// One entry per checkpoint in file order, including empty ones.
    #[must_use]
    pub fn comparisons(&self) -> &[ActorListComparison] {
        &self.comparisons
    }

    /// Read the main stream and every checkpoint in one pass.
    pub fn read_path(
        path: impl AsRef<std::path::Path>,
    ) -> std::result::Result<(Self, ReplaySummary), ReadError<ComparisonError>> {
        let mut builder = ActorListComparator::default();
        let options = ReadOptions::default()
            .with_checkpoints(true)
            .with_movement_rows(false)
            .with_wire_routes(&[Route::ActorList]);
        let replay = ReplayReader.read_path_with_options(path, options, |e| builder.observe(&e))?;
        let history = builder.finish(&replay).map_err(ReadError::Consumer)?;
        Ok((history, replay))
    }

    fn push(&mut self, key: Key, time_ms: u32, ordinal: u64, delta: &ReferenceList) -> Result<()> {
        let rows = self.lists.entry(key).or_default();
        let mut slots = Vec::new();
        if let Some(last) = rows.last() {
            if last.time_ms > time_ms || last.field_row_ordinal >= ordinal {
                return Err(ComparisonError::ActorList);
            }
            if !delta.is_complete() {
                slots = last.slots.clone();
            }
        }
        delta.apply(&mut slots);
        rows.push(ActorListState {
            field_row_ordinal: ordinal,
            time_ms,
            slots,
        });
        Ok(())
    }
}

#[derive(Default)]
struct Snapshot {
    opened: FxHashSet<u32>,
    lists: Vec<(Key, u32, ReferenceList)>,
    counts: RouteCounts,
}

impl Snapshot {
    fn compare(&self, main: &ActorListHistory, header: u32) -> ActorListComparison {
        let mut out = ActorListComparison::default();
        for &((item, context), time, ref saved) in &self.lists {
            out.checked += 1;
            let ids = || saved.writes().iter().map(|&(_, id)| Some(id));
            let equal = |row: &ActorListState| row.slots.iter().copied().eq(ids());
            out.header_equal += u64::from(main.at(item, context, header).is_some_and(equal));
            let Some(prior) = main.at(item, context, time) else {
                if main.updates(item, context).is_empty() {
                    out.no_stream += 1;
                } else {
                    out.no_prior += 1;
                }
                continue;
            };
            if prior.slots.contains(&None) {
                out.unknown += 1;
            }
            if prior.slots.len() != saved.writes().len() {
                out.length_changed += 1;
                continue;
            }
            let frame = equal(prior);
            let mut projected = true;
            let mut membership = true;
            for (slot, &(_, actual)) in prior.slots.iter().zip(saved.writes()) {
                let Some(id) = *slot else {
                    projected = false;
                    membership = false;
                    continue;
                };
                let present = if self.opened.contains(&id) { id } else { 0 };
                projected &= main.project(id, time) == actual;
                membership &= present == actual;
                if actual != id {
                    if actual == 0 {
                        out.cleared += 1;
                        out.closed_at_frame += u64::from(main.closes.get(&id) == Some(&time));
                    } else {
                        out.positive_changes += 1;
                    }
                }
            }
            out.frame_equal += u64::from(frame);
            out.projected_equal += u64::from(projected);
            out.membership_equal += u64::from(membership);
            out.gained += u64::from(projected && !frame);
            out.lost += u64::from(frame && !projected);
        }
        out
    }
}

/// Observe one read with checkpoints and [`Route::ActorList`] enabled.
/// A rejected observation invalidates the entire result.
#[derive(Default)]
pub struct ActorListComparator {
    inputs: Inputs,
    main: ActorListHistory,
    counts: RouteCounts,
    snapshots: Vec<Snapshot>,
    error: Option<ComparisonError>,
}

fn verify(observed: &RouteCounts, counts: Option<&Counts>) -> Result<()> {
    if counts
        .is_some_and(|c| c.routes.contains(Route::ActorList) && c.get(Route::ActorList) == observed)
    {
        Ok(())
    } else {
        Err(ComparisonError::Incomplete)
    }
}

impl ActorListComparator {
    /// Supply all callbacks from the start of the recording.
    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<()> {
        if let Some(error) = self.error {
            return Err(error);
        }
        let result = self.record(event);
        self.error = result.err();
        result
    }

    fn record(&mut self, event: &ReplayEvent<'_>) -> Result<()> {
        use ComparisonError::{ActorList, Incomplete};
        let Some(batch) = self.inputs.observe(event)? else {
            match event {
                ReplayEvent::Checkpoint(CheckpointEvent::Metadata(_)) => {
                    self.snapshots.push(Snapshot::default())
                }
                ReplayEvent::Checkpoint(CheckpointEvent::Summary(s)) => verify(
                    &self.snapshots.last().ok_or(Incomplete)?.counts,
                    s.wire_counts.as_ref(),
                )?,
                _ => {}
            }
            return Ok(());
        };
        let records = batch.records;
        if !records.wire_routes.contains(Route::ActorList) {
            return Err(Incomplete);
        }
        let mut snapshot = batch.checkpoint.map(|i| &mut self.snapshots[i]);
        for actor in records.actors {
            let id = actor.actor_net_guid;
            if let Some(s) = snapshot.as_mut() {
                if actor.event == "open" {
                    s.opened.insert(id);
                }
            } else if actor.event == "close" {
                self.main
                    .closes
                    .entry(id)
                    .and_modify(|t| *t = (*t).min(actor.time_ms))
                    .or_insert(actor.time_ms);
            }
        }
        for obs in records.wire_values.ok_or(Incomplete)? {
            if obs.route != Route::ActorList {
                continue;
            }
            let rows = obs.source(records.fields).ok_or(Incomplete)?;
            let ([row], Ok(Value::ActorList(list))) = (rows, &obs.value) else {
                return Err(ActorList);
            };
            let key = (row.actor_net_guid, row.object_net_guid.ok_or(ActorList)?);
            if let Some(s) = snapshot.as_mut() {
                if !list.is_complete() {
                    return Err(ActorList);
                }
                s.counts.observe(rows, &obs.value);
                s.lists.push((key, row.time_ms, list.clone()));
            } else {
                self.counts.observe(rows, &obs.value);
                self.main.push(
                    key,
                    row.time_ms,
                    batch.start + obs.fields.start as u64,
                    list,
                )?;
            }
        }
        Ok(())
    }

    /// Complete only after all main frames, including those at checkpoint times.
    pub fn finish(mut self, replay: &ReplaySummary) -> Result<ActorListHistory> {
        if let Some(error) = self.error {
            return Err(error);
        }
        let headers = self.inputs.finish(replay)?;
        verify(&self.counts, replay.wire_counts.as_ref())?;
        self.main.comparisons = self
            .snapshots
            .into_iter()
            .zip(headers)
            .map(|(snapshot, header)| snapshot.compare(&self.main, header))
            .collect();
        Ok(self.main)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vrf_testkit::{BitWrite, BitWriter};

    fn list(capacity: u32, start: u32, ids: &[u32]) -> ReferenceList {
        let mut writer = BitWriter::new();
        writer.int_packed(capacity);
        for (i, &id) in ids.iter().enumerate() {
            let mut value = BitWriter::new();
            value.int_packed(id);
            writer
                .int_packed(start + i as u32 + 1)
                .int_packed(3)
                .int_packed(value.bit_len())
                .extend_bits(&value)
                .int_packed(0);
        }
        let (raw, bits) = writer.int_packed(0).finish();
        ReferenceList::actors(&raw, bits, 1).unwrap()
    }

    #[test]
    fn the_cutoff_is_inclusive_for_updates_and_closes_but_never_compacts_holes() {
        let mut h = ActorListHistory::default();
        h.push((2, 4), 9, 1, &list(3, 0, &[222, 0, 222])).unwrap();
        h.push((2, 4), 10, 2, &list(3, 0, &[224])).unwrap();
        h.push((2, 4), 10, 3, &list(3, 0, &[220])).unwrap();
        h.push((2, 6), 10, 4, &list(1, 0, &[221])).unwrap();
        h.closes.extend([(220, 10), (222, 11)]);
        assert!(h.contexts().eq([(2, 4), (2, 6)]));
        let main = h.at(2, 4, 10).unwrap();
        assert_eq!(main.field_row_ordinal, 3);
        assert_eq!(main.slots, [Some(220), Some(0), Some(222)]);
        assert_eq!(
            h.predict_at(2, 4, 10).unwrap(),
            [Some(0), Some(0), Some(222)]
        );
        assert_eq!(h.predict_at(2, 4, 11).unwrap(), [Some(0); 3]);
        assert!(h.at(2, 4, 8).is_none());
        assert!(h.at(2, 6, 9).is_none());
        let mut saved = Snapshot::default();
        saved.opened.extend([222, 221]);
        saved.lists.extend([
            ((2, 4), 10, list(3, 0, &[0, 0, 222])),
            ((2, 6), 10, list(1, 0, &[221])),
        ]);
        assert_eq!(
            saved.compare(&h, 9),
            ActorListComparison {
                checked: 2,
                frame_equal: 1,
                projected_equal: 2,
                membership_equal: 2,
                gained: 1,
                cleared: 1,
                closed_at_frame: 1,
                ..Default::default()
            }
        );
    }

    #[test]
    fn missing_baselines_timing_and_conflicts_are_separate() {
        let mut h = ActorListHistory::default();
        h.push((2, 4), 9, 2, &list(2, 1, &[222])).unwrap();
        h.push((2, 4), 10, 3, &list(2, 0, &[220])).unwrap();
        assert_eq!(h.predict_at(2, 4, 9).unwrap(), [None, Some(222)]);
        assert_eq!(
            h.push((2, 4), 8, 4, &list(0, 0, &[])),
            Err(ComparisonError::ActorList)
        );
        assert_eq!(
            h.push((2, 4), 11, 3, &list(0, 0, &[])),
            Err(ComparisonError::ActorList)
        );
        h.closes.insert(222, 10);
        let mut s = Snapshot::default();
        s.lists.extend([
            ((2, 8), 10, list(0, 0, &[])),
            ((2, 4), 8, list(0, 0, &[])),
            ((2, 4), 9, list(2, 0, &[0, 222])),
            ((2, 4), 10, list(0, 0, &[])),
            ((2, 4), 10, list(2, 0, &[220, 224])),
            ((2, 4), 10, list(2, 0, &[220, 222])),
        ]);
        assert_eq!(
            s.compare(&h, 10),
            ActorListComparison {
                checked: 6,
                no_stream: 1,
                no_prior: 1,
                unknown: 1,
                length_changed: 1,
                frame_equal: 1,
                header_equal: 1,
                lost: 1,
                positive_changes: 1,
                ..Default::default()
            }
        );
    }
}
