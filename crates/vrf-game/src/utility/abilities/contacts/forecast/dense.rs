#![forbid(unsafe_code)]

//! Fully populated lists only. Never allocate based on an unverified
//! element count. A malformed trailing item invalidates the enclosing list.
use super::{PathPoint, Segment};
use crate::abilities::tagged::{bits, object, packed};
use std::collections::BTreeSet;
use vrf_base::Cursor;
use vrf_records::FieldRecord;

struct Dense<'a>(Cursor<'a>);
impl Dense<'_> {
    fn key(&mut self, n: u32) -> Option<()> {
        (packed(&mut self.0)? == n).then_some(())
    }
    fn field(&mut self, h: u32, bits: u32) -> Option<()> {
        self.key(h + 1)?;
        self.key(bits)
    }
    fn vector(&mut self, h: u32) -> Option<[f64; 3]> {
        self.field(h, 192)?;
        let v = self.0.read_vector().ok()?;
        v.into_iter().all(f64::is_finite).then_some(v)
    }
    fn scalar(&mut self, h: u32) -> Option<f32> {
        self.field(h, 32)?;
        let n = self.0.read_f32().ok()?;
        n.is_finite().then_some(n)
    }
    fn flag(&mut self, h: u32) -> Option<bool> {
        self.field(h, 1)?;
        self.0.read_bit().ok()
    }
}
fn list<T>(row: &FieldRecord, mut item: impl FnMut(&mut Dense<'_>) -> Option<T>) -> Option<Vec<T>> {
    if !row.value.is_none() {
        return None;
    }
    let mut source = Dense(bits(row)?);
    let count = packed(&mut source.0)?;
    if !(1..=vrf_decode::MAX_ELEMENTS).contains(&count) {
        return None;
    }
    let mut out = Vec::new();
    for i in 1..=count {
        source.key(i)?;
        out.push(item(&mut source)?);
        source.key(0)?;
    }
    source.key(0)?;
    source.0.at_end().then_some(out)
}
pub(super) fn points(row: &FieldRecord) -> Option<Vec<PathPoint>> {
    let mut last = None;
    list(row, |r| {
        let elapsed_seconds = r.scalar(1)?;
        if last.map_or(elapsed_seconds != 0., |t| t >= elapsed_seconds) {
            return None;
        }
        last = Some(elapsed_seconds);
        Some(PathPoint {
            elapsed_seconds,
            location: r.vector(2)?,
            velocity: r.vector(3)?,
        })
    })
}
pub(super) fn segments(row: &FieldRecord) -> Option<Vec<Segment>> {
    list(row, |r| {
        Some(Segment {
            location: r.vector(1)?,
            end: r.vector(2)?,
            forward: r.vector(3)?,
            start_distance: r.scalar(4)?,
            end_distance: r.scalar(5)?,
            last: r.flag(6)?,
            bounce: r.flag(7)?,
            teleport: r.flag(8)?,
        })
    })
}
pub(super) fn references(row: &FieldRecord) -> Option<Vec<u32>> {
    let mut ids = BTreeSet::new();
    list(row, |r| {
        r.key(18)?;
        let n = object(&mut r.0)?;
        (n != 0 && n % 2 == 0 && ids.insert(n)).then_some(n)
    })
}
