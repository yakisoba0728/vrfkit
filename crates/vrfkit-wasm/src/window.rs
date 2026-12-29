#![forbid(unsafe_code)]

//! A range becomes readable only after the entire callback succeeds.

use crate::output::Document;
pub use pending::Failure;
use std::io::{self, ErrorKind, Read, Seek, SeekFrom};
use vrfkit::browser::{MAX_INPUT_BYTES, MAX_WINDOW_BYTES};

pub struct Window<F> {
    size: u32,
    cursor: u32,
    cached: std::ops::Range<u32>,
    scratch: Vec<u8>,
    fetch: F,
}

impl<F> Window<F> {
    pub fn new(bytes: f64, fetch: F) -> Result<Self, Failure> {
        if !(1.0..=f64::from(MAX_INPUT_BYTES)).contains(&bytes) || bytes != bytes.trunc() {
            return Err(Failure::InputSize);
        }
        let size = bytes as u32;
        let capacity = MAX_WINDOW_BYTES.min(size as usize);
        let mut scratch = Vec::new();
        scratch
            .try_reserve_exact(capacity)
            .map_err(|_| Failure::Budget)?;
        scratch.resize(capacity, 0);
        Ok(Self {
            size,
            cursor: 0,
            cached: 0..0,
            scratch,
            fetch,
        })
    }
}

impl<F: FnMut(u32, &mut [u8]) -> io::Result<()>> Read for Window<F> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() || self.cursor == self.size {
            return Ok(0);
        }
        if !self.cached.contains(&self.cursor) {
            self.cached = 0..0;
            let len = (self.size - self.cursor).min(MAX_WINDOW_BYTES as u32);
            (self.fetch)(self.cursor, &mut self.scratch[..len as usize])?;
            self.cached = self.cursor..self.cursor + len;
        }
        let offset = (self.cursor - self.cached.start) as usize;
        let copied = out.len().min((self.cached.end - self.cursor) as usize);
        out[..copied].copy_from_slice(&self.scratch[offset..offset + copied]);
        self.cursor += copied as u32;
        Ok(copied)
    }
}

impl<F> Seek for Window<F> {
    fn seek(&mut self, request: SeekFrom) -> io::Result<u64> {
        let end = u64::from(self.size);
        let cursor = match request {
            SeekFrom::Start(at) => Some(at),
            SeekFrom::Current(delta) => u64::from(self.cursor).checked_add_signed(delta),
            SeekFrom::End(delta) => end.checked_add_signed(delta),
        }
        .filter(|&pos| pos <= end)
        .ok_or(ErrorKind::InvalidInput)?;
        if request == SeekFrom::End(0) {
            // Each engine traversal starts with an extent probe.
            self.cached = 0..0;
        }
        self.cursor = cursor as u32;
        Ok(cursor)
    }
}

/// Own the input until the final traversal, then release it before counting.
pub fn convert_bounded_stream<F>(
    mut input: Window<F>,
    mut progress: impl FnMut(u32, u32, u32) -> Result<(), Failure>,
) -> Result<Box<Document<'static>>, Failure>
where
    F: FnMut(u32, &mut [u8]) -> io::Result<()>,
{
    pending::validate(&mut input, &mut progress)?;
    // Wave 3C hook: call vrfkit::vrfview::browser::convert
    // Never expose a synthetic bundle or partially decoded evidence.
    Err(Failure::Decode)
}

// Remove this module when the projection owns admission and failure mapping.
mod pending {
    use super::{ErrorKind, Window, io};
    use std::mem::size_of_val;
    use vrfkit::{
        ContainerError, Fault, ReadError, ReadOptions, ReplayEvent, ReplayRecords, Routes,
        SchemaError, SchemaLimits, browser,
    };

    /// The numeric values are public ABI. No diagnostic crosses the JS boundary.
    #[derive(Debug, Copy, Clone, PartialEq, Eq)]
    #[repr(u32)]
    pub enum Failure {
        InputSize = 1,
        Read = 2,
        Container = 3,
        Version = 4,
        Encrypted = 5,
        Decode = 6,
        Roster = 7,
        Movement = 8,
        Timing = 9,
        Budget = 10,
        OrderLimit = 11,
        OutputLimit = 12,
        Privacy = 13,
        Callback = 14,
        Serialize = 15,
    }

    fn classify(error: ReadError<Failure>) -> Failure {
        use ContainerError as C;
        match error {
            ReadError::Consumer(code) => code,
            ReadError::InputLimit { .. } => Failure::InputSize,
            ReadError::Replay(fault) => match fault {
                Fault::Io(e) if e.kind() == ErrorKind::OutOfMemory => Failure::Budget,
                Fault::Io(_) => Failure::Read,
                Fault::UnsupportedBranch(_) => Failure::Version,
                Fault::Container(e) => match e.downcast_ref::<C>() {
                    Some(C::EncryptedNotSupported | C::EncryptedWithoutKey) => Failure::Encrypted,
                    Some(
                        C::MissingLocalReplayVersion
                        | C::UnsupportedLocalReplayVersion { .. }
                        | C::UnsupportedFileVersion { .. }
                        | C::UnexpectedEngineNetProtoVersion { .. }
                        | C::UnexpectedNetworkVersion { .. },
                    ) => Failure::Version,
                    Some(
                        C::OodleOutputSizeMismatch { .. }
                        | C::OodleDecompression(_)
                        | C::OodleUnsupported { .. },
                    ) => Failure::Decode,
                    _ => Failure::Container,
                },
                // The current facade erases FrameError. Match only the fixed
                // clock diagnostic until the viewer can downcast it directly.
                Fault::Frame(e)
                    if e.to_string()
                        .strip_prefix("frame time ")
                        .and_then(|s| {
                            s.strip_suffix(" s is outside the representable millisecond range")
                        })
                        .is_some_and(|s| s.parse::<f32>().is_ok()) =>
                {
                    Failure::Timing
                }
                Fault::Frame(e) | Fault::Schema(e) => {
                    let mut cause: &(dyn std::error::Error + 'static) = &*e;
                    loop {
                        if matches!(
                            cause.downcast_ref::<SchemaError>(),
                            Some(SchemaError::ResourceLimit { .. })
                        ) {
                            return Failure::Budget;
                        }
                        let Some(next) = cause.source() else {
                            return Failure::Decode;
                        };
                        cause = next;
                    }
                }
                _ => Failure::Decode,
            },
        }
    }

    const PACKETS: u32 = 2_000_000;

    #[derive(Default)]
    struct Work {
        fields: u64,
        actors: u64,
        moves: u64,
    }

    impl Work {
        fn accept(&mut self, batch: ReplayRecords<'_>) -> Result<(), Failure> {
            self.fields += batch.fields.len() as u64;
            self.actors += batch.actors.len() as u64;
            self.moves += batch.movement_count;
            if self.fields > 8_000_000
                || self.actors > 1_000_000
                || self.moves > 1 << 22
                || batch.fields.last().is_some_and(|r| r.packet_id >= PACKETS)
                || batch.actors.last().is_some_and(|r| r.packet_id >= PACKETS)
                || batch
                    .movement
                    .last()
                    .is_some_and(|r| r.packet_id >= PACKETS)
            {
                return Err(Failure::Budget);
            }
            let fields = batch
                .fields
                .iter()
                .map(|r| r.variable_bytes())
                .fold(size_of_val(batch.fields), usize::saturating_add);
            let other = [
                size_of_val(batch.movement),
                size_of_val(batch.movement_provenance),
                size_of_val(batch.actors),
                size_of_val(batch.partials),
                size_of_val(batch.wire_values.unwrap_or_default()),
            ]
            .into_iter()
            .chain(batch.actors.iter().map(|r| r.variable_bytes()))
            .chain(batch.partials.iter().map(|p| p.raw_bits.len()))
            .fold(0, usize::saturating_add);
            if fields > 8 << 20 || other > 4 << 20 {
                return Err(Failure::Budget);
            }
            Ok(())
        }
    }

    pub(super) fn validate<F>(
        input: &mut Window<F>,
        progress: &mut impl FnMut(u32, u32, u32) -> Result<(), Failure>,
    ) -> Result<(), Failure>
    where
        F: FnMut(u32, &mut [u8]) -> io::Result<()>,
    {
        let total = input.size;
        let limits = SchemaLimits::default()
            .with_max_groups(2048)
            .with_max_field_slots(262_144)
            .with_max_lookup_rebuilds(128)
            .with_max_guids(131_072)
            .with_max_retained_string_bytes(16 << 20);
        let mut pass = |phase, routes| {
            progress(phase, 0, total)?;
            let mut work = Work::default();
            let summary = browser::read(
                input,
                total,
                ReadOptions::default()
                    .with_schema_limits(limits)
                    .with_routes(routes),
                |event| match event {
                    ReplayEvent::Records(rows) => work.accept(rows),
                    _ => Ok(()),
                },
                |done| progress(phase, done, total),
            )
            .map_err(classify)?;
            if summary.packets > PACKETS
                || summary.network.channel_state_limit_failures != 0
                || summary.network.partial_resource_limit_failures != 0
            {
                return Err(Failure::Budget);
            }
            if (
                summary.field_rows,
                summary.actor_rows,
                summary.movement_rows,
            ) != (work.fields, work.actors, work.moves)
            {
                return Err(Failure::Read);
            }
            // Drop the registry and diagnostics before the next pass.
            Ok((
                summary.metadata,
                summary.frame_times,
                [
                    u64::from(summary.frames),
                    u64::from(summary.packets),
                    summary.replay_data_chunks,
                    summary.replay_data_trailing_bytes,
                    summary.event_chunks,
                    summary.event_trailing_bytes,
                    summary.skipped_checkpoint_chunks,
                    summary.unknown_chunks,
                    summary.partial_rows,
                    summary.decode_error_count,
                    work.fields,
                    work.actors,
                    work.moves,
                ],
            ))
        };
        if pass(1, Routes::GAMEPLAY)? != pass(2, Routes::NONE)? {
            return Err(Failure::Read);
        }
        progress(3, 0, 0)
    }
}
