#![forbid(unsafe_code)]

//! Spatial keys use tenths, normalized signed zero and finite coordinates.
//! Remember each location write once even if many later frames retain it.
use super::super::History;
use super::{Candidate, Observation, View};
use std::{collections::BTreeMap, sync::Arc};
use vrf_decode::FVector;
type Point = [u32; 3];

pub(in crate::utility::abilities) fn point(coords: [Option<f32>; 3]) -> Option<Point> {
    let [Some(x), Some(y), Some(z)] = coords else {
        return None;
    };
    let values = [x, y, z];
    if values == [0.; 3] || values.iter().any(|v| !v.is_finite()) {
        return None;
    }
    Some(values.map(|n| if n == 0. { 0 } else { n.to_bits() }))
}

pub(in crate::utility::abilities) fn quantize(location: FVector) -> Option<Point> {
    point(location.to_array().map(|n| {
        let rounded = (n.abs() * 10. + 0.5).floor() / 10.;
        (n.abs() <= 1e37).then_some(rounded.copysign(n) as f32)
    }))
}

pub(super) fn select(
    points: &[Candidate],
    time: Option<u32>,
    view: View,
) -> impl Iterator<Item = &Candidate> {
    points.iter().filter(move |c| {
        (view == View::All || c.retained)
            && time.is_some_and(|ms| ms.abs_diff(c.first_cast_ms) <= 20_000)
    })
}
type ByPosition = BTreeMap<(u32, Point), Arc<[Candidate]>>;
pub(super) struct Positions(ByPosition);
impl Positions {
    pub fn build(history: &History) -> Self {
        let mut entries = BTreeMap::<_, BTreeMap<(usize, usize), Candidate>>::new();
        for (frame, row) in history.frames.iter().enumerate() {
            let cast = &history.casts[row.cast];
            let source = history.updates[history.frames[cast.first].update].source;
            for (location, write) in row.values.locations.iter().enumerate() {
                let Some(key) = quantize(write.value) else {
                    continue;
                };
                let matches = entries.entry((source.actor_net_guid, key)).or_default();
                let found = matches
                    .entry((row.cast, location))
                    .or_insert_with(|| Candidate {
                        cast: row.cast,
                        location,
                        first_cast_ms: source.time_ms,
                        retained: false,
                        observations: Vec::new(),
                    });
                found.retained = frame == cast.last;
                if found
                    .observations
                    .last()
                    .is_none_or(|v| v.row_ordinal != write.ordinal)
                {
                    found.observations.push(Observation {
                        frame,
                        row_ordinal: write.ordinal,
                    });
                }
            }
        }
        Self(
            entries
                .into_iter()
                .map(|(k, v)| (k, v.into_values().collect()))
                .collect(),
        )
    }
    pub fn get(&self, id: u32, position: [Option<f32>; 3]) -> Option<Arc<[Candidate]>> {
        self.0.get(&(id, point(position)?)).cloned()
    }
}
