#![forbid(unsafe_code)]

//! Once each track has a single player, encode only the time and changed
//! binary32 groups. Rare confirmed resets keep exact binary64 transforms
//! in a sparse list, addressed by global sample number.

use super::{Pose, Reset, Values, packed};
use crate::ViewError;
use serde::{Serialize, Serializer, ser::SerializeSeq};

const CHUNK: usize = 1024;
const MAX_WORDS: usize = 1 + 1 + 5;

#[derive(Debug)]
struct Chunk {
    page: usize,
    offset: usize,
    start: usize,
}

#[derive(Debug, Default)]
pub(crate) struct Samples {
    pages: Vec<Vec<u32>>,
    chunks: Vec<Chunk>,
    precise: Vec<(usize, [f64; 5])>,
    previous: [u32; 5],
    len: usize,
    used: usize,
    last: u32,
}

impl Samples {
    pub(super) fn keep(
        &mut self,
        sample: Pose,
        resets: &[Reset],
        remaining: &mut usize,
    ) -> Result<(), ViewError> {
        if *remaining == 0 {
            return Err(ViewError::Capacity);
        }
        let room = self.pages.last().map_or(0, Vec::len);
        let full = room - self.used < MAX_WORDS;
        if full {
            let size = if room == 0 {
                192
            } else {
                packed::next_page(room)
            };
            let cap = size.min(remaining.saturating_mul(MAX_WORDS));
            let mut page = Vec::new();
            page.try_reserve_exact(cap)
                .map_err(|_| ViewError::Capacity)?;
            page.resize(cap, 0);
            self.pages.push(page);
            self.used = 0;
        }

        // Each encoder can start at any chunk. Even an entirely stationary
        // player has at most CHUNK samples in one serialization buffer.
        if full || self.len - self.chunks.last().unwrap().start == CHUNK {
            self.previous = [0; 5];
            self.chunks.push(Chunk {
                page: self.pages.len() - 1,
                offset: self.used,
                start: self.len,
            });
        }
        let values = match sample.values {
            Values::Move(values) => values,
            Values::Reset(index) => {
                self.precise.push((self.len, resets[index].confirmed()));
                [0.0; 5]
            }
        };
        let out = self.pages.last_mut().unwrap()[self.used..]
            .first_chunk_mut::<MAX_WORDS>()
            .expect("reserve one complete sample before writing");
        // The largest short timestamp escapes to an unmodified u32.
        out[0] = sample.ms.min(packed::KEY);
        out[1] = sample.ms;
        let n = 1 + usize::from(sample.ms >= packed::KEY);
        self.used += packed::encode(out, n, values, &mut self.previous);
        self.len += 1;
        self.last = sample.ms;
        *remaining -= 1;
        Ok(())
    }

    pub fn first(&self) -> Option<u32> {
        let page = self.pages.first()?;
        let ms = page[0] & packed::KEY;
        Some(if ms == packed::KEY { page[1] } else { ms })
    }

    pub(crate) fn chunks(&self) -> impl Iterator<Item = impl Iterator<Item = (u32, [f64; 5])>> {
        self.chunks.iter().enumerate().map(move |(index, chunk)| {
            let page = &self.pages[chunk.page];
            let mut offset = chunk.offset;
            let end = self
                .chunks
                .get(index + 1)
                .map_or(self.len, |next| next.start);
            let i = self.precise.partition_point(|&(i, _)| i < chunk.start);
            let mut precise = self.precise[i..].iter().peekable();
            let mut values = [0; 5];
            (chunk.start..end).map(move |i| {
                let input = page[offset..]
                    .first_chunk::<MAX_WORDS>()
                    .expect("one complete sample per header");
                let short = input[0] & packed::KEY;
                let (ms, n) = if short == packed::KEY {
                    (input[1], 2)
                } else {
                    (short, 1)
                };
                offset += packed::decode(input, n, &mut values);
                let transform = match precise.next_if(|&&(index, _)| index == i) {
                    Some((_, transform)) => *transform,
                    None => values.map(|v| f64::from(f32::from_bits(v))),
                };
                (ms, transform)
            })
        })
    }
}

impl Serialize for Samples {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(self.len.checked_mul(6))?;
        for (ms, values) in self.chunks().flatten() {
            seq.serialize_element(&ms)?;
            for value in values {
                seq.serialize_element(&value)?;
            }
        }
        seq.end()
    }
}

#[derive(Debug, Serialize)]
pub(crate) struct Track {
    pub(crate) p: u32,
    pub(crate) samples: Samples,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) cuts: Vec<u32>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) gaps: Vec<u32>,
}

impl Track {
    pub fn first(&self) -> u32 {
        self.samples.first().expect("empty tracks are omitted")
    }

    pub fn last(&self) -> u32 {
        self.samples.last
    }

    pub fn len(&self) -> u64 {
        self.samples.len as u64
    }

    pub fn respawns(&self) -> u64 {
        self.samples.precise.len() as u64
    }
}
