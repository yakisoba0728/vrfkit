#![forbid(unsafe_code)]

//! Compact samples store only time and five binary32 values. The rare
//! confirmed reset uses a parallel list of exact binary64 transforms.

use super::{Pose, Values};
use crate::ViewError;
use serde::{Serialize, Serializer, ser::SerializeSeq};

const PAGE: usize = 2048;

#[derive(Debug)]
struct Flat {
    ms: u32,
    values: [f32; 5],
}

#[derive(Debug, Default)]
pub(super) struct Samples {
    pages: Vec<Vec<Flat>>,
    precise: Vec<(usize, [f64; 5])>,
    len: usize,
}

impl Samples {
    pub fn keep(&mut self, sample: Pose, remaining: &mut usize) -> Result<(), ViewError> {
        if *remaining == 0 {
            return Err(ViewError::Capacity);
        }
        let cap = PAGE.min(*remaining);
        if self.pages.last().is_none_or(|v| v.len() == PAGE) {
            let mut page = Vec::new();
            page.try_reserve_exact(cap)
                .map_err(|_| ViewError::Capacity)?;
            self.pages.push(page);
        }
        let values = match sample.values {
            Values::Move(values) => values,
            Values::Reset(precise) => {
                self.precise.push((self.len, precise));
                [0.0; 5]
            }
        };
        let row = Flat {
            ms: sample.ms,
            values,
        };
        self.pages.last_mut().unwrap().push(row);
        self.len += 1;
        *remaining -= 1;
        Ok(())
    }

    pub fn first(&self) -> Option<u32> {
        Some(self.pages.first()?.first()?.ms)
    }
}

impl Serialize for Samples {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(self.len.checked_mul(6))?;
        let mut resets = self.precise.iter().peekable();
        for (index, row) in self.pages.iter().flatten().enumerate() {
            seq.serialize_element(&row.ms)?;
            let values = match resets.next_if(|&&(i, _)| i == index) {
                Some((_, exact)) => *exact,
                None => row.values.map(f64::from),
            };
            for value in values {
                seq.serialize_element(&value)?;
            }
        }
        seq.end()
    }
}

#[derive(Debug, Serialize)]
pub(crate) struct Track {
    pub(super) p: u32,
    pub(super) samples: Samples,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(super) cuts: Vec<u32>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(super) gaps: Vec<u32>,
}

impl Track {
    pub fn first(&self) -> u32 {
        self.samples.first().expect("empty tracks are omitted")
    }

    pub fn last(&self) -> u32 {
        self.samples.pages.last().unwrap().last().unwrap().ms
    }

    pub fn len(&self) -> u64 {
        self.samples.len as u64
    }

    pub fn respawns(&self) -> u64 {
        self.samples.precise.len() as u64
    }
}
