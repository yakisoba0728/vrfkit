#![forbid(unsafe_code)]

//! The first traversal records one minimum per group of 256 raw moves.
//! The second can emit a timestamp only when every later group starts
//! strictly after it, even if that timestamp belongs to an unmapped pawn.

use super::{Failure, MAX_MOVES};
use crate::motion::{Observation, Row, Sampling, Track};
use std::collections::BTreeMap;
use vrf_records::MovementRecord;

#[cfg(test)]
mod tests;

const GROUP: usize = 256;
const MAX_PENDING: usize = 8192;
const END: u64 = 1 << 32;

#[derive(Default)]
pub(super) struct Index {
    minima: Vec<u32>,
    len: usize,
}

impl Index {
    pub fn extend(&mut self, mut rows: &[MovementRecord]) -> Result<(), Failure> {
        if rows.len() > MAX_MOVES - self.len {
            return Err(Failure::Budget);
        }
        while !rows.is_empty() {
            let offset = self.len % GROUP;
            if offset == 0 {
                self.minima.try_reserve(1).map_err(|_| Failure::Budget)?;
                self.minima.push(u32::MAX);
            }
            let n = rows.len().min(GROUP - offset);
            let slot = &mut self.minima[self.len / GROUP];
            *slot = rows[..n].iter().fold(*slot, |t, r| t.min(r.time_ms));
            self.len += n;
            rows = &rows[n..];
        }
        Ok(())
    }

    pub fn begin(self, sampling: Sampling<'_>) -> Result<Stream<'_>, Failure> {
        let mut future = Vec::new();
        future
            .try_reserve_exact(self.minima.len() + 1)
            .map_err(|_| Failure::Budget)?;
        future.resize(self.minima.len() + 1, END);
        for (i, &minimum) in self.minima.iter().enumerate().rev() {
            future[i] = future[i + 1].min(u64::from(minimum));
        }
        Ok(Stream {
            index: self,
            future,
            count: 0,
            minimum: u32::MAX,
            pending: BTreeMap::new(),
            sampling,
        })
    }
}

// Include the physical ordinal explicitly. A correction can arrive in the
// same packet as a different body assigned to the same player.
type Key = (u32, u32, u32, usize);

pub(super) struct Stream<'a> {
    index: Index,
    future: Vec<u64>,
    count: usize,
    minimum: u32,
    pending: BTreeMap<Key, Observation>,
    sampling: Sampling<'a>,
}

impl Stream<'_> {
    pub fn extend(&mut self, rows: &[MovementRecord]) -> Result<(), Failure> {
        if rows.len() > self.index.len - self.count {
            return Err(Failure::Read);
        }
        for row in rows {
            let ordinal = self.count;
            self.minimum = self.minimum.min(row.time_ms);
            self.count += 1;
            if let Some((id, movement)) = self.sampling.identify(Row::from(row)) {
                if self.pending.len() >= MAX_PENDING {
                    return Err(Failure::OrderLimit);
                }
                self.pending
                    .insert((movement.ms, id, movement.packet, ordinal), movement);
            }
            if self.count % GROUP == 0 || self.count == self.index.len {
                let group = ordinal / GROUP;
                if self.minimum != self.index.minima[group] {
                    return Err(Failure::Read);
                }
                self.minimum = u32::MAX;
                let threshold = self.future[group + 1];
                while self
                    .pending
                    .first_key_value()
                    .is_some_and(|(key, _)| u64::from(key.0) < threshold)
                {
                    let ((_, p, _, _), movement) = self.pending.pop_first().ok_or(Failure::Read)?;
                    self.sampling.push(p, movement)?;
                }
            }
        }
        Ok(())
    }

    pub fn finish(self) -> Result<Vec<Track>, Failure> {
        if self.count != self.index.len || !self.pending.is_empty() {
            return Err(Failure::Read);
        }
        Ok(self.sampling.finish()?)
    }
}
