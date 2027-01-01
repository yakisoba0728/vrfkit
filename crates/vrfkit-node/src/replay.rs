#![forbid(unsafe_code)]

use crate::error::{Failure, Result};
use crate::report::{self, Inventory, Validation};
use std::io::{self, Cursor, Write};
use vrf_container::ChunkIter;
use vrfkit::gameplay::timeline;
use vrfkit::{
    Decoded, Fault, ReadError, ReadOptions, RecordSink, ReplayFile, ReplayReader, gameplay, vrfview,
};

const MAX_INPUT: u64 = 256 << 20;

pub fn check_size(bytes: u64) -> Result<()> {
    match bytes {
        0 => Err(Failure::Empty),
        n if n > MAX_INPUT => Err(Failure::TooLarge),
        _ => Ok(()),
    }
}

/// Path operations keep a checked file handle. In-memory operations use
/// the seek reader so they enforce exactly the same header limit.
pub enum Replay<'a> {
    File(ReplayFile),
    Bytes(&'a [u8]),
}

impl<'a> Replay<'a> {
    pub fn path(path: &str) -> Result<Self> {
        // Avoid opening pipes, and reject large inputs before parsing. Check
        // the extent again on the handle the engine will actually walk.
        let metadata = std::fs::metadata(path).map_err(|_| Failure::Io)?;
        if !metadata.is_file() {
            return Err(Failure::Io);
        }
        check_size(metadata.len())?;
        let file = ReplayFile::open(path)?;
        check_size(file.len())?;
        Ok(Self::File(file))
    }

    pub fn bytes(data: &'a [u8]) -> Result<Self> {
        check_size(data.len() as u64)?;
        Ok(Self::Bytes(data))
    }

    pub fn inspect(self, redact: bool) -> Result<String> {
        let mut counts = Inventory::default();
        let metadata = match self {
            Self::File(file) => {
                let fields = report::metadata(file.metadata(), file.len(), redact);
                file.for_each_header(|kind, size| counts.add(kind, size))?;
                fields
            }
            Self::Bytes(bytes) => {
                let preamble =
                    vrfkit::read_preamble_seek(&mut Cursor::new(bytes)).map_err(Fault::from)?;
                for chunk in ChunkIter::new(bytes, preamble.remaining_offset) {
                    let chunk = chunk.map_err(|_| Failure::Container)?;
                    counts.add(chunk.chunk_type, chunk.size_in_bytes as usize);
                }
                report::metadata(&preamble, bytes.len() as u64, redact)
            }
        };
        Ok(counts.finish(metadata))
    }

    pub fn validate(self, redact: bool) -> Result<Validation> {
        let summary = match self {
            Self::File(file) => file.validate(ReadOptions::default()),
            Self::Bytes(bytes) => ReplayReader::default().validate_seek(Cursor::new(bytes)),
        }?;
        Ok(report::validation(&summary, redact))
    }

    fn project<S: RecordSink>(
        self,
        options: ReadOptions,
        mut sink: S,
    ) -> std::result::Result<Decoded<S::Output>, ReadError<S::Error>> {
        match self {
            Self::Bytes(bytes) => ReplayReader::new(options).project_seek(Cursor::new(bytes), sink),
            Self::File(file) => {
                let summary = file.read(options, &mut sink, |_, _| Ok(()))?;
                let value = sink.finish(&summary).map_err(ReadError::Consumer)?;
                Ok(Decoded { summary, value })
            }
        }
    }

    pub fn gameplay(self) -> Result<String> {
        let builder = gameplay::MatchBuilder::default();
        let game = self.project(builder.requirements(), builder)?;
        game.value
            .to_json(&game.summary)
            .map_err(|_| Failure::Decode)
    }

    pub fn timeline(self, mask: timeline::EventMask, max_length: usize) -> Result<String> {
        let builder = timeline::Builder::new(mask);
        let decoded =
            self.project(builder.requirements(), builder)
                .map_err(|error| match error {
                    ReadError::Consumer(timeline::Error::Limit) => Failure::Limit,
                    other => other.into(),
                })?;
        let text = decoded.value.to_json();
        // The projection is ASCII. Its byte length is also the number of
        // UTF-16 code units V8 must accept for this one string.
        if text.len() > max_length {
            return Err(Failure::Limit);
        }
        Ok(text)
    }

    pub fn view(self, options: vrfview::Options, gzip: bool) -> Result<Vec<u8>> {
        let bundle = self
            .project(options.requirements(), vrfview::Builder::new(options))
            .map_err(|error| match error {
                ReadError::Consumer(vrfview::ViewError::Capacity) => Failure::Limit,
                other => other.into(),
            })?
            .value;
        let mut output = Output::default();
        if gzip {
            bundle.write_gzip(&mut output).map_err(|_| Failure::Limit)?;
        } else {
            bundle.write_json(&mut output).map_err(|_| Failure::Limit)?;
            // write_gzip includes the LF inside the member.
            output.write_all(b"\n").map_err(|_| Failure::Limit)?;
        }
        Ok(output.0)
    }
}

/// Bound the completed document, including the gzip trailer. Compression
/// streams directly to the destination without materializing a JSON copy.
#[derive(Default)]
struct Output(Vec<u8>);

impl Write for Output {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > (512 << 20) - self.0.len() {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        self.0
            .try_reserve(bytes.len())
            .map_err(|_| io::ErrorKind::OutOfMemory)?;
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
