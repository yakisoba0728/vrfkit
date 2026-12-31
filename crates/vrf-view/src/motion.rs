#![forbid(unsafe_code)]

//! Both input strategies produce rows ordered by replay millisecond, packet
//! and physical position. The last valid correction wins before any sampling
//! decision. An excluded pose can still consume the first observation of a life.

mod native;
mod packed;
#[cfg(test)]
pub(crate) mod tests;
mod track;

use crate::{
    Counters, ViewError,
    actors::{Classes, Players},
    add,
};
pub(crate) use native::Motion;
use track::Samples;
pub(crate) use track::Track;
use vrf_game::lives;
use vrf_records::MovementRecord;

pub(crate) fn point(xyz: [f64; 3]) -> Option<[f64; 3]> {
    xyz.iter().copied().all(spatial).then_some(xyz)
}

fn spatial(v: f64) -> bool {
    v.abs() <= 9_007_199_254_740_991.0
}

fn parked(x: f64, z: f64) -> bool {
    (-52_000.0..=-48_000.0).contains(&x) && (-51_900.0..=-47_900.0).contains(&z)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Row {
    ms: u32,
    packet: u32,
    body: u32,
    values: [f32; 5],
}

impl From<&MovementRecord> for Row {
    #[inline]
    fn from(row: &MovementRecord) -> Self {
        Self {
            ms: row.time_ms,
            packet: row.packet_id,
            body: row.character_net_guid,
            values: [row.pos_x, row.pos_y, row.pos_z, row.yaw, row.pitch],
        }
    }
}

impl Row {
    pub fn key(&self) -> (u32, u32) {
        (self.ms, self.packet)
    }
}

pub(crate) struct Observation {
    pub ms: u32,
    pub packet: u32,
    body: u32,
    values: Option<[f32; 5]>,
}

struct Reset {
    ms: u32,
    packet: u32,
    body: u32,
    transform: Option<[f64; 5]>,
}

impl Reset {
    fn confirmed(&self) -> [f64; 5] {
        self.transform
            .expect("only a verified reset can supply a pose")
    }
}

#[derive(Clone, Copy)]
enum Values {
    Move([f32; 5]),
    // Resets are immutable during sampling. Refer to the precise transform
    // by its position so moving a normal pose never copies a binary64 array.
    Reset(usize),
}

impl Values {
    fn xyz(self, resets: &[Reset]) -> [f64; 3] {
        match self {
            Self::Move([x, y, z, ..]) => [x, y, z].map(f64::from),
            Self::Reset(i) => {
                let [x, y, z, ..] = resets[i].confirmed();
                [x, y, z]
            }
        }
    }
}

#[derive(Clone, Copy)]
struct Pose {
    ms: u32,
    body: u32,
    values: Values,
}

impl Pose {
    fn jumps_to(self, other: Self, resets: &[Reset]) -> bool {
        let [a, b, c] = self.values.xyz(resets);
        let [x, y, z] = other.values.xyz(resets);
        (a - x).powi(2) + (b - y).powi(2) + (c - z).powi(2) >= 250_000.0
    }
}

struct Rules<'a> {
    classes: &'a Classes,
    boundaries: Vec<u32>,
    diag: &'a mut Counters,
    hz: u16,
    remaining: usize,
}

/// One track holds at most two undecided poses. The newest one can still
/// be corrected. Its predecessor may be needed to bracket a jump or gap.
#[derive(Default)]
struct Lane {
    resets: Vec<Reset>,
    times: Vec<u32>,
    next: usize,
    boundary: usize,
    reset_time: usize,
    candidate: Option<Pose>,
    previous: Option<Pose>,
    keep_previous: bool,
    duplicates: u64,
    samples: Samples,
    cuts: Vec<u32>,
}

pub(crate) struct Sampling<'a> {
    players: &'a Players,
    // Local ids are dense and start at one. Only allocate histories for
    // players with moves or resets, and never index with a wire GUID.
    lanes: Vec<Option<Box<Lane>>>,
    rules: Rules<'a>,
}

impl<'a> Sampling<'a> {
    pub fn new(
        players: &'a Players,
        classes: &'a Classes,
        mut boundaries: Vec<u32>,
        calls: &[lives::Call],
        hz: u16,
        diag: &'a mut Counters,
        limits: Option<(usize, usize)>,
    ) -> Result<Self, ViewError> {
        boundaries.sort_unstable();
        boundaries.dedup();
        let (mut available, remaining) = limits.unwrap_or((usize::MAX, usize::MAX));
        let mut lanes = Vec::<Option<Box<Lane>>>::new();
        lanes.resize_with(players.rows.len() + 1, || None);
        for call in calls {
            let lives::Event::Reset(pose) = call.event else {
                continue;
            };
            let Some(id) = call.target.and_then(|body| players.bound(body)) else {
                add(diag, "unknownReset", 1);
                continue;
            };
            available = available.checked_sub(1).ok_or(ViewError::Capacity)?;
            let [x, y, z] = pose.translation;
            #[cfg(all(feature = "browser", target_arch = "wasm32", target_os = "unknown"))]
            let yaw = crate::browser::yaw::degrees(pose.rotation_xyz[2]);
            #[cfg(not(all(feature = "browser", target_arch = "wasm32", target_os = "unknown")))]
            let yaw = pose.yaw_degrees;
            let values = [x, y, z, yaw, 0.0];
            let transform = if parked(x, z) {
                add(diag, "parkedReset", 1);
                None
            } else if !values.into_iter().all(spatial) {
                add(diag, "invalidReset", 1);
                None
            } else {
                Some(values)
            };
            let at = call.position.source;
            lanes[id as usize]
                .get_or_insert_default()
                .resets
                .push(Reset {
                    ms: at.time_ms,
                    packet: at.packet_id,
                    body: pose.character_net_guid,
                    transform,
                });
        }
        for lane in lanes.iter_mut().flatten() {
            lane.resets.sort_by_key(|r| (r.ms, r.packet));
            lane.times.extend(lane.resets.iter().map(|r| r.ms));
            lane.times.dedup();
        }
        Ok(Self {
            players,
            lanes,
            rules: Rules {
                classes,
                boundaries,
                diag,
                hz: if hz == 1000 { 0 } else { hz },
                remaining,
            },
        })
    }

    pub fn identify(&mut self, row: Row) -> Option<(u32, Observation)> {
        // The binary32 predecessor of 2^53 is already below 2^53 - 1.
        let values = if !row
            .values
            .iter()
            .all(|&v| v.abs() < 9_007_199_254_740_992.0)
        {
            add(self.rules.diag, "invalidPose", 1);
            None
        } else if parked(row.values[0].into(), row.values[2].into()) {
            add(self.rules.diag, "parked", 1);
            None
        } else {
            Some(row.values)
        };
        let Some(p) = self.players.body(row.body) else {
            if values.is_some() {
                add(self.rules.diag, "unknownPawn", 1);
            }
            return None;
        };
        Some((
            p,
            Observation {
                ms: row.ms,
                packet: row.packet,
                body: row.body,
                values,
            },
        ))
    }

    pub fn push(&mut self, id: u32, row: Observation) -> Result<(), ViewError> {
        self.lanes[id as usize]
            .get_or_insert_default()
            .observe(row, &mut self.rules)
    }

    pub fn finish(mut self) -> Result<Vec<Track>, ViewError> {
        let mut tracks = Vec::new();
        for (id, lane) in self.lanes.into_iter().enumerate() {
            let Some(lane) = lane else { continue };
            if let Some(track) = lane.complete(id as u32, &mut self.rules)? {
                tracks.push(track);
            }
        }
        Ok(tracks)
    }
}

impl Lane {
    fn observe(&mut self, row: Observation, rules: &mut Rules<'_>) -> Result<(), ViewError> {
        // Only the first observation of a new life needs to resolve a
        // reset. Even an invalid observation consumes its opportunity.
        if self.resets.get(self.next).is_some_and(|r| r.ms <= row.ms)
            && !self.begin_life(&row, rules)?
        {
            return Ok(());
        }
        let Some(values) = row.values else {
            return Ok(());
        };
        self.correct(
            Pose {
                ms: row.ms,
                body: row.body,
                values: Values::Move(values),
            },
            rules,
        )
    }

    #[cold]
    fn begin_life(&mut self, row: &Observation, rules: &mut Rules<'_>) -> Result<bool, ViewError> {
        let start = self.next;
        while self
            .resets
            .get(self.next)
            .is_some_and(|r| (r.ms, r.packet) <= (row.ms, row.packet))
        {
            self.next += 1;
        }
        if self.resets.get(self.next).is_some_and(|r| r.ms == row.ms) {
            add(rules.diag, "previousLifeSamples", 1);
            return Ok(false);
        }
        if row.values.is_none() {
            return Ok(false);
        }
        if start < self.next {
            let reset = &self.resets[self.next - 1];
            if reset.ms == row.ms {
                add(rules.diag, "resetCorrections", 1);
            } else if reset.transform.is_some()
                && row.body == reset.body
                && row.ms - reset.ms <= 480
                && rules
                    .classes
                    .path(reset.body, reset.ms, Some(reset.packet))
                    .is_some()
                && rules
                    .classes
                    .path(row.body, row.ms, Some(row.packet))
                    .is_some()
            {
                self.correct(
                    Pose {
                        ms: reset.ms,
                        body: reset.body,
                        values: Values::Reset(self.next - 1),
                    },
                    rules,
                )?;
            }
        }
        Ok(true)
    }

    fn correct(&mut self, next: Pose, rules: &mut Rules<'_>) -> Result<(), ViewError> {
        if let Some(old) = self.candidate.replace(next) {
            match old.ms.cmp(&next.ms) {
                std::cmp::Ordering::Greater => return Err(ViewError::Order),
                std::cmp::Ordering::Equal => self.duplicates += 1,
                std::cmp::Ordering::Less => self.sample(old, rules)?,
            }
        }
        Ok(())
    }

    fn sample(&mut self, latest: Pose, rules: &mut Rules<'_>) -> Result<(), ViewError> {
        let Some(prior) = self.previous.replace(latest) else {
            self.keep_previous = true;
            return Ok(());
        };
        let (a, b) = (prior.ms, latest.ms);
        let reset = advance(&self.times, &mut self.reset_time, a, b);
        let cut = reset == Some(b) || prior.body != latest.body;
        if cut {
            self.cuts.push(b);
        }
        let forced = rules.hz == 0
            || cut
            || b - a > 1000
            || reset.is_some()
            || advance(&rules.boundaries, &mut self.boundary, a, b).is_some()
            || prior.jumps_to(latest, &self.resets);
        if forced || self.keep_previous {
            self.samples
                .keep(prior, &self.resets, &mut rules.remaining)?;
        }
        let bin = |ms| u64::from(ms) * u64::from(rules.hz) / 1000;
        self.keep_previous = forced || bin(a) != bin(b);
        Ok(())
    }

    fn complete(mut self, p: u32, rules: &mut Rules<'_>) -> Result<Option<Track>, ViewError> {
        let Some(last) = self.candidate.take() else {
            add(rules.diag, "resetWithoutTrack", self.times.len() as u64);
            return Ok(None);
        };
        self.sample(last, rules)?;
        self.samples
            .keep(last, &self.resets, &mut rules.remaining)?;
        add(rules.diag, "duplicateTimes", self.duplicates);
        let first = self.samples.first().unwrap();
        self.times
            .retain(|t| *t > first && self.cuts.binary_search(t).is_err());
        add(rules.diag, "resetGaps", self.times.len() as u64);
        Ok(Some(Track {
            p,
            samples: self.samples,
            cuts: self.cuts,
            gaps: self.times,
        }))
    }
}

// Return the last boundary in (a, b]. The next call starts at b, even if
// a previous pair short-circuited the boundary check.
fn advance(times: &[u32], cursor: &mut usize, a: u32, b: u32) -> Option<u32> {
    let mut last = None;
    while let Some(&t) = times.get(*cursor).filter(|&&t| t <= b) {
        *cursor += 1;
        last = Some(t);
    }
    last.filter(|&t| t > a)
}
