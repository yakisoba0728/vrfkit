#![forbid(unsafe_code)]

//! Plain native JSON can split large tracks between two cores. Only the
//! calling thread touches the output. Limit the producer to one queued chunk
//! and recycle its storage, regardless of the document length or write speed.

use super::{
    Bundle, Numbers,
    pipeline::{self, Blocks},
};
use crate::motion::Track;
use serde::Serialize;
use serde_json::{Error, Result, ser::Formatter};
use std::io::{self, Write};

struct Encoder {
    bytes: Vec<u8>,
    numbers: Numbers,
}

impl Encoder {
    fn new(samples: u64) -> Self {
        Self {
            bytes: Vec::new(),
            numbers: Numbers::new(samples),
        }
    }

    // The sampler already excludes all non-finite observations. Each scalar
    // uses the same compact formatter as the generic serde implementation.
    fn fill(&mut self, rows: impl Iterator<Item = (u32, [f64; 5])>) -> Result<()> {
        self.bytes.clear();
        let mut previous = [0; 5];
        let mut pose = 0..0;
        for (ms, values) in rows {
            if !self.bytes.is_empty() {
                self.bytes.push(b',');
            }
            self.numbers
                .write_u32(&mut self.bytes, ms)
                .map_err(Error::io)?;
            // An unchanged pose can reuse the commas and all five numeric
            // spellings in this chunk. Preserve even the sign of zero.
            let bits = values.map(f64::to_bits);
            if bits == previous && !pose.is_empty() {
                self.bytes.extend_from_within(pose.clone());
                continue;
            }
            let start = self.bytes.len();
            for n in values {
                self.bytes.push(b',');
                let Some(entry) = self.numbers.decimal(n).map_err(Error::io)? else {
                    serde_json::ser::CompactFormatter
                        .write_f64(&mut self.bytes, n)
                        .map_err(Error::io)?;
                    continue;
                };
                // A fixed-size copy inlines, avoiding one variable-length
                // memcpy per component. Never send the trailing scratch.
                let end = self.bytes.len() + usize::from(entry.len);
                self.bytes.extend_from_slice(&entry.bytes);
                self.bytes.truncate(end);
            }
            previous = bits;
            pose = start..self.bytes.len();
        }
        Ok(())
    }
}

impl Bundle {
    #[inline(never)]
    pub(super) fn native_json(&self, out: &mut dyn Write, parallel: bool) -> Result<()> {
        let mut buffer = Blocks::plain(out, self.sample_count());
        if parallel {
            self.parallel(&mut buffer)?;
        } else {
            self.serial(&mut buffer)?;
        }
        buffer.flush().map_err(Error::io)
    }

    // Keep thread setup off the serial path taken by small documents.
    #[inline(never)]
    fn parallel(&self, out: &mut Blocks<'_>) -> Result<()> {
        pipeline::run(
            "vrf-track",
            |send| {
                let mut encoder = Encoder::new(self.sample_count());
                for track in &self.tracks {
                    for rows in track.samples.chunks().skip(1).step_by(2) {
                        encoder.fill(rows)?;
                        send.send(&mut encoder.bytes).map_err(Error::io)?;
                    }
                }
                Ok(())
            },
            |receive| match receive {
                Some(blocks) => self.document(out, &blocks),
                None => self.serial(out),
            },
        )
    }

    fn document(&self, out: &mut Blocks<'_>, blocks: &pipeline::Consumer) -> Result<()> {
        // Only the track samples need parallel formatting. Keep all other
        // values with serde, including every string and optional event field.
        // Destructure exhaustively so new fields require updating this path.
        let Self {
            format,
            version,
            map,
            players,
            rounds,
            tracks,
            states,
            events,
            provenance,
        } = self;
        let mut encoder = Encoder::new(self.sample_count());
        macro_rules! write {
            ($bytes:expr) => {
                out.write_all($bytes).map_err(Error::io)?
            };
        }
        macro_rules! field {
            ($prefix:literal, $name:ident) => {
                write!(concat!($prefix, "\"", stringify!($name), "\":").as_bytes());
                $name.serialize(&mut serde_json::Serializer::with_formatter(
                    &mut *out,
                    Numbers::new(0),
                ))?;
            };
        }
        field!("{", format);
        field!(",", version);
        field!(",", map);
        field!(",", players);
        field!(",", rounds);
        write!(b",\"tracks\":[");
        for (index, track) in tracks.iter().enumerate() {
            let Track {
                p,
                samples,
                cuts,
                gaps,
            } = track;
            if index != 0 {
                write!(b",");
            }
            field!("{", p);
            write!(b",\"samples\":[");
            for (i, rows) in samples.chunks().enumerate() {
                if i != 0 {
                    write!(b",");
                }
                if i % 2 == 0 {
                    encoder.fill(rows)?;
                    write!(&encoder.bytes);
                } else if !blocks.write_next(out).map_err(Error::io)? {
                    return Err(Error::io(io::ErrorKind::BrokenPipe.into()));
                }
            }
            write!(b"]");
            if !cuts.is_empty() {
                field!(",", cuts);
            }
            if !gaps.is_empty() {
                field!(",", gaps);
            }
            write!(b"}");
        }
        field!("],", states);
        field!(",", events);
        field!(",", provenance);
        write!(b"}");
        Ok(())
    }
}
