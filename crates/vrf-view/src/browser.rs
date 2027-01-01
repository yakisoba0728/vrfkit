#![forbid(unsafe_code)]

//! Synchronous projection of one immutable, seekable replay in a browser worker.
//!
//! Only redacted bundles and the fixed ABI 1 failure codes cross this boundary.
//! The reader does not retain the input or a second copy of the JSON.

mod budget;
mod failure;
mod order;
#[cfg(any(test, all(target_arch = "wasm32", target_os = "unknown")))]
pub(crate) mod yaw;

pub use failure::Failure;
pub use vrf_engine::browser::{MAX_INPUT_BYTES, MAX_WINDOW_BYTES};

use crate::{Bundle, Options, projection::Evidence};
use std::io::{Read, Seek, SeekFrom};
use vrf_engine::{ReadOptions, ReplayEvent, ReplaySummary};

/// Ask for user confirmation before importing the worker at this size.
pub const CONFIRM_BYTES: u32 = 48 << 20;
/// Maximum size of the worker's compact JSON, without a trailing LF.
pub const MAX_OUTPUT_BYTES: u32 = 48 << 20;

const MAX_MOVES: usize = 1 << 22;
const MAX_ROUNDS: usize = 256;
const MAX_EVENTS: usize = 131_072;
const MAX_RESETS: usize = 4096;
const MAX_SAMPLES: usize = 384_000;

/// Byte counts describe logical input offsets. Build reports (0, 0).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Phase {
    Evidence = 1,
    Motion = 2,
    Build = 3,
}

/// One bounded evidence pass for main-stream reports. Returned metadata
/// and borrowed events are private. Callers must select public fields.
/// Materialize movement batches so the budget can verify their row counts.
pub fn read_evidence(
    input: &mut (impl Read + Seek),
    total: u32,
    options: ReadOptions,
    mut progress: impl FnMut(Phase, u32, u32) -> Result<(), Failure>,
    receive: impl FnMut(ReplayEvent<'_>) -> Result<(), Failure>,
) -> Result<ReplaySummary, Failure> {
    if total == 0 || total > MAX_INPUT_BYTES {
        return Err(Failure::InputSize);
    }
    budget::traverse(
        input,
        total,
        Phase::Evidence,
        options.with_movement(vrf_engine::MovementMode::Rows),
        &mut progress,
        receive,
    )
}

/// Traverse an immutable input twice and check the serialized size before
/// returning the 12 Hz document. A callback failure cancels immediately.
pub fn convert<R: Read + Seek>(
    input: &mut R,
    progress: impl FnMut(Phase, u32, u32) -> Result<(), Failure>,
) -> Result<Bundle, Failure> {
    convert_counted(input, progress).map(|(bundle, _)| bundle)
}

pub use convert as read;

/// Like [convert], also returning the checked byte count for a host that
/// allocates its output buffer before calling [Bundle::write_json].
pub fn convert_counted<R: Read + Seek>(
    input: &mut R,
    mut progress: impl FnMut(Phase, u32, u32) -> Result<(), Failure>,
) -> Result<(Bundle, u32), Failure> {
    let length = input.seek(SeekFrom::End(0)).map_err(|_| Failure::Read)?;
    if length == 0 || length > u64::from(MAX_INPUT_BYTES) {
        return Err(Failure::InputSize);
    }
    let total = length as u32;
    let options = Options::default();
    let mut evidence = Evidence::default();
    let mut index = order::Index::default();
    let first = budget::traverse(
        input,
        total,
        Phase::Evidence,
        options.requirements(),
        &mut progress,
        |event| {
            if let ReplayEvent::Records(rows) = &event {
                index.extend(rows.movement)?;
            }
            evidence.observe(&event)?;
            if evidence.timeline.events.len() > MAX_EVENTS || evidence.actions.len() > MAX_EVENTS {
                return Err(Failure::Budget);
            }
            Ok(())
        },
    )?;
    let (mut view, builders) = evidence.resolve(&first)?;
    budget::before_motion(&view)?;

    // The registry is large. Finish the layers that need it now, but only
    // surface their errors after motion and round validation, as on native.
    let histories = builders.finish(&view, &first);
    let matches = signature(first);
    let sampler = view.sampling(options.sample_hz(), Some((MAX_RESETS, MAX_SAMPLES)))?;
    let mut stream = index.begin(sampler)?;
    let second = budget::traverse(
        input,
        total,
        Phase::Motion,
        ReadOptions::default(),
        &mut progress,
        |event| match event {
            ReplayEvent::Records(rows) => stream.extend(rows.movement),
            _ => Ok(()),
        },
    )?;
    if !matches(&second) {
        return Err(Failure::Read);
    }
    let tracks = stream.finish()?;
    progress(Phase::Build, 0, 0)?;
    let (timeline, players) = view.render(&tracks, &second, |_| histories)?;
    budget::after_motion(&timeline)?;
    let bundle = timeline.bundle(players, tracks, &second, options.sample_hz());
    let length = budget::measure(&bundle)?;
    Ok((bundle, length))
}

// The second traversal has no wire companions. Retain only the counters and
// header fields common to both passes, releasing all other evidence here.
fn signature(first: ReplaySummary) -> impl FnOnce(&ReplaySummary) -> bool {
    fn counts(r: &ReplaySummary) -> [u64; 13] {
        [
            r.frames.into(),
            r.packets.into(),
            r.replay_data_chunks,
            r.replay_data_trailing_bytes,
            r.skipped_checkpoint_chunks,
            r.unknown_chunks,
            r.event_chunks,
            r.event_trailing_bytes,
            r.field_rows,
            r.actor_rows,
            r.partial_rows,
            r.movement_rows,
            r.decode_error_count,
        ]
    }

    let rows = counts(&first);
    let times = first.frame_times;
    let header = first.metadata.header;
    let info = first.metadata.info;
    move |second| {
        let replay = &second.metadata;
        rows == counts(second)
            && times == second.frame_times
            && header.replay_version == replay.header.replay_version
            && header.level_names_and_times == replay.header.level_names_and_times
            && info.length_in_ms == replay.info.length_in_ms
            && info.compressed == replay.info.compressed
    }
}
