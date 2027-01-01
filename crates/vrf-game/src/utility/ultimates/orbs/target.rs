#![forbid(unsafe_code)]

//! The target may first report the user one 8 ms tick after a start.
//! This exception needs the exact progress sample and two-row adjacency.
use super::{Hold, Position};

#[derive(Default)]
pub(super) struct Target {
    pub users: Vec<(Position, Option<u32>)>,
    pub progress: Vec<(Position, Option<f32>)>,
}
impl Target {
    fn delayed(&self, start: u32) -> Option<(Position, Option<u32>)> {
        let &(sample, value) = self
            .progress
            .iter()
            .find(|(p, _)| p.source.time_ms >= start)?;
        let end = start.checked_add(8)?;
        if sample.source.time_ms != end || (value? * 1000. - 8.).abs() > 0.5 {
            return None;
        }
        let mut later = self
            .users
            .iter()
            .filter(|(p, _)| start < p.source.time_ms && p.source.time_ms <= end);
        let &entry = later.next()?;
        (later.next().is_none()
            && entry.0.source == sample.source
            && sample.field_row_ordinal.checked_add(2) == Some(entry.0.field_row_ordinal))
        .then_some(entry)
    }
    pub fn confirm(&self, hold: &mut Hold) {
        let original = hold.target.source.time_ms;
        let start = hold.start.source.time_ms;
        let mut same = self
            .users
            .iter()
            .copied()
            .filter(|(p, _)| p.source.time_ms == original);
        let chosen = same.next().or_else(|| {
            if start == original {
                self.delayed(start)
            } else {
                None
            }
        });
        let Some((proof, Some(user))) = chosen else {
            return;
        };
        if same.next().is_some()
            || hold.start.source.object_net_guid != Some(user)
            || self
                .users
                .iter()
                .any(|(p, _)| original < p.source.time_ms && p.source.time_ms <= start)
        {
            return;
        }
        hold.reciprocal = Some(proof);
        let Some(last) = hold.last else { return };
        let end = last.source.time_ms;
        if proof.source.time_ms > end
            || self
                .users
                .iter()
                .any(|(p, _)| *p != proof && start < p.source.time_ms && p.source.time_ms < end)
        {
            return;
        }
        let mut count = 0;
        let mut peak = None::<f32>;
        for &(p, sample) in &self.progress {
            if p.source.time_ms <= start || p.source.time_ms > end {
                continue;
            }
            let Some(n) = sample else { return };
            if n > 0. {
                count += 1;
                peak = Some(peak.map_or(n, |old| old.max(n)));
            }
        }
        hold.positive_samples = count;
        hold.peak = peak;
    }
}
