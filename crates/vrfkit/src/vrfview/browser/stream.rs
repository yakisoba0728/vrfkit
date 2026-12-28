//! Pass A indexes every raw timestamp. Pass B can close a (time, player)
//! group only when all remaining raw rows have strictly later timestamps.

use super::{Failure, MAX_MOVES, MAX_PENDING, MAX_RESETS, MAX_SAMPLES};
use crate::{
    MovementRecord,
    gameplay::lives,
    vrfview::{
        Classes, Counters, Players, count,
        motion::{Move, Resets, Sample, Track, forced, mapped_resets, new_bin},
    },
};
use std::collections::BTreeMap;

const BLOCK: usize = 256;
const END: u64 = 1_u64 << 32;

#[derive(Default)]
pub(super) struct Plan {
    rows: usize,
    minima: Vec<u32>,
}

impl Plan {
    pub(super) fn observe(&mut self, rows: &[MovementRecord]) -> Result<(), Failure> {
        if rows.len() > MAX_MOVES - self.rows {
            return Err(Failure::Budget);
        }
        for m in rows {
            if self.rows % BLOCK == 0 {
                self.minima.try_reserve(1).map_err(|_| Failure::Budget)?;
                self.minima.push(m.time_ms);
            } else {
                let min = &mut self.minima[self.rows / BLOCK];
                *min = (*min).min(m.time_ms);
            }
            self.rows += 1;
        }
        Ok(())
    }

    fn suffix(&self) -> Result<Vec<u64>, Failure> {
        let mut future = Vec::new();
        future
            .try_reserve_exact(self.minima.len() + 1)
            .map_err(|_| Failure::Budget)?;
        future.resize(self.minima.len() + 1, END);
        for (k, &t) in self.minima.iter().enumerate().rev() {
            future[k] = future[k + 1].min(u64::from(t));
        }
        Ok(future)
    }
}

// The ordinal recovers the stable order of packet ties across bodies and
// chunks. Every mapped row, including rejected poses, counts towards the cap.
type Key = (u32, u32, Option<u32>, usize);

pub(super) struct Stream<'a> {
    plan: Plan,
    future: Vec<u64>,
    rows: usize,
    minimum: u32,
    players: &'a Players,
    pending: BTreeMap<Key, Move>,
    tracks: BTreeMap<u32, Builder>,
    sampling: Sampling<'a>,
}

struct Sampling<'a> {
    hz: u16,
    boundaries: Vec<u32>,
    classes: &'a Classes,
    diag: &'a mut Counters,
    remaining: usize,
}

impl<'a> Stream<'a> {
    pub(super) fn new(
        plan: Plan,
        players: &'a Players,
        classes: &'a Classes,
        hz: u16,
        mut boundaries: Vec<u32>,
        calls: &[lives::Call],
        diag: &'a mut Counters,
    ) -> Result<Self, Failure> {
        let future = plan.suffix()?;
        boundaries.sort_unstable();
        boundaries.dedup();
        let mut by_player = BTreeMap::<_, Vec<_>>::new();
        for (i, (p, r)) in mapped_resets(calls, players, diag).enumerate() {
            if i == MAX_RESETS {
                return Err(Failure::Budget);
            }
            by_player.entry(p).or_default().push(r);
        }
        let tracks = by_player
            .into_iter()
            .map(|(p, rows)| {
                (
                    p,
                    Builder {
                        resets: Resets::new(rows),
                        ..Builder::default()
                    },
                )
            })
            .collect();
        Ok(Self {
            plan,
            future,
            rows: 0,
            minimum: u32::MAX,
            players,
            pending: BTreeMap::new(),
            tracks,
            sampling: Sampling {
                hz,
                boundaries,
                classes,
                diag,
                remaining: MAX_SAMPLES,
            },
        })
    }

    pub(super) fn observe(&mut self, rows: &[MovementRecord]) -> Result<(), Failure> {
        if rows.len() > self.plan.rows - self.rows {
            return Err(Failure::Read);
        }
        for record in rows {
            let ordinal = self.rows;
            self.rows += 1;
            self.minimum = self.minimum.min(record.time_ms);
            let m = Move::from_record(record, self.sampling.diag);
            if let Some(player) = m.player(self.players, self.sampling.diag) {
                if self.pending.len() == MAX_PENDING {
                    return Err(Failure::OrderLimit);
                }
                let (t, packet) = m.key();
                self.pending.insert((t, player, packet, ordinal), m);
            }
            if self.rows % BLOCK == 0 || self.rows == self.plan.rows {
                let block = ordinal / BLOCK;
                if self.minimum != self.plan.minima[block] {
                    return Err(Failure::Read);
                }
                self.minimum = u32::MAX;
                self.flush_before(self.future[block + 1])?;
            }
        }
        Ok(())
    }

    fn flush_before(&mut self, before: u64) -> Result<(), Failure> {
        while let Some((&(t, p, ..), _)) = self.pending.first_key_value() {
            if u64::from(t) >= before {
                break;
            }
            let track = self.tracks.entry(p).or_default();
            let mut candidate = None;
            while self
                .pending
                .first_key_value()
                .is_some_and(|(&(at, id, ..), _)| (at, id) == (t, p))
            {
                let (_, m) = self.pending.pop_first().ok_or(Failure::Read)?;
                let Some((reset, sample)) =
                    track
                        .resets
                        .accept(m, self.sampling.classes, self.sampling.diag)
                else {
                    continue;
                };
                if let Some(reset) = reset {
                    track.sample(reset, &mut self.sampling)?;
                }
                if candidate.replace(sample).is_some() {
                    count(self.sampling.diag, "duplicateTimes", 1);
                }
            }
            if let Some(sample) = candidate {
                track.sample(sample, &mut self.sampling)?;
            }
        }
        Ok(())
    }

    pub(super) fn finish(mut self) -> Result<Vec<Track>, Failure> {
        if self.rows != self.plan.rows || !self.pending.is_empty() {
            return Err(Failure::Read);
        }
        let mut out = vec![];
        for (p, mut track) in self.tracks {
            if let Some(tail) = track.tail.take() {
                track.retain(tail, &mut self.sampling)?;
                // The batch producer records zero duplicates on a clean track.
                count(self.sampling.diag, "duplicateTimes", 0);
            }
            if let Some(t) = Track::complete(
                p,
                track.samples,
                track.cuts,
                track.resets.times,
                self.sampling.diag,
            ) {
                out.push(t);
            }
        }
        Ok(out)
    }
}

#[derive(Default)]
struct Builder {
    resets: Resets,
    boundary: usize,
    reset: usize,
    tail: Option<Sample>,
    keep_tail: bool,
    samples: Vec<Sample>,
    cuts: Vec<u32>,
}

fn next_after(times: &[u32], cursor: &mut usize, t: u32) -> Option<u32> {
    while times.get(*cursor).is_some_and(|&x| x <= t) {
        *cursor += 1;
    }
    times.get(*cursor).copied()
}

impl Builder {
    fn retain(&mut self, a: Sample, rule: &mut Sampling<'_>) -> Result<(), Failure> {
        if rule.remaining == 0 {
            return Err(Failure::Budget);
        }
        if self.samples.len() == self.samples.capacity() {
            self.samples
                .try_reserve_exact(rule.remaining.min(1024))
                .map_err(|_| Failure::Budget)?;
        }
        rule.remaining -= 1;
        self.samples.push(a);
        Ok(())
    }

    fn sample(&mut self, b: Sample, rule: &mut Sampling<'_>) -> Result<(), Failure> {
        let Some(a) = self.tail.take() else {
            self.tail = Some(b);
            self.keep_tail = true;
            return Ok(());
        };
        if a.t >= b.t {
            return Err(Failure::Read);
        }
        let reset = next_after(&self.resets.times, &mut self.reset, a.t);
        let boundary = next_after(&rule.boundaries, &mut self.boundary, a.t);
        let cut = a.body != b.body || self.resets.times.binary_search(&b.t).is_ok();
        // A boundary on a.t belongs to the previous pair. Both neighbors of
        // every boundary in (a.t, b.t] survive, even inside a single bin.
        let across = boundary.is_some_and(|t| t <= b.t) || reset.is_some_and(|t| t <= b.t);
        let force = rule.hz == 0 || across || forced(&a, &b, cut);
        let keep_next = force || new_bin(a.t, b.t, rule.hz);
        if self.keep_tail || force {
            self.retain(a, rule)?;
        }
        if cut {
            self.cuts.push(b.t);
        }
        self.tail = Some(b);
        self.keep_tail = keep_next;
        Ok(())
    }
}

#[cfg(test)]
#[path = "stream_tests.rs"]
mod tests;
