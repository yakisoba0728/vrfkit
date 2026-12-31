#![forbid(unsafe_code)]

use super::{ComparisonError, Result, Sequence, Step, options, through};
use crate::{ReadOptions, RecordSink, ReplayEvent, ReplaySummary, ReplayVisitor};
use std::mem::{Discriminant, discriminant};
use std::sync::Arc;
use vrf_records::{CLASS_NET_CACHE_SUFFIX, FieldRecord, FieldValue, FxHashMap};

/// Short property windows observed in one checkpoint. Numeric actor and
/// object IDs can refer to different objects in different registries.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct CheckpointComparison {
    /// Sum of equal, unequal, no_stream and no_prior.
    pub checked: u64,
    /// Both the width and the payload match the last main write through the frame.
    pub equal: u64,
    pub unequal: u64,
    /// This property identity never occurs in the main stream.
    pub no_stream: u64,
    /// The first matching main write comes later.
    pub no_prior: u64,
    /// Unequal windows with a different bit length.
    pub width_changes: u64,
    /// Exact matches using the first header timestamp as the cutoff.
    pub header_equal: u64,
    /// Matches only at the frame cutoff.
    pub gained: u64,
    /// Matches only at the header cutoff.
    pub lost: u64,
    /// The last main write and the checkpoint field share a timestamp.
    pub same_time: u64,
    pub same_time_unequal: u64,
}

#[derive(PartialEq, Eq, Hash)]
struct Property {
    group: Arc<str>,
    name: Arc<str>,
    actor: u32,
    object: Option<u32>,
    handle: u32,
    checksum: u32,
    kind: Discriminant<FieldValue>,
}

impl Property {
    fn identify(row: &FieldRecord) -> Option<Self> {
        let name = row.field_name.as_ref()?;
        let checksum = row.compatible_checksum?;
        if !(1..=64).contains(&row.bit_count)
            || row.value_str().is_some()
            || name.contains(['.', '['])
            || row.group_path.contains(':')
            || row.group_path.ends_with(CLASS_NET_CACHE_SUFFIX)
        {
            return None;
        }
        Some(Self {
            group: row.group_path.clone(),
            name: name.clone(),
            actor: row.actor_net_guid,
            object: row.object_net_guid,
            handle: row.handle,
            checksum,
            kind: discriminant(&row.value),
        })
    }
}

#[derive(PartialEq, Eq)]
struct Window {
    width: u32,
    bytes: [u8; 8],
}

struct Write {
    ms: u32,
    window: Window,
}

#[derive(Default)]
struct Writes {
    main: Vec<Write>,
    checkpoints: Vec<(usize, Write)>,
}

impl CheckpointComparison {
    fn count(&mut self, main: &[Write], saved: Write, header_ms: u32) {
        let baseline = |time| through(main, time, |write| write.ms);
        let matches = |write: &Write| write.window == saved.window;
        let prior = baseline(saved.ms);
        let at_frame = prior.is_some_and(matches);
        let at_header = baseline(header_ms).is_some_and(matches);
        self.checked += 1;
        self.header_equal += u64::from(at_header);
        self.gained += u64::from(at_frame && !at_header);
        self.lost += u64::from(at_header && !at_frame);
        let Some(last) = prior else {
            self.no_stream += u64::from(main.is_empty());
            self.no_prior += u64::from(!main.is_empty());
            return;
        };
        self.equal += u64::from(at_frame);
        self.unequal += u64::from(!at_frame);
        self.width_changes += u64::from(last.window.width != saved.window.width);
        let simultaneous = last.ms == saved.ms;
        self.same_time += u64::from(simultaneous);
        self.same_time_unequal += u64::from(simultaneous && !at_frame);
    }
}

/// Compare raw, numeric and boolean properties of 1 to 64 bits across
/// independent streams. This opt-in sink retains one window per eligible
/// field. Strings, derived children and RPCs are excluded.
///
/// ```
/// #![forbid(unsafe_code)]
/// use vrf_engine::{CheckpointComparator, ReplayReader};
/// # let bytes = vrf_testkit::replay_preamble();
/// let reader = ReplayReader::new(CheckpointComparator::requirements());
/// let result = reader.project(&bytes, CheckpointComparator::default())?;
/// assert_eq!(result.value.len() as u64, result.summary.checkpoints.chunks);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Default)]
pub struct CheckpointComparator {
    sequence: Sequence,
    properties: FxHashMap<Property, Writes>,
}

impl CheckpointComparator {
    pub fn requirements() -> ReadOptions {
        options()
    }

    /// Feed every event in physical order when sharing a read with other consumers.
    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<()> {
        self.sequence.observe(event, |step| {
            let Step::Rows {
                batch, checkpoint, ..
            } = step
            else {
                return Ok(());
            };
            for row in batch.fields {
                let (Some(raw), Some(property)) =
                    (row.raw_bits.as_deref(), Property::identify(row))
                else {
                    continue;
                };
                let width = row.bit_count;
                if !vrf_decode::is_zero_padded(raw, width) {
                    return Err(ComparisonError::InvalidWindow);
                }
                let mut bytes = [0; 8];
                bytes[..raw.len()].copy_from_slice(raw);
                let write = Write {
                    ms: row.time_ms,
                    window: Window { width, bytes },
                };
                let writes = self.properties.entry(property).or_default();
                match checkpoint {
                    Some(index) => writes.checkpoints.push((index, write)),
                    None => writes.main.push(write),
                }
            }
            Ok(())
        })
    }

    /// Return one result per physical checkpoint, including empty checkpoints.
    pub fn finish(self, summary: &ReplaySummary) -> Result<Vec<CheckpointComparison>> {
        let headers = self.sequence.finish(summary)?;
        let mut totals = vec![CheckpointComparison::default(); headers.len()];
        for Writes {
            mut main,
            checkpoints,
        } in self.properties.into_values()
        {
            if checkpoints.is_empty() {
                continue;
            }
            // A stable sort keeps the last physical write at a tied timestamp.
            main.sort_by_key(|write| write.ms);
            for (index, write) in checkpoints {
                totals[index].count(&main, write, headers[index]);
            }
        }
        Ok(totals)
    }
}

impl ReplayVisitor for CheckpointComparator {
    type Error = ComparisonError;

    fn visit(&mut self, event: ReplayEvent<'_>) -> Result<()> {
        self.observe(&event)
    }
}

impl RecordSink for CheckpointComparator {
    type Output = Vec<CheckpointComparison>;

    fn finish(self, summary: &ReplaySummary) -> Result<Self::Output> {
        self.finish(summary)
    }
}
