//! Bounded, synchronous main-stream projection for a dedicated browser worker.
//! The two traversals must read the same immutable bytes. No metadata, file
//! names or detailed parser errors are exposed by this entry point. The Wasm
//! adapter separately enforces the output and linear-memory ceilings.

mod failure;
mod stream;
#[cfg(test)]
mod tests;
#[cfg(any(test, all(target_arch = "wasm32", target_os = "unknown")))]
pub(super) mod yaw;

pub use failure::Failure;
use stream::{Plan, Stream};

use super::{Bundle, Prepared, Source, Timeline, read_options};
use crate::{
    ReadOptions, ReplayEvent, ReplayRecords, ReplaySummary, SchemaLimits, reader_input::bounded,
};
use std::io::{Read, Seek, SeekFrom};
use std::mem::size_of_val;

const MIB: usize = 1024 * 1024;
/// The host requests confirmation at or above this size, before importing Wasm.
pub const CONFIRM_BYTES: u32 = 48 * MIB as u32;
/// Inclusive encoded input limit.
pub const MAX_INPUT_BYTES: u32 = 64 * MIB as u32;
const MAX_PACKETS: u32 = 2_000_000;
const MAX_FIELDS: u64 = 8_000_000;
const MAX_ACTORS: u64 = 1_000_000;
// A number of measured builds have over two million raw observations. This
// permits 16,384 index blocks (196,616 logical bytes including the sentinel).
const MAX_MOVES: usize = 1 << 22;
const MAX_PLAYERS: usize = 64;
const MAX_BINDINGS: usize = 16_384;
const MAX_ROUNDS: usize = 256;
const MAX_BOUNDARIES: usize = 65_536;
const MAX_RESETS: usize = 4096;
const MAX_PENDING: usize = 8192;
const MAX_SAMPLES: usize = 384_000;
const MAX_STATES: usize = 128_000;
const MAX_EVENTS: usize = 65_536;
const MAX_LOADOUTS: usize = 16_384;
const HZ: u16 = 12;

/// ABI 1 progress phases. Evidence and Motion report logical input offsets.
/// Build is indeterminate and always reports zero for both byte counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Phase {
    Evidence = 1,
    Motion = 2,
    Build = 3,
}

/// Read one immutable seekable input twice, skipping checkpoint bodies. A
/// callback error aborts the job. A successful result is always anonymous,
/// uses the native v1 schema and samples corrected movement at 12 Hz.
pub fn read<R: Read + Seek>(
    input: &mut R,
    mut progress: impl FnMut(Phase, u32, u32) -> Result<(), Failure>,
) -> Result<Bundle, Failure> {
    let n = input.seek(SeekFrom::End(0)).map_err(|_| Failure::Read)?;
    if !(1..=u64::from(MAX_INPUT_BYTES)).contains(&n) {
        return Err(Failure::InputSize);
    }
    let total = n as u32;
    let mut source = Source::new();
    let mut plan = Plan::default();
    let first = pass(
        input,
        total,
        Phase::Evidence,
        read_options(),
        &mut progress,
        |event| {
            if let ReplayEvent::Records(batch) = &event {
                plan.observe(batch.movement)?;
            }
            source.observe_evidence(&event)?;
            if source.timeline.events.len() > MAX_EVENTS || source.actions.len() > MAX_EVENTS {
                return Err(Failure::Budget);
            }
            Ok(())
        },
    )?;
    let Prepared {
        mut view,
        lives,
        builders,
        ..
    } = source.prepare(&first)?;
    if view.players.rows.len() > MAX_PLAYERS
        || view.players.bodies.len() > MAX_BINDINGS
        || view
            .game
            .rounds
            .starts
            .len()
            .max(view.game.rounds.played.len())
            > MAX_ROUNDS
        || view.boundary_count(&lives) > MAX_BOUNDARIES
    {
        return Err(Failure::Budget);
    }
    // Economy still needs the final registry. Resolve the remaining histories
    // before dropping it, but deliver their errors only after motion and rounds.
    let layers = builders.finish(&first, !view.game.rounds.starts.is_empty());
    let expected = Totals::from(first);
    let mut stream = Stream::new(
        plan,
        &view.players,
        &view.classes,
        HZ,
        view.boundaries(&lives),
        lives.calls(),
        &mut view.out.diagnostics,
    )?;
    drop(lives);
    let second = pass(
        input,
        total,
        Phase::Motion,
        ReadOptions::default(),
        &mut progress,
        |event| {
            if let ReplayEvent::Records(batch) = event {
                stream.observe(batch.movement)?;
            }
            Ok(())
        },
    )?;
    if !expected.matches(&second) {
        return Err(Failure::Read);
    }
    let tracks = stream.finish()?;
    progress(Phase::Build, 0, 0)?;
    let (out, players) = view.render(&tracks, &second, || layers)?;
    projection_limits(&out)?;
    Ok(out.finish(players, tracks, &second, HZ))
}

fn projection_limits(out: &Timeline) -> Result<(), Failure> {
    if out.rounds.len() > MAX_ROUNDS
        || out.states.len() > MAX_STATES
        || out.events.len() > MAX_EVENTS
        || out.rounds.iter().map(|r| r.loadouts.len()).sum::<usize>() > MAX_LOADOUTS
    {
        return Err(Failure::Budget);
    }
    Ok(())
}

fn pass<R: Read + Seek>(
    input: &mut R,
    total: u32,
    phase: Phase,
    options: ReadOptions,
    progress: &mut impl FnMut(Phase, u32, u32) -> Result<(), Failure>,
    mut consume: impl FnMut(ReplayEvent<'_>) -> Result<(), Failure>,
) -> Result<ReplaySummary, Failure> {
    progress(phase, 0, total)?;
    let schema = SchemaLimits::default()
        .with_max_groups(2048)
        .with_max_field_slots(262_144)
        .with_max_lookup_rebuilds(128)
        .with_max_guids(131_072)
        .with_max_retained_string_bytes(16 * MIB);
    let mut work = Work::default();
    let r = bounded::read(
        input,
        total,
        options.with_schema_limits(schema),
        |event| {
            if let ReplayEvent::Records(batch) = &event {
                work.accept(*batch)?;
            }
            consume(event)
        },
        |done| progress(phase, done, total),
    )?;
    if r.packets > MAX_PACKETS
        || r.network.partial_resource_limit_failures != 0
        || r.network.channel_state_limit_failures != 0
    {
        return Err(Failure::Budget);
    }
    if (r.field_rows, r.movement_rows, r.actor_rows) != (work.fields, work.moves, work.actors) {
        return Err(Failure::Read);
    }
    Ok(r)
}

#[derive(Default)]
struct Work {
    fields: u64,
    moves: u64,
    actors: u64,
}

impl Work {
    fn accept(&mut self, b: ReplayRecords<'_>) -> Result<(), Failure> {
        self.fields += b.fields.len() as u64;
        self.actors += b.actors.len() as u64;
        self.moves += b.movement.len() as u64;
        if self.fields > MAX_FIELDS
            || self.actors > MAX_ACTORS
            || self.moves > MAX_MOVES as u64
            || b.fields.last().is_some_and(|r| r.packet_id >= MAX_PACKETS)
            || b.actors.last().is_some_and(|r| r.packet_id >= MAX_PACKETS)
            || b.movement
                .last()
                .is_some_and(|r| r.packet_id >= MAX_PACKETS)
        {
            return Err(Failure::Budget);
        }
        // Check borrowed packet storage before projecting into any builder.
        let fields = b.fields.iter().fold(size_of_val(b.fields), |n, r| {
            n.saturating_add(r.variable_bytes())
        });
        let mut other = size_of_val(b.actors)
            .saturating_add(size_of_val(b.movement))
            .saturating_add(size_of_val(b.movement_provenance))
            .saturating_add(size_of_val(b.partials))
            .saturating_add(size_of_val(b.wire_values.unwrap_or_default()));
        for a in b.actors {
            other = other.saturating_add(a.variable_bytes());
        }
        for p in b.partials {
            other = other.saturating_add(p.raw_bits.len());
        }
        if fields > 8 * MIB || other > 4 * MIB {
            return Err(Failure::Budget);
        }
        Ok(())
    }
}

// Compare like-for-like counters only. B needs ordinary movement but no
// companion wire history. Do not keep A's registry alive during B.
struct Totals {
    version: vrf_container::ReplayVersion,
    levels: Vec<(String, u32)>,
    duration: i32,
    compressed: bool,
    frame_times: Option<crate::FrameTimeRange>,
    rows: [u64; 13],
}

impl From<ReplaySummary> for Totals {
    fn from(r: ReplaySummary) -> Self {
        Self {
            rows: Self::rows(&r),
            frame_times: r.frame_times,
            version: r.metadata.header.replay_version,
            levels: r.metadata.header.level_names_and_times,
            duration: r.metadata.info.length_in_ms,
            compressed: r.metadata.info.compressed,
        }
    }
}

impl Totals {
    fn rows(r: &ReplaySummary) -> [u64; 13] {
        [
            u64::from(r.packets),
            u64::from(r.frames),
            r.replay_data_chunks,
            r.skipped_checkpoint_chunks,
            r.unknown_chunks,
            r.replay_data_trailing_bytes,
            r.event_chunks,
            r.event_trailing_bytes,
            r.field_rows,
            r.actor_rows,
            r.movement_rows,
            r.partial_rows,
            r.decode_error_count,
        ]
    }

    fn matches(&self, r: &ReplaySummary) -> bool {
        self.rows == Self::rows(r)
            && self.frame_times == r.frame_times
            && self.version == r.metadata.header.replay_version
            && self.levels == r.metadata.header.level_names_and_times
            && self.duration == r.metadata.info.length_in_ms
            && self.compressed == r.metadata.info.compressed
    }
}
