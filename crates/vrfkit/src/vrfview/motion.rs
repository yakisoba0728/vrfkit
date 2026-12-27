//! Retain the last correction at each timestamp across all player bodies.

use super::{Counters, Players, count};
use crate::{MovementRecord, gameplay::lives};
use serde::{Serialize, Serializer, ser::SerializeSeq};
use std::collections::BTreeMap;

pub(super) fn spatial(v: f64) -> bool {
    v.abs() <= 9_007_199_254_740_991.
}

enum Pose {
    Move([f32; 5]),
    AtReset(Box<[f64; 5]>),
}

impl Pose {
    fn values(&self) -> [f64; 5] {
        match self {
            Self::Move(v) => v.map(f64::from),
            Self::AtReset(v) => **v,
        }
    }
}

struct Sample {
    t: u32,
    body: u32,
    pose: Pose,
}

#[derive(Default)]
pub(super) struct Movement(Vec<Sample>);

impl Movement {
    pub fn observe(&mut self, moves: &[MovementRecord], diag: &mut Counters) {
        for m in moves {
            let pose = [m.pos_x, m.pos_y, m.pos_z, m.yaw, m.pitch];
            if !pose.iter().all(|&v| spatial(v.into())) {
                count(diag, "invalidPose", 1);
            } else if parked(m.pos_x.into(), m.pos_z.into()) {
                count(diag, "parked", 1);
            } else {
                self.0.push(Sample {
                    body: m.character_net_guid,
                    t: m.time_ms,
                    pose: Pose::Move(pose),
                });
            }
        }
    }

    pub fn tracks(
        self,
        players: &Players,
        hz: u16,
        boundaries: &[u32],
        calls: &[lives::Call],
        diag: &mut Counters,
    ) -> Vec<Track> {
        let mut by_player = BTreeMap::<u32, Vec<Sample>>::new();
        for call in calls {
            let lives::Event::Reset(pose) = call.event else {
                continue;
            };
            let Some(p) = call.target.and_then(|b| players.bound(b)) else {
                count(diag, "unknownReset", 1);
                continue;
            };
            let [x, y, z] = pose.translation;
            if parked(x, z) {
                count(diag, "parkedReset", 1);
                continue;
            }
            if !pose.translation.into_iter().all(spatial) {
                count(diag, "invalidReset", 1);
                continue;
            }
            by_player.entry(p).or_default().push(Sample {
                t: call.position.source.time_ms,
                body: pose.character_net_guid,
                pose: Pose::AtReset(Box::new([x, y, z, pose.yaw_degrees, 0.])),
            });
        }
        for sample in self.0 {
            if let Some(p) = players.body(sample.body) {
                by_player.entry(p).or_default().push(sample);
            } else {
                count(diag, "unknownPawn", 1);
            }
        }
        by_player
            .into_iter()
            .filter_map(|(p, mut samples)| {
                if !matches!(samples.last()?.pose, Pose::Move(_)) {
                    count(diag, "resetWithoutTrack", samples.len() as u64);
                    return None;
                }
                let cuts = sample(&mut samples, hz, boundaries, diag);
                Some(Track { p, samples, cuts })
            })
            .collect()
    }
}

fn parked(x: f64, z: f64) -> bool {
    (-52_000. ..=-48_000.).contains(&x) && (-51_900. ..=-47_900.).contains(&z)
}

fn jump(a: &Sample, b: &Sample) -> bool {
    let (x, y) = (a.pose.values(), b.pose.values());
    (0..3).map(|i| (x[i] - y[i]).powi(2)).sum::<f64>() >= 500. * 500.
}

fn sample(rows: &mut Vec<Sample>, hz: u16, boundaries: &[u32], diag: &mut Counters) -> Vec<u32> {
    rows.sort_by_key(|s| s.t);
    let all = rows.len();
    rows.dedup_by(|later, first| {
        if first.t != later.t {
            return false;
        }
        // A movement correction replaces the pose but keeps the reset cut.
        if let Pose::AtReset(values) = &mut first.pose {
            **values = later.pose.values();
            first.body = later.body;
        } else {
            std::mem::swap(first, later);
        }
        true
    });
    count(diag, "duplicateTimes", (all - rows.len()) as u64);
    let mut cuts = Vec::new();
    let mut keep = vec![false; rows.len()];
    let bin = |t: u32| u64::from(t) * u64::from(hz) / 1000;
    for (i, pair) in rows.windows(2).enumerate() {
        let (a, b) = (&pair[0], &pair[1]);
        let cut = a.body != b.body || matches!(b.pose, Pose::AtReset(_));
        if cut {
            cuts.push(b.t);
        }
        if hz > 0 {
            if cut || b.t - a.t > 1000 || jump(a, b) {
                keep[i] = true;
                keep[i + 1] = true;
            } else if bin(a.t) != bin(b.t) {
                keep[i + 1] = true;
            }
        }
    }
    if hz > 0 && !rows.is_empty() {
        keep[0] = true;
        keep[rows.len() - 1] = true;
        for &t in boundaries {
            let i = rows.partition_point(|s| s.t < t);
            if i > 0 && i < rows.len() {
                keep[i - 1] = true;
                keep[i] = true;
            }
        }
        let mut keep = keep.into_iter();
        rows.retain(|_| keep.next() == Some(true));
        rows.shrink_to_fit();
    }
    cuts
}

#[derive(Serialize)]
pub(super) struct Track {
    p: u32,
    #[serde(serialize_with = "flat")]
    samples: Vec<Sample>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    cuts: Vec<u32>,
}

impl Track {
    pub fn len(&self) -> u64 {
        self.samples.len() as u64
    }
    pub fn respawn_poses(&self) -> u64 {
        self.samples
            .iter()
            .filter(|s| matches!(s.pose, Pose::AtReset(_)))
            .count() as u64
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
        for v in s.pose.values() {
            seq.serialize_element(&v)?;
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
                body: 2,
                pose: Pose::Move([i as f32; 5]),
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
            sample(&mut samples, hz, &[], &mut d);
            assert_eq!(samples[0].pose.values(), [8.; 5]);
            assert!(samples.iter().map(|s| s.t).eq(expected.iter().copied()));
        }
        assert_eq!(d["duplicateTimes"], 4);
        let mut samples = rows(&[u32::MAX - 2, u32::MAX]);
        sample(&mut samples, 1000, &[], &mut d);
        assert_eq!(samples.len(), 2);
    }

    #[test]
    fn body_changes_are_decided_after_corrections_before_sampling() {
        let players = Players {
            bodies: BTreeMap::from([(2, 1), (4, 1)]),
            ..Default::default()
        };
        for (hz, expected) in [
            (0, &[0, 10, 20, 30, 40, 50, 60][..]),
            (12, &[0, 20, 30, 50, 60][..]),
        ] {
            let mut samples = rows(&[0, 10, 20, 30, 40, 50, 60, 10, 30]);
            for i in [1, 4, 5, 8] {
                samples[i].body = 4;
            }
            let mut diag = Counters::new();
            let tracks = Movement(samples).tracks(&players, hz, &[], &[], &mut diag);
            let [track] = tracks.as_slice() else { panic!() };
            assert_eq!(diag["duplicateTimes"], 2);
            assert!(
                track
                    .samples
                    .iter()
                    .map(|s| s.t)
                    .eq(expected.iter().copied())
            );
            assert_eq!(track.cuts, [30, 60]);
            let json = serde_json::to_value(track).unwrap();
            assert_eq!(json["cuts"], serde_json::json!([30, 60]));
            assert_eq!(json.as_object().unwrap().len(), 3);
            assert_eq!(
                json["samples"].as_array().unwrap().len(),
                expected.len() * 6
            );
        }
    }

    #[test]
    fn jump_threshold_and_both_neighbors_of_death_and_return_survive_one_bin() {
        let mut d = Counters::new();
        for (distance, expected) in [
            (399., &[0, 30, 40, 60, 70, 90][..]),
            (400., &[0, 10, 20, 30, 40, 60, 70, 90][..]),
        ] {
            let mut samples = rows(&[0, 10, 20, 30, 40, 50, 60, 70, 80, 90]);
            for s in &mut samples {
                s.pose = Pose::Move(if s.t < 20 {
                    [0.; 5]
                } else {
                    [300., 0., distance, 0., 0.]
                });
            }
            assert!(sample(&mut samples, 1, &[40, 69, 0, 95, 69], &mut d).is_empty());
            assert!(samples.iter().map(|s| s.t).eq(expected.iter().copied()));
        }
    }

    #[test]
    fn exact_reset_and_tied_correction_keep_cuts_without_inventing_a_track() {
        let history = lives::tests::collect(crate::wire::Route::ResetForRespawn, "").unwrap();
        let players = Players {
            states: BTreeMap::from([(8, 1)]),
            bodies: BTreeMap::from([(6, 1), (2, 1)]),
            ..Default::default()
        };
        let mut d = Counters::new();
        assert!(
            Movement::default()
                .tracks(&players, 12, &[], history.calls(), &mut d)
                .is_empty()
        );
        assert_eq!(d["resetWithoutTrack"], 1);
        let make = |time_ms, translation| {
            let mut call = history.calls()[0];
            call.position.source.time_ms = time_ms;
            let lives::Event::Reset(v) = &mut call.event else {
                panic!()
            };
            v.translation = translation;
            call
        };
        let mut unknown = make(25, [0.; 3]);
        unknown.target = None;
        let exact = 1. + f64::EPSILON;
        let calls = [
            make(10, [exact, 2., 3.]),
            make(20, [8.; 3]),
            unknown,
            make(40, [-50000., 3., -49900.]),
        ];
        let mut moves = rows(&[0, 20, 20, 30, 50]);
        moves[0].body = 6;
        let tracks = Movement(moves).tracks(&players, 1, &[], &calls, &mut d);
        let [track] = tracks.as_slice() else { panic!() };
        assert_eq!(track.cuts, [10, 20]);
        assert_eq!(track.respawn_poses(), 2);
        assert_eq!(track.samples[1].pose.values()[0], exact);
        assert_eq!(track.samples[2].pose.values(), [2.; 5]);
        assert_eq!(track.samples[2].body, 2);
        assert_eq!(d["duplicateTimes"], 2);
        assert_eq!(d["parkedReset"], 1);
        assert_eq!(d["unknownReset"], 1);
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
        let tracks = m.tracks(&players, 0, &[], &[], &mut d);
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
            cuts: Vec::new(),
            samples: vec![Sample {
                t: 7,
                body: 2,
                pose: Pose::Move([0.1, 2., 3., 4., 5.]),
            }],
        };
        let json = serde_json::to_value(t).unwrap();
        assert_eq!(json["samples"].as_array().unwrap().len(), 6);
        assert_eq!(json["samples"][0].as_u64(), Some(7));
        assert_eq!(json["samples"][1].as_f64(), Some(f64::from(0.1_f32)));
        assert!(json.get("cuts").is_none());
        assert!(!spatial(f64::NAN));
        assert!(!spatial(f64::INFINITY));
        assert!(!spatial(9_007_199_254_740_992.));
    }
}
