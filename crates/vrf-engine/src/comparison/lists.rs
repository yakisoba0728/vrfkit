#![forbid(unsafe_code)]

use super::{ComparisonError, Result, Sequence, Step, options, through};
use crate::{
    Counts, ReadOptions, RecordSink, ReplayEvent, ReplayRecords, ReplaySummary, ReplayVisitor,
    Route, Routes,
};
use std::collections::BTreeMap;
use vrf_decode::wire::{ReferenceList, RouteCounts, Value};
use vrf_records::{FxHashMap, FxHashSet};

use ComparisonError::{ActorList, Incomplete};
type Context = (u32, u32);

/// The state after a main-stream Actors update. Unwritten slots without a
/// baseline are None. An explicit null is Some(0).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct ActorListState {
    pub field_row_ordinal: u64,
    pub time_ms: u32,
    pub slots: Vec<Option<u32>>,
}

/// Results for the lists actually present in a single checkpoint.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct ActorListComparison {
    pub checked: u64,
    /// The item and context never occur together in the main stream.
    pub no_stream: u64,
    /// The first main update for this pair occurs after the frame.
    pub no_prior: u64,
    /// At least one slot at the frame has no known value.
    pub unknown: u64,
    pub length_changed: u64,
    /// Exact matches through the first chunk header time.
    pub header_equal: u64,
    /// Exact matches through the saved frame time.
    pub frame_equal: u64,
    /// Matches after clearing actors closed through the frame.
    pub projected_equal: u64,
    /// Matches after clearing actors absent from the checkpoint's open events.
    pub membership_equal: u64,
    /// The close rule turned a mismatch into a match.
    pub gained: u64,
    /// The close rule turned a match into a mismatch.
    pub lost: u64,
    /// Changed slots saved as null, in lists of equal length.
    pub cleared: u64,
    /// Cleared slots whose first close has the frame's timestamp.
    pub closed_at_frame: u64,
    /// Changed slots with a nonzero saved ID.
    pub positive_changes: u64,
}

/// Main updates indexed by (item actor, transition context) and independent
/// comparisons for every checkpoint. Slot indices survive clears and closes.
#[derive(Default)]
pub struct ActorListHistory {
    updates: BTreeMap<Context, Vec<ActorListState>>,
    first_close: FxHashMap<u32, u32>,
    results: Vec<ActorListComparison>,
}

impl ActorListHistory {
    /// Iterate observed pairs in ascending numeric order.
    pub fn contexts(&self) -> impl ExactSizeIterator<Item = Context> + '_ {
        self.updates.keys().copied()
    }

    #[must_use]
    pub fn updates(&self, item: u32, context: u32) -> &[ActorListState] {
        self.updates
            .get(&(item, context))
            .map_or(&[], Vec::as_slice)
    }

    /// Last update at or before the cutoff, breaking ties by physical order.
    #[must_use]
    pub fn at(&self, item: u32, context: u32, time_ms: u32) -> Option<&ActorListState> {
        through(self.updates(item, context), time_ms, |state| state.time_ms)
    }

    fn projected(&self, actor: u32, cutoff: u32) -> u32 {
        match self.first_close.get(&actor) {
            Some(&time) if time <= cutoff => 0,
            _ => actor,
        }
    }

    /// Apply all recorded closes through the cutoff without compacting the list.
    #[must_use]
    pub fn predict_at(&self, item: u32, context: u32, time_ms: u32) -> Option<Vec<Option<u32>>> {
        let mut result = self.at(item, context, time_ms)?.slots.clone();
        for actor in result.iter_mut().flatten() {
            *actor = self.projected(*actor, time_ms);
        }
        Some(result)
    }

    #[must_use]
    pub fn comparisons(&self) -> &[ActorListComparison] {
        &self.results
    }

    /// Read and compare all lists using only the ActorList route.
    #[cfg(all(feature = "native", not(target_arch = "wasm32")))]
    pub fn read_path(
        path: impl AsRef<std::path::Path>,
    ) -> std::result::Result<(Self, ReplaySummary), crate::ReadError<ComparisonError>> {
        let reader = crate::ReplayReader::new(ActorListComparator::requirements());
        let decoded = reader.project_path(path, ActorListComparator::default())?;
        Ok((decoded.value, decoded.summary))
    }

    fn update(&mut self, key: Context, ms: u32, ordinal: u64, list: &ReferenceList) -> Result<()> {
        let history = self.updates.entry(key).or_default();
        let mut slots = match history.last() {
            Some(last) if last.time_ms > ms || last.field_row_ordinal >= ordinal => {
                return Err(ActorList);
            }
            Some(last) if !list.is_complete() => last.slots.clone(),
            _ => Vec::with_capacity(usize::from(list.capacity())),
        };
        list.apply(&mut slots);
        history.push(ActorListState {
            time_ms: ms,
            field_row_ordinal: ordinal,
            slots,
        });
        Ok(())
    }
}

struct SavedList {
    key: Context,
    ms: u32,
    slots: Vec<u32>,
}

#[derive(Default)]
struct Snapshot {
    counts: RouteCounts,
    opened: FxHashSet<u32>,
    lists: Vec<SavedList>,
}

impl ActorListComparison {
    fn compare(
        &mut self,
        saved: &SavedList,
        history: &ActorListHistory,
        header: u32,
        opened: &FxHashSet<u32>,
    ) {
        self.checked += 1;
        let (item, context) = saved.key;
        let equal = |state: &ActorListState| {
            state
                .slots
                .iter()
                .copied()
                .eq(saved.slots.iter().copied().map(Some))
        };
        self.header_equal += u64::from(history.at(item, context, header).is_some_and(equal));
        let Some(prior) = history.at(item, context, saved.ms) else {
            let missing = history.updates(item, context).is_empty();
            self.no_stream += u64::from(missing);
            self.no_prior += u64::from(!missing);
            return;
        };
        self.unknown += u64::from(prior.slots.contains(&None));
        if prior.slots.len() != saved.slots.len() {
            self.length_changed += 1;
            return;
        }
        let mut projected = true;
        let mut membership = true;
        for (&slot, &observed) in prior.slots.iter().zip(&saved.slots) {
            let Some(actor) = slot else {
                projected = false;
                membership = false;
                continue;
            };
            let present = if opened.contains(&actor) { actor } else { 0 };
            membership &= present == observed;
            projected &= history.projected(actor, saved.ms) == observed;
            if observed != actor {
                if observed == 0 {
                    self.cleared += 1;
                    self.closed_at_frame +=
                        u64::from(history.first_close.get(&actor) == Some(&saved.ms));
                } else {
                    self.positive_changes += 1;
                }
            }
        }
        let exact = equal(prior);
        self.frame_equal += u64::from(exact);
        self.membership_equal += u64::from(membership);
        self.projected_equal += u64::from(projected);
        self.gained += u64::from(!exact && projected);
        self.lost += u64::from(exact && !projected);
    }
}

fn verify(counts: Option<&Counts>, observed: &RouteCounts) -> Result<()> {
    let counts = counts.ok_or(Incomplete)?;
    if !counts.routes.contains(Route::ActorList) || counts.get(Route::ActorList) != observed {
        return Err(Incomplete);
    }
    Ok(())
}

/// Collect sparse main-stream list updates and complete checkpoint lists.
/// This opt-in sink retains the expanded history and all saved comparisons.
#[derive(Default)]
pub struct ActorListComparator {
    sequence: Sequence,
    history: ActorListHistory,
    counts: RouteCounts,
    snapshots: Vec<Snapshot>,
}

impl ActorListComparator {
    pub fn requirements() -> ReadOptions {
        options().with_routes(Routes::only(&[Route::ActorList]))
    }

    /// Supply the complete callback sequence, including empty snapshots.
    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<()> {
        self.sequence.observe(event, |step| {
            match step {
                Step::Begin => self.snapshots.push(Snapshot::default()),
                Step::End(summary) => verify(
                    summary.wire_counts.as_ref(),
                    &self.snapshots.last().ok_or(Incomplete)?.counts,
                )?,
                Step::Rows {
                    batch,
                    first_field,
                    checkpoint,
                } => {
                    let snapshot = checkpoint.map(|index| &mut self.snapshots[index]);
                    collect(
                        batch,
                        first_field,
                        snapshot,
                        &mut self.history,
                        &mut self.counts,
                    )?;
                }
                Step::Other => {}
            }
            Ok(())
        })
    }

    /// Validate observed route totals before producing any comparisons.
    pub fn finish(mut self, summary: &ReplaySummary) -> Result<ActorListHistory> {
        let headers = self.sequence.finish(summary)?;
        verify(summary.wire_counts.as_ref(), &self.counts)?;
        self.history.results.reserve(headers.len());
        for (header, snapshot) in headers.into_iter().zip(self.snapshots) {
            let mut counts = ActorListComparison::default();
            for list in &snapshot.lists {
                counts.compare(list, &self.history, header, &snapshot.opened);
            }
            self.history.results.push(counts);
        }
        Ok(self.history)
    }
}

fn collect(
    batch: ReplayRecords<'_>,
    first_field: u64,
    mut snapshot: Option<&mut Snapshot>,
    history: &mut ActorListHistory,
    counts: &mut RouteCounts,
) -> Result<()> {
    if !batch.wire_routes.contains(Route::ActorList) {
        return Err(Incomplete);
    }
    for actor in batch.actors {
        let id = actor.actor_net_guid;
        match (snapshot.as_deref_mut(), actor.event) {
            (Some(saved), "open") => {
                saved.opened.insert(id);
            }
            (None, "close") => {
                let time = history.first_close.entry(id).or_insert(actor.time_ms);
                *time = (*time).min(actor.time_ms);
            }
            _ => {}
        }
    }
    for observation in batch.wire_values.ok_or(Incomplete)? {
        if observation.route != Route::ActorList {
            continue;
        }
        let rows = observation.source(batch.fields).ok_or(Incomplete)?;
        let ([row], Ok(Value::ActorList(list))) = (rows, &observation.value) else {
            return Err(ActorList);
        };
        let key = (row.actor_net_guid, row.object_net_guid.ok_or(ActorList)?);
        if let Some(saved) = snapshot.as_deref_mut() {
            if !list.is_complete() {
                return Err(ActorList);
            }
            saved.counts.observe(rows, &observation.value);
            saved.lists.push(SavedList {
                key,
                ms: row.time_ms,
                slots: list.writes().iter().map(|&(_, id)| id).collect(),
            });
        } else {
            counts.observe(rows, &observation.value);
            let ordinal = first_field + observation.fields.start as u64;
            history.update(key, row.time_ms, ordinal, list)?;
        }
    }
    Ok(())
}

impl ReplayVisitor for ActorListComparator {
    type Error = ComparisonError;

    fn visit(&mut self, event: ReplayEvent<'_>) -> Result<()> {
        self.observe(&event)
    }
}

impl RecordSink for ActorListComparator {
    type Output = ActorListHistory;

    fn finish(self, summary: &ReplaySummary) -> Result<Self::Output> {
        self.finish(summary)
    }
}
