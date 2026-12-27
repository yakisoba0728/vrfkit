//! Retain the last correction at each timestamp across all player bodies.

use super::{Counters, Players, count};
use crate::MovementRecord;
use serde::{Serialize, Serializer, ser::SerializeSeq};
use std::collections::BTreeMap;

pub(super) fn spatial(v: f64) -> bool {
    v.abs() <= 9_007_199_254_740_991.
}

#[derive(Clone, Copy)]
struct Sample {
    t: u32,
    pose: [f32; 5],
}

#[derive(Default)]
pub(super) struct Movement(Vec<(u32, Sample)>);

impl Movement {
    pub fn observe(&mut self, moves: &[MovementRecord], diag: &mut Counters) {
        for m in moves {
            let pose = [m.pos_x, m.pos_y, m.pos_z, m.yaw, m.pitch];
            if !pose.iter().all(|&v| spatial(v.into())) {
                count(diag, "invalidPose", 1);
            } else if (-52000. ..=-48000.).contains(&m.pos_x)
                && (-51900. ..=-47900.).contains(&m.pos_z)
            {
                count(diag, "parked", 1);
            } else {
                self.0
                    .push((m.character_net_guid, Sample { t: m.time_ms, pose }));
            }
        }
    }

    pub fn tracks(self, players: &Players, hz: u16, diag: &mut Counters) -> Vec<Track> {
        let mut by_player = BTreeMap::<u32, Vec<Sample>>::new();
        for (body, sample) in self.0 {
            if let Some(p) = players.body(body) {
                by_player.entry(p).or_default().push(sample);
            } else {
                count(diag, "unknownPawn", 1);
            }
        }
        by_player
            .into_iter()
            .map(|(p, mut samples)| {
                sample(&mut samples, hz, diag);
                Track { p, samples }
            })
            .collect()
    }
}

fn sample(rows: &mut Vec<Sample>, hz: u16, diag: &mut Counters) {
    rows.sort_by_key(|s| s.t);
    let all = rows.len();
    rows.dedup_by(|later, first| {
        if first.t != later.t {
            return false;
        }
        *first = *later;
        true
    });
    count(diag, "duplicateTimes", (all - rows.len()) as u64);
    if hz == 0 {
        return;
    }
    let bin = |s: &Sample| u64::from(s.t) * u64::from(hz) / 1000;
    let mut n = 0;
    for i in 0..rows.len() {
        if i == 0
            || i + 1 == rows.len()
            || bin(&rows[i]) != bin(&rows[i - 1])
            || rows[i + 1].t - rows[i].t > 1000
        {
            rows[n] = rows[i];
            n += 1;
        }
    }
    rows.truncate(n);
    rows.shrink_to_fit();
}

#[derive(Serialize)]
pub(super) struct Track {
    p: u32,
    #[serde(serialize_with = "flat")]
    samples: Vec<Sample>,
}

impl Track {
    pub fn len(&self) -> u64 {
        self.samples.len() as u64
    }
    pub fn first(&self) -> u32 {
        self.samples[0].t
    }
    pub fn last(&self) -> u32 {
        self.samples[self.samples.len() - 1].t
    }
}

fn flat<S: Serializer>(samples: &[Sample], serializer: S) -> Result<S::Ok, S::Error> {
    let mut seq = serializer.serialize_seq(samples.len().checked_mul(6))?;
    for s in samples {
        seq.serialize_element(&s.t)?;
        for v in s.pose {
            // The viewer stores doubles. A shortest f32 decimal can round
            // to a different double than the source sample widened exactly.
            seq.serialize_element(&f64::from(v))?;
        }
    }
    seq.end()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(times: &[u32]) -> Vec<Sample> {
        times
            .iter()
            .enumerate()
            .map(|(i, &t)| Sample {
                t,
                pose: [i as f32; 5],
            })
            .collect()
    }

    #[test]
    fn corrections_precede_sampling_and_both_sides_of_a_gap_survive() {
        let mut d = Counters::new();
        for (hz, expected) in [
            (0, &[0, 20, 30, 1031, 1032, 1100, 1101][..]),
            (10, &[0, 30, 1031, 1100, 1101][..]),
        ] {
            let mut samples = rows(&[20, 30, 0, 1031, 1032, 1100, 1101, 0, 0]);
            sample(&mut samples, hz, &mut d);
            assert_eq!(samples[0].pose, [8.; 5]);
            assert!(samples.iter().map(|s| s.t).eq(expected.iter().copied()));
        }
        assert_eq!(d["duplicateTimes"], 4);
        let mut samples = rows(&[u32::MAX - 2, u32::MAX]);
        sample(&mut samples, 1000, &mut d);
        assert_eq!(samples.len(), 2);
    }

    #[test]
    fn parking_needs_both_axes_and_conflicted_pawns_cannot_add_a_track() {
        let sample = MovementRecord {
            time_ms: 8,
            packet_id: 1,
            character_net_guid: 2,
            pos_x: -52_000.,
            pos_y: 0.,
            pos_z: -47_900.,
            yaw: 0.,
            pitch: 0.,
            vel_x: 0.,
            vel_y: 0.,
            vel_z: 0.,
            timestamp: 0,
            movement_state: 0,
            move_type: 0,
        };
        let mut m = Movement::default();
        let mut d = Counters::new();
        m.observe(
            &[
                sample,
                MovementRecord {
                    pos_x: 0.,
                    ..sample
                },
                MovementRecord {
                    pos_z: 0.,
                    time_ms: 9,
                    ..sample
                },
                MovementRecord {
                    pitch: f32::NAN,
                    ..sample
                },
                MovementRecord {
                    pos_x: 0.,
                    character_net_guid: 4,
                    ..sample
                },
            ],
            &mut d,
        );
        let players = Players {
            bodies: BTreeMap::from([(2, 1)]),
            ..Default::default()
        };
        let tracks = m.tracks(&players, 0, &mut d);
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].len(), 2);
        assert_eq!(d["parked"], 1);
        assert_eq!(d["invalidPose"], 1);
        assert_eq!(d["unknownPawn"], 1);
    }

    #[test]
    fn flat_serialization_preserves_the_widened_pose_and_integer_clock() {
        let t = Track {
            p: 1,
            samples: vec![Sample {
                t: 7,
                pose: [0.1, 2., 3., 4., 5.],
            }],
        };
        let json = serde_json::to_value(t).unwrap();
        assert_eq!(json["samples"].as_array().unwrap().len(), 6);
        assert_eq!(json["samples"][0].as_u64(), Some(7));
        assert_eq!(json["samples"][1].as_f64(), Some(f64::from(0.1_f32)));
        assert!(!spatial(f64::NAN));
        assert!(!spatial(f64::INFINITY));
        assert!(!spatial(9_007_199_254_740_992.));
    }
}
