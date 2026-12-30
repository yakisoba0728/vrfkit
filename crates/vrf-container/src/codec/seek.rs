#![forbid(unsafe_code)]

//! Index framing bytes for a stable seekable source. The second pass feeds
//! the frozen headers to the decoder and fetches only bounded body ranges.
//! No compressed body needs to be retained between the two passes.

use super::{Action, Result, check_length, guarded, invalid};
use std::io::{self, Read, Seek, SeekFrom};
use std::ops::Range;

trait ReadSeek: Read + Seek {}
impl<T: Read + Seek> ReadSeek for T {}

/// One block or quantum control word, including fill or distance operands.
struct Control {
    at: usize,
    bytes: [u8; 3],
    len: u8,
}

pub(super) struct Index<'a> {
    reader: &'a mut dyn ReadSeek,
    base: u64,
    position: usize,
    lookahead: Option<[u8; 3]>,
    controls: Vec<Control>,
}

impl<'a> Index<'a> {
    pub(super) fn new(reader: &'a mut (impl Read + Seek), base: u64) -> Self {
        Self {
            reader,
            base,
            position: 0,
            lookahead: None,
            controls: Vec::new(),
        }
    }

    pub(super) fn read_at(&mut self, at: usize, dst: &mut [u8]) -> io::Result<()> {
        if at != self.position {
            // The whole outer extent was checked before indexing.
            let position = self.base + at as u64;
            if self.reader.seek(SeekFrom::Start(position))? != position {
                return Err(io::ErrorKind::InvalidData.into());
            }
        }
        self.reader.read_exact(dst)?;
        self.position = at + dst.len();
        Ok(())
    }

    pub(super) fn capture<const N: usize>(
        &mut self,
        at: usize,
        left: usize,
    ) -> io::Result<[u8; N]> {
        let mut value = [0; N];
        if let Some(next) = self.lookahead.take().filter(|_| self.position == at + 3) {
            value.copy_from_slice(&next[..N]);
        } else if N == 2 && left >= 3 {
            // The usual block and quantum headers fit in a single read.
            // On stored blocks the next control lies beyond these bytes.
            let mut pair = [0; 5];
            self.read_at(at, &mut pair)?;
            value.copy_from_slice(&pair[..2]);
            self.lookahead = Some([pair[2], pair[3], pair[4]]);
        } else {
            self.read_at(at, &mut value)?;
        }
        let mut bytes = [0; 3];
        bytes[..N].copy_from_slice(&value);
        self.controls.push(Control {
            at,
            bytes,
            len: N as u8,
        });
        Ok(value)
    }

    pub(super) fn execute(
        &mut self,
        range: Range<usize>,
        action: Action,
        out: &mut [u8],
    ) -> Result<()> {
        match action {
            Action::Copy => self.read_at(range.end - out.len(), out)?,
            Action::Fill(value) => out.fill(value),
            Action::Staged => unreachable!("only a forward reader stages output"),
            Action::Codec => self.decode(range, out)?,
        }
        Ok(())
    }

    fn decode(&mut self, range: Range<usize>, out: &mut [u8]) -> Result<()> {
        let next = self.controls.partition_point(|word| word.at < range.start);
        let mut source = VerifiedRun {
            index: self,
            range,
            next,
            failure: None,
        };
        let result = guarded(|| {
            oozextract::Extractor::new()
                .read(&mut source, out)
                .map_err(|e| invalid(format!("{e:?}")))
        });
        if let Some(e) = source.failure {
            return Err(e.into());
        }
        check_length(out.len(), result?)?;
        if !source.range.is_empty() {
            return Err(invalid("unread bytes in checked Oodle run").into());
        }
        Ok(())
    }
}

/// Even if a source changes the framing between passes, only preflighted
/// control words reach the codec. A body can never overlap the next word.
struct VerifiedRun<'a, 'b> {
    index: &'a mut Index<'b>,
    range: Range<usize>,
    next: usize,
    failure: Option<io::Error>,
}

impl Read for VerifiedRun<'_, '_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut n = buf.len().min(self.range.len());
        if n == 0 {
            return Ok(0);
        }
        let pos = self.range.start;
        if let Some(word) = self.index.controls.get(self.next) {
            if word.at <= pos {
                let start = pos - word.at;
                let left = word.len as usize - start;
                n = n.min(left);
                buf[..n].copy_from_slice(&word.bytes[start..start + n]);
                self.range.start += n;
                if n == left {
                    self.next += 1;
                }
                return Ok(n);
            }
            n = n.min(word.at - pos);
        }
        if let Err(error) = self.index.read_at(pos, &mut buf[..n]) {
            let kind = error.kind();
            self.failure = Some(error);
            return Err(kind.into());
        }
        self.range.start += n;
        Ok(n)
    }
}
