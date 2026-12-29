//! Retain the last correction at each timestamp across all player bodies.

use super::{Classes, Counters, Players, count};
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

pub(super) struct Sample {
    pub(super) t: u32,
    pub(super) body: u32,
    pose: Pose,
}

pub(super) struct Move {
    t: u32,
    body: u32,
    packet: Option<u32>,
    pose: Option<[f32; 5]>,
}

impl Move {
    pub(super) fn from_record(m: &MovementRecord, diag: &mut Counters) -> Self {
        let pose = [m.pos_x, m.pos_y, m.pos_z, m.yaw, m.pitch];
        let pose = if !pose.iter().all(|&v| spatial(v.into())) {
            count(diag, "invalidPose", 1);
            None
        } else if parked(m.pos_x.into(), m.pos_z.into()) {
            count(diag, "parked", 1);
            None
        } else {
            Some(pose)
        };
        // A rejected first observation still consumes a pending reset.
        Self {
            t: m.time_ms,
            body: m.character_net_guid,
            packet: Some(m.packet_id),
            pose,
        }
    }

    pub(super) fn player(&self, players: &Players, diag: &mut Counters) -> Option<u32> {
        let id = players.body(self.body);
        if id.is_none() && self.pose.is_some() {
            count(diag, "unknownPawn", 1);
        }
        id
    }

    pub(super) fn key(&self) -> (u32, Option<u32>) {
        (self.t, self.packet)
    }
}

// Release each input allocation as soon as its rows have moved into player
// histories. Those histories grow in the same increments, so the allocator can
// reuse the released storage and no single growing Vec retains the full input.
const CHUNK_ROWS: usize = 1024;

#[derive(Default)]
pub(super) struct Movement {
    chunks: Vec<Vec<Move>>,
}

impl Movement {
    fn push(&mut self, m: Move) {
        if let Some(last) = self.chunks.last_mut().filter(|v| v.len() < CHUNK_ROWS) {
            last.push(m);
        } else if self.chunks.is_empty() {
            self.chunks.push(vec![m]);
        } else {
            let mut chunk = Vec::with_capacity(CHUNK_ROWS);
            chunk.push(m);
            self.chunks.push(chunk);
        }
    }

    fn ordered(mut self) -> impl Iterator<Item = Move> {
        // Most histories are already in packet and time order. Only collect
        // one player's moves for a stable sort if the clock actually regressed.
        if !self.chunks.iter().flatten().is_sorted_by_key(Move::key) {
            let mut all = Vec::with_capacity(self.len());
            for chunk in self.chunks {
                all.extend(chunk);
            }
            all.sort_by_key(Move::key);
            self.chunks = vec![all];
        }
        self.chunks.into_iter().flatten()
    }

    fn len(&self) -> usize {
        self.chunks.iter().map(Vec::len).sum()
    }
}

pub(super) struct Reset {
    t: u32,
    body: u32,
    packet: u32,
    pose: Option<[f64; 5]>,
}

#[derive(Default)]
struct History {
    moves: Movement,
    resets: Vec<Reset>,
}

impl Movement {
    pub fn observe(&mut self, moves: &[MovementRecord], diag: &mut Counters) {
        for m in moves {
            self.push(Move::from_record(m, diag));
        }
    }

    pub fn tracks(
        self,
        players: &Players,
        classes: &Classes,
        hz: u16,
        boundaries: &[u32],
        calls: &[lives::Call],
        diag: &mut Counters,
    ) -> Vec<Track> {
        let mut history = BTreeMap::<u32, History>::new();
        for (p, reset) in mapped_resets(calls, players, diag) {
            history.entry(p).or_default().resets.push(reset);
        }
        for m in self.chunks.into_iter().flatten() {
            if let Some(p) = m.player(players, diag) {
                history.entry(p).or_default().moves.push(m);
            }
        }
        history
            .into_iter()
            .filter_map(|(p, h)| h.track(p, classes, hz, boundaries, diag))
            .collect()
    }
}

impl History {
    fn track(
        self,
        p: u32,
        classes: &Classes,
        hz: u16,
        boundaries: &[u32],
        diag: &mut Counters,
    ) -> Option<Track> {
        let mut resets = Resets::new(self.resets);
        let mut samples = Vec::with_capacity(self.moves.len() + resets.times.len());
        for m in self.moves.ordered() {
            if let Some((reset, sample)) = resets.accept(m, classes, diag) {
                if let Some(at) = reset {
                    samples.push(at);
                }
                samples.push(sample);
            }
        }
        let cuts = if samples.is_empty() {
            Vec::new()
        } else {
            sample(&mut samples, hz, boundaries, &resets.times, diag)
        };
        Track::complete(p, samples, cuts, resets.times, diag)
    }
}

pub(super) fn mapped_resets(
    calls: &[lives::Call],
    players: &Players,
    diag: &mut Counters,
) -> impl Iterator<Item = (u32, Reset)> {
    calls.iter().filter_map(move |call| {
        let lives::Event::Reset(pose) = call.event else {
            return None;
        };
        let Some(p) = call.target.and_then(|b| players.bound(b)) else {
            count(diag, "unknownReset", 1);
            return None;
        };
        let [x, y, z] = pose.translation;
        #[cfg(all(
            feature = "vrfview-browser",
            target_arch = "wasm32",
            target_os = "unknown"
        ))]
        let yaw = super::browser::yaw::degrees(pose.rotation_xyz[2]);
        #[cfg(not(all(
            feature = "vrfview-browser",
            target_arch = "wasm32",
            target_os = "unknown"
        )))]
        let yaw = pose.yaw_degrees;
        let at = [x, y, z, yaw, 0.];
        let transform = if parked(x, z) {
            count(diag, "parkedReset", 1);
            None
        } else if !at.into_iter().all(spatial) {
            count(diag, "invalidReset", 1);
            None
        } else {
            Some(at)
        };
        let source = call.position.source;
        Some((
            p,
            Reset {
                t: source.time_ms,
                packet: source.packet_id,
                body: pose.character_net_guid,
                pose: transform,
            },
        ))
    })
}

// Both producers consume even an unplaceable reset on the first eligible
// observation. A rejected pose is still such an observation.
pub(super) struct Resets {
    pending: std::iter::Peekable<std::vec::IntoIter<Reset>>,
    pub(super) times: Vec<u32>,
}

impl Default for Resets {
    fn default() -> Self {
        Self::new(Vec::new())
    }
}

impl Resets {
    pub(super) fn new(mut rows: Vec<Reset>) -> Self {
        rows.sort_by_key(|r| (r.t, r.packet));
        let mut times: Vec<_> = rows.iter().map(|r| r.t).collect();
        times.dedup();
        Self {
            pending: rows.into_iter().peekable(),
            times,
        }
    }

    pub(super) fn accept(
        &mut self,
        m: Move,
        classes: &Classes,
        diag: &mut Counters,
    ) -> Option<(Option<Sample>, Sample)> {
        let mut consumed = None;
        while let Some(r) = self
            .pending
            .next_if(|r| r.t < m.t || r.t == m.t && m.packet.is_some_and(|p| p >= r.packet))
        {
            consumed = Some(r);
        }
        if self.pending.peek().is_some_and(|r| r.t == m.t) {
            let reason = if m.packet.is_some() {
                "previousLifeSamples"
            } else {
                "unorderedResetSamples"
            };
            count(diag, reason, 1);
            return None;
        }
        let values = m.pose?;
        let reset = consumed.and_then(|r| {
            if r.t == m.t {
                count(diag, "resetCorrections", 1);
                return None;
            }
            let pose = r.pose.filter(|_| {
                r.body == m.body
                    && m.t - r.t <= 480
                    && classes.path(r.body, r.t, Some(r.packet)).is_some()
                    && classes.path(m.body, m.t, m.packet).is_some()
            })?;
            Some(Sample {
                t: r.t,
                body: r.body,
                pose: Pose::AtReset(Box::new(pose)),
            })
        });
        Some((
            reset,
            Sample {
                t: m.t,
                body: m.body,
                pose: Pose::Move(values),
            },
        ))
    }
}

fn parked(x: f64, z: f64) -> bool {
    (-52_000. ..=-48_000.).contains(&x) && (-51_900. ..=-47_900.).contains(&z)
}

fn jump(a: &Sample, b: &Sample) -> bool {
    let (x, y) = (a.pose.values(), b.pose.values());
    (0..3).map(|i| (x[i] - y[i]).powi(2)).sum::<f64>() >= 500. * 500.
}

pub(super) fn forced(a: &Sample, b: &Sample, cut: bool) -> bool {
    cut || b.t - a.t > 1000 || jump(a, b)
}

pub(super) fn new_bin(a: u32, b: u32, hz: u16) -> bool {
    let bin = |t: u32| u64::from(t) * u64::from(hz) / 1000;
    bin(a) != bin(b)
}

fn sample(
    rows: &mut Vec<Sample>,
    hz: u16,
    boundaries: &[u32],
    resets: &[u32],
    diag: &mut Counters,
) -> Vec<u32> {
    let all = rows.len();
    rows.dedup_by(|later, first| {
        if first.t != later.t {
            return false;
        }
        std::mem::swap(first, later);
        true
    });
    count(diag, "duplicateTimes", (all - rows.len()) as u64);
    let mut cuts = Vec::new();
    let mut keep = if hz == 0 {
        Vec::new()
    } else {
        vec![false; rows.len()]
    };
    let mut pending = resets.iter().copied().peekable();
    for (i, pair) in rows.windows(2).enumerate() {
        let (a, b) = (&pair[0], &pair[1]);
        while pending.next_if(|&t| t < b.t).is_some() {}
        let cut = pending.next_if_eq(&b.t).is_some() || a.body != b.body;
        if cut {
            cuts.push(b.t);
        }
        if hz > 0 {
            if forced(a, b, cut) {
                keep[i] = true;
                keep[i + 1] = true;
            } else if new_bin(a.t, b.t, hz) {
                keep[i + 1] = true;
            }
        }
    }
    if hz > 0 && !rows.is_empty() {
        keep[0] = true;
        keep[rows.len() - 1] = true;
        for &t in boundaries.iter().chain(resets) {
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
    #[serde(skip_serializing_if = "Vec::is_empty")]
    gaps: Vec<u32>,
}

impl Track {
    pub(super) fn complete(
        p: u32,
        samples: Vec<Sample>,
        cuts: Vec<u32>,
        times: Vec<u32>,
        diag: &mut Counters,
    ) -> Option<Self> {
        let Some(first) = samples.first() else {
            count(diag, "resetWithoutTrack", times.len() as u64);
            return None;
        };
        let gaps: Vec<_> = times
            .into_iter()
            .filter(|&t| t > first.t && cuts.binary_search(&t).is_err())
            .collect();
        count(diag, "resetGaps", gaps.len() as u64);
        Some(Self {
            p,
            samples,
            cuts,
            gaps,
        })
    }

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
impl From<Vec<Move>> for Movement {
    fn from(rows: Vec<Move>) -> Self {
        let mut movement = Self::default();
        for m in rows {
            movement.push(m);
        }
        movement
    }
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
            samples.sort_by_key(|s| s.t);
            sample(&mut samples, hz, &[], &[], &mut d);
            assert_eq!(samples[0].pose.values(), [8.; 5]);
            assert!(samples.iter().map(|s| s.t).eq(expected.iter().copied()));
        }
        assert_eq!(d["duplicateTimes"], 4);
        let mut samples = rows(&[u32::MAX - 2, u32::MAX]);
        sample(&mut samples, 1000, &[], &[], &mut d);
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
            let mut samples = moves(&[0, 10, 20, 30, 40, 50, 60, 10, 30], 2);
            for i in [1, 4, 5, 8] {
                samples[i].body = 4;
            }
            let mut diag = Counters::new();
            let tracks = Movement::from(samples).tracks(
                &players,
                &Classes::default(),
                hz,
                &[],
                &[],
                &mut diag,
            );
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
            assert!(sample(&mut samples, 1, &[40, 69, 0, 95, 69], &[], &mut d).is_empty());
            assert!(samples.iter().map(|s| s.t).eq(expected.iter().copied()));
        }
    }

    fn moves(times: &[u32], body: u32) -> Vec<Move> {
        times
            .iter()
            .enumerate()
            .map(|(i, &t)| Move {
                t,
                body,
                packet: Some(10 + i as u32),
                pose: Some([i as f32; 5]),
            })
            .collect()
    }
    fn fixture() -> (Players, Classes, lives::Call) {
        let history = lives::tests::collect(crate::wire::Route::ResetForRespawn, "").unwrap();
        let mut call = history.calls()[0];
        call.position.source.time_ms = 100;
        call.position.source.packet_id = 10;
        let lives::Event::Reset(v) = &mut call.event else {
            panic!()
        };
        v.translation = [1. + f64::EPSILON, 2., 3.];
        let players = Players {
            states: BTreeMap::from([(8, 1)]),
            bodies: BTreeMap::from([(6, 1), (2, 1)]),
            ..Default::default()
        };
        let mut classes = Classes::default();
        classes.observe(&[crate::ActorRecord {
            actor_net_guid: 6,
            event: "open",
            class_path: Some(
                crate::gameplay::classes::Agent::Grenadier
                    .character_class()
                    .into(),
            ),
            ..Default::default()
        }]);
        (players, classes, call)
    }

    #[test]
    fn exact_reset_and_tied_correction_keep_cuts_without_inventing_a_track() {
        let (players, classes, reset) = fixture();
        let mut d = Counters::new();
        assert!(
            Movement::default()
                .tracks(&players, &classes, 12, &[], &[reset], &mut d)
                .is_empty()
        );
        assert_eq!(d["resetWithoutTrack"], 1);
        let make = |time_ms, translation| {
            let mut call = reset;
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
        let m = moves(&[0, 15, 20, 20, 30, 50], 6);
        let tracks = Movement::from(m).tracks(&players, &classes, 1, &[], &calls, &mut d);
        let [track] = tracks.as_slice() else { panic!() };
        assert_eq!(track.cuts, [10, 20]);
        assert_eq!(track.gaps, [40]);
        assert_eq!(track.respawn_poses(), 1);
        assert_eq!(track.samples[1].pose.values()[0], exact);
        assert_eq!(track.samples[3].pose.values(), [3.; 5]);
        assert_eq!(track.samples[3].body, 6);
        assert_eq!(d["duplicateTimes"], 1);
        assert_eq!(d["resetCorrections"], 1);
        assert_eq!(d["parkedReset"], 1);
        assert_eq!(d["unknownReset"], 1);
    }

    #[test]
    fn same_tick_move_is_a_cut_but_never_an_inserted_transform() {
        let (players, classes, reset) = fixture();
        for hz in [0, 1, 12] {
            let mut d = Counters::new();
            let m = moves(&[0, 100, 100, 130], 6);
            let tracks = Movement::from(m).tracks(&players, &classes, hz, &[], &[reset], &mut d);
            let [track] = tracks.as_slice() else { panic!() };
            assert_eq!(track.cuts, [100]);
            assert!(track.gaps.is_empty());
            assert_eq!(track.respawn_poses(), 0);
            assert_eq!(track.samples[1].pose.values(), [2.; 5]);
            assert_eq!(d["duplicateTimes"], 1);
            assert_eq!(d["resetCorrections"], 1);
        }
    }

    #[test]
    fn first_move_in_the_same_life_confirms_only_through_480_ms() {
        for (case, time, insert) in [
            ("limit", 580, true),
            ("late", 581, false),
            ("no move", 0, false),
            ("other body", 150, false),
            ("parked first", 150, false),
            ("new reset", 150, false),
            ("before close", 150, true),
            ("at close", 150, false),
            ("after close", 150, false),
            ("reopened", 150, false),
        ] {
            for hz in [0, 1] {
                let (players, mut classes, r) = fixture();
                let mut calls = vec![r];
                let mut m = moves(&[0, time, 700], 6);
                match case {
                    "no move" => m.truncate(1),
                    "other body" => m[1].body = 2,
                    "parked first" => m[1].pose = None,
                    "new reset" => {
                        let mut r = r;
                        r.position.source.time_ms = time;
                        calls.push(r);
                    }
                    "before close" | "at close" | "after close" | "reopened" => {
                        let close = crate::ActorRecord {
                            actor_net_guid: 6,
                            event: "close",
                            time_ms: if case == "reopened" { 130 } else { time },
                            packet_id: match case {
                                "before close" => 12,
                                "at close" => 11,
                                _ => 10,
                            },
                            ..Default::default()
                        };
                        classes.observe(&[close]);
                        if case == "reopened" {
                            classes.observe(&[crate::ActorRecord {
                                actor_net_guid: 6,
                                event: "open",
                                time_ms: 140,
                                packet_id: 11,
                                class_path: Some(
                                    crate::gameplay::classes::Agent::Grenadier
                                        .character_class()
                                        .into(),
                                ),
                                ..Default::default()
                            }]);
                        }
                    }
                    _ => (),
                }
                let mut d = Counters::new();
                let tracks = Movement::from(m).tracks(&players, &classes, hz, &[], &calls, &mut d);
                let [track] = tracks.as_slice() else { panic!() };
                assert_eq!(track.respawn_poses(), u64::from(insert), "{case} {hz}");
                assert_eq!(track.cuts.contains(&100), insert, "{case} {hz}");
                let json = serde_json::to_value(track).unwrap();
                if insert {
                    assert_eq!(track.samples[1].t, 100);
                    assert_eq!(track.samples[1].pose.values()[0], 1. + f64::EPSILON);
                    assert!(json.get("gaps").is_none());
                } else {
                    assert_eq!(json["gaps"], serde_json::json!([100]));
                    assert!(!track.samples.iter().any(|s| s.t == 100));
                    assert_eq!(d["resetGaps"], 1);
                }
            }
        }
    }

    #[test]
    fn earlier_or_unordered_ties_cannot_supply_or_block_later_corroboration() {
        let (players, classes, r) = fixture();
        for (packet, reason) in [
            (None, "unorderedResetSamples"),
            (Some(9), "previousLifeSamples"),
        ] {
            for later in [false, true] {
                let mut m = moves(&[0, 100, 101], 6);
                m[1].packet = packet;
                if !later {
                    m.pop();
                }
                let mut d = Counters::new();
                let tracks = Movement::from(m).tracks(&players, &classes, 1, &[], &[r], &mut d);
                let [track] = tracks.as_slice() else { panic!() };
                assert_eq!(track.respawn_poses(), u64::from(later));
                assert_eq!(track.gaps.contains(&100), !later);
                assert_eq!(d[reason], 1);
                if later {
                    assert_eq!(track.samples[1].pose.values()[0], 1. + f64::EPSILON);
                } else {
                    assert_eq!(track.len(), 1);
                }
            }
        }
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
        let tracks = m.tracks(&players, &Classes::default(), 0, &[], &[], &mut d);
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
            gaps: Vec::new(),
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
        assert!(json.get("gaps").is_none());
        assert!(!spatial(f64::NAN));
        assert!(!spatial(f64::INFINITY));
        assert!(!spatial(9_007_199_254_740_992.));
    }
}

#[cfg(test)]
#[path = "motion_tests.rs"]
mod motion_tests;
