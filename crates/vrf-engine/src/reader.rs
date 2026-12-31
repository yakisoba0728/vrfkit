#![forbid(unsafe_code)]

use crate::source::{Checked, Source};
use crate::walk::{Job, Target};
use crate::{
    ByteLimit, Decoded, DiagnosticSummary, Fault, MovementMode, Preamble, ReadError, RecordSink,
    ReplaySummary, ReplayVisitor, Routes, SchemaLimits, ValidationSummary,
};
use std::io::{self, Read, Seek};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CheckpointMode {
    #[default]
    Skip,
    Include,
}

/// A copyable read policy. Each builder returns a new policy. The schema
/// limits apply independently to the main stream and to each snapshot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[must_use]
pub struct ReadOptions {
    checkpoints: CheckpointMode,
    movement: MovementMode,
    routes: Routes,
    schema_limits: SchemaLimits,
    #[cfg(all(feature = "native", not(target_arch = "wasm32")))]
    serial: bool,
}

impl ReadOptions {
    pub const fn with_checkpoints(self, checkpoints: CheckpointMode) -> Self {
        Self {
            checkpoints,
            ..self
        }
    }

    pub const fn with_movement(self, movement: MovementMode) -> Self {
        Self { movement, ..self }
    }

    pub const fn with_routes(self, routes: Routes) -> Self {
        Self { routes, ..self }
    }

    pub const fn with_schema_limits(self, schema_limits: SchemaLimits) -> Self {
        Self {
            schema_limits,
            ..self
        }
    }

    pub const fn checkpoints(self) -> CheckpointMode {
        self.checkpoints
    }
    pub const fn movement(self) -> MovementMode {
        self.movement
    }
    pub const fn routes(self) -> Routes {
        self.routes
    }
    pub const fn schema_limits(self) -> SchemaLimits {
        self.schema_limits
    }

    /// Disable native ReplayData read-ahead and its independent file handle.
    #[cfg(all(feature = "native", not(target_arch = "wasm32")))]
    pub const fn with_serial(self, serial: bool) -> Self {
        Self { serial, ..self }
    }

    #[cfg(all(feature = "native", not(target_arch = "wasm32")))]
    pub const fn serial(self) -> bool {
        self.serial
    }
}

/// Reusable options with no retained per-replay state.
#[derive(Debug, Default, Clone, Copy)]
pub struct ReplayReader {
    pub(crate) options: ReadOptions,
}

impl ReplayReader {
    pub const fn new(options: ReadOptions) -> Self {
        Self { options }
    }

    pub const fn options(&self) -> ReadOptions {
        self.options
    }

    /// Header-only parsing also accepts an unmeasured branch.
    pub fn read_metadata(&self, data: &[u8]) -> Result<Preamble, Fault> {
        Ok(vrf_container::preamble(data)?)
    }

    fn slice<'a>(&self, data: &'a [u8]) -> Result<Job<'a>, Fault> {
        let metadata = self.read_metadata(data)?;
        let input = Source::slice(data, metadata.remaining_offset as u64);
        Ok(Job::new(metadata, input, self.options))
    }

    pub fn read<V: ReplayVisitor>(
        &self,
        data: &[u8],
        visitor: &mut V,
    ) -> Result<ReplaySummary, ReadError<V::Error>> {
        let job = self.slice(data)?;
        Ok(job
            .run(Target::Reader(visitor), &mut |_, _| Ok(()))?
            .summary())
    }

    /// Rewind a stable source, validate extents against its length and walk
    /// serially. The caller may lend a non-Send reader, including a window.
    pub fn read_seek<R: Read + Seek, V: ReplayVisitor>(
        &self,
        reader: R,
        visitor: &mut V,
    ) -> Result<ReplaySummary, ReadError<V::Error>> {
        let mut input = Checked(reader);
        let (metadata, source) = Source::seek(&mut input)?;
        let job = Job::new(metadata, source, self.options);
        Ok(job
            .run(Target::Reader(visitor), &mut |_, _| Ok(()))?
            .summary())
    }

    /// Buffer a nonseekable source incrementally before delivering *any*
    /// callback. At the exact limit, probe EOF with one more byte. A refused
    /// source is left exactly one byte over the limit.
    pub fn read_bounded<R: Read, V: ReplayVisitor>(
        &self,
        reader: R,
        limit: ByteLimit,
        visitor: &mut V,
    ) -> Result<ReplaySummary, ReadError<V::Error>> {
        let mut checked = Checked(reader);
        let mut bytes = Vec::new();
        let mut scratch = [0_u8; 8192];
        loop {
            let available = limit.get() - bytes.len();
            let request = available.clamp(1, scratch.len());
            let n = match checked.read(&mut scratch[..request]) {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                result => result?,
            };
            if n == 0 {
                break;
            }
            if n > available {
                return Err(ReadError::InputLimit { limit });
            }
            if bytes.len() + n > bytes.capacity() {
                let desired = bytes
                    .capacity()
                    .saturating_mul(2)
                    .max(scratch.len())
                    .max(bytes.len() + n)
                    .min(limit.get());
                bytes
                    .try_reserve_exact(desired - bytes.len())
                    .map_err(|err| io::Error::new(io::ErrorKind::OutOfMemory, err))?;
            }
            bytes.extend_from_slice(&scratch[..n]);
        }
        self.read(&bytes, visitor)
    }

    pub fn project<S: RecordSink>(
        &self,
        data: &[u8],
        mut sink: S,
    ) -> Result<Decoded<S::Output>, ReadError<S::Error>> {
        let summary = self.read(data, &mut sink)?;
        finish(sink, summary)
    }

    pub fn project_seek<R: Read + Seek, S: RecordSink>(
        &self,
        reader: R,
        mut sink: S,
    ) -> Result<Decoded<S::Output>, ReadError<S::Error>> {
        let summary = self.read_seek(reader, &mut sink)?;
        finish(sink, summary)
    }

    pub fn project_bounded<R: Read, S: RecordSink>(
        &self,
        reader: R,
        limit: ByteLimit,
        mut sink: S,
    ) -> Result<Decoded<S::Output>, ReadError<S::Error>> {
        let summary = self.read_bounded(reader, limit, &mut sink)?;
        finish(sink, summary)
    }

    /// Main-stream framing only. Native events and snapshots are outside the verdict.
    pub fn validate(&self, data: &[u8]) -> Result<ValidationSummary, Fault> {
        self.slice(data)?.validate()
    }

    pub fn validate_seek<R: Read + Seek>(&self, reader: R) -> Result<ValidationSummary, Fault> {
        let mut input = Checked(reader);
        let (metadata, source) = Source::seek(&mut input)?;
        Job::new(metadata, source, self.options).validate()
    }

    /// Decode and count both namespaces without retaining packet rows.
    pub fn diagnose(
        &self,
        data: &[u8],
        include_payloads: bool,
    ) -> Result<DiagnosticSummary, Fault> {
        self.slice(data)?.diagnose(include_payloads)
    }

    pub fn diagnose_seek<R: Read + Seek>(
        &self,
        reader: R,
        include_payloads: bool,
    ) -> Result<DiagnosticSummary, Fault> {
        let mut input = Checked(reader);
        let (metadata, source) = Source::seek(&mut input)?;
        Job::new(metadata, source, self.options).diagnose(include_payloads)
    }
}

pub(crate) fn finish<S: RecordSink>(
    sink: S,
    summary: ReplaySummary,
) -> Result<Decoded<S::Output>, ReadError<S::Error>> {
    let value = sink.finish(&summary).map_err(ReadError::Consumer)?;
    Ok(Decoded { value, summary })
}
