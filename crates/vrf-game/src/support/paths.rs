#![forbid(unsafe_code)]

//! Native path support. When the facade enables vrf-engine/native its inherent
//! methods select the prefetched file reader. Standalone game builds use the
//! same bounded, serial seek traversal.
use std::path::Path;
use vrf_engine::{Decoded, ReadError, RecordSink, ReplayReader, ReplaySummary, ReplayVisitor};

#[allow(
    dead_code,
    reason = "the native engine has a higher-priority inherent method"
)]
trait SeekPath {
    fn read_path<V: ReplayVisitor>(
        &self,
        path: impl AsRef<Path>,
        visitor: &mut V,
    ) -> Result<ReplaySummary, ReadError<V::Error>>;
}

impl SeekPath for ReplayReader {
    fn read_path<V: ReplayVisitor>(
        &self,
        path: impl AsRef<Path>,
        visitor: &mut V,
    ) -> Result<ReplaySummary, ReadError<V::Error>> {
        self.read_seek(std::fs::File::open(path)?, visitor)
    }
}

pub(crate) fn visit<V: ReplayVisitor>(
    reader: ReplayReader,
    path: impl AsRef<Path>,
    visitor: &mut V,
) -> Result<ReplaySummary, ReadError<V::Error>> {
    reader.read_path(path, visitor)
}

pub(crate) fn project<S: RecordSink>(
    reader: ReplayReader,
    path: impl AsRef<Path>,
    mut sink: S,
) -> Result<Decoded<S::Output>, ReadError<S::Error>> {
    let summary = visit(reader, path, &mut sink)?;
    let value = sink.finish(&summary).map_err(ReadError::Consumer)?;
    Ok(Decoded { summary, value })
}
