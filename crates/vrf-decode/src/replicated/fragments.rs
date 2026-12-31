#![forbid(unsafe_code)]

//! Ground fragments. The bit offsets describe each inner fast-array body.
//! All entries share one work budget, including nested point lists.

use super::{Error, Result, end, packed, window};
use crate::fastarray::{ChecksumMode, Header, read_header};
use crate::{FVector, MAX_ELEMENTS, MAX_TOTAL_LEAVES};
use std::collections::BTreeSet;
use vrf_base::Cursor;
pub use vrf_data::reflection::GroundKind as Member;

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Fragment {
    pub replication_id: i32,
    pub id: Option<i32>,
    pub active: Option<bool>,
    pub status: Option<u8>,
    pub segments: Option<Vec<[u8; 2]>>,
    pub points: Option<Vec<FVector>>,
    pub ceilings: Option<Vec<f32>>,
    pub distances: Option<Vec<f32>>,
    pub junctions_cleared: bool,
    pub grid_x: Option<i32>,
    pub grid_y: Option<i32>,
    pub travel_distance: Option<f32>,
    pub ceiling: Option<f32>,
    pub floor: Option<f32>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub bit_offset: u32,
    pub bit_count: u32,
    pub header: Header,
    pub deleted: Vec<i32>,
    pub changes: Vec<Fragment>,
}

struct Grid<F> {
    resolve: F,
    budget: usize,
}

fn expect(r: &mut Cursor<'_>, n: u32) -> Result<()> {
    (packed(r)? == n).then_some(()).ok_or(Error::Layout)
}

fn number(r: &mut Cursor<'_>) -> Result<f32> {
    let value = r.read_f32()?;
    value.is_finite().then_some(value).ok_or(Error::Value)
}

impl<F: Fn(u32) -> Option<Member>> Grid<F> {
    fn debit(&mut self, n: u32) -> Result<()> {
        self.budget = self.budget.checked_sub(n as usize).ok_or(Error::Layout)?;
        Ok(())
    }

    fn entry(&mut self, r: &mut Cursor<'_>) -> Result<Entry> {
        if r.read_uint(2)? != 0 {
            return Err(Error::Layout);
        }
        let bit_count = packed(r)?;
        let bit_offset = r.bit_pos() as u32;
        let mut body = r.sub_reader(bit_count.into())?;
        let header = read_header(&mut body, ChecksumMode::Absent).ok_or(Error::Layout)?;
        self.debit(1)?;
        self.debit(header.num_deletes)?;
        self.debit(header.num_changed)?;
        let mut ids = BTreeSet::new();
        let mut read_id = |source: &mut Cursor<'_>| {
            let id = source.read_i32()?;
            ids.insert(id).then_some(id).ok_or(Error::Layout)
        };
        let deleted = (0..header.num_deletes)
            .map(|_| read_id(&mut body))
            .collect::<Result<Vec<_>>>()?;
        let mut changes = Vec::new();
        for _ in 0..header.num_changed {
            let replication_id = read_id(&mut body)?;
            let mut fragment = Fragment {
                replication_id,
                ..Default::default()
            };
            let mut min = 0;
            let mut seen = 0_u32;
            while let Some(h) = packed(&mut body)?.checked_sub(1) {
                if h < min {
                    return Err(Error::Layout);
                }
                min = h + 1;
                let kind = (self.resolve)(h).ok_or(Error::Scope)?;
                let flag = 1 << kind as u32;
                if seen & flag != 0 {
                    return Err(Error::Layout);
                }
                seen |= flag;
                let bits = packed(&mut body)?;
                let mut payload = body.sub_reader(bits.into())?;
                self.update(&mut fragment, &mut payload, kind, min)?;
                end(&payload)?;
            }
            if seen == 0 {
                return Err(Error::Layout);
            }
            changes.push(fragment);
        }
        end(&body)?;
        Ok(Entry {
            bit_offset,
            bit_count,
            header,
            deleted,
            changes,
        })
    }

    fn list<T>(
        &mut self,
        r: &mut Cursor<'_>,
        read: impl Fn(&Self, &mut Cursor<'_>) -> Result<T>,
    ) -> Result<Vec<T>> {
        let n = packed(r)?;
        if n > MAX_ELEMENTS {
            return Err(Error::Layout);
        }
        self.debit(n)?;
        let mut rows = Vec::new();
        for i in 1..=n {
            expect(r, i)?;
            rows.push(read(self, r)?);
            expect(r, 0)?;
        }
        expect(r, 0)?;
        Ok(rows)
    }

    fn child<'a>(&self, r: &mut Cursor<'a>, h: u32, k: Member, width: u32) -> Result<Cursor<'a>> {
        expect(r, h.checked_add(1).ok_or(Error::Layout)?)?;
        expect(r, width)?;
        if (self.resolve)(h) != Some(k) {
            return Err(Error::Scope);
        }
        Ok(r.sub_reader(width.into())?)
    }

    fn update(
        &mut self,
        out: &mut Fragment,
        r: &mut Cursor<'_>,
        kind: Member,
        first: u32,
    ) -> Result<()> {
        use Member::*;
        match kind {
            Id => out.id = Some(r.read_i32()?),
            Active => out.active = Some(r.read_bit()?),
            Status => {
                let code = r.read_bits(3)? as u8;
                if code >= 4 {
                    return Err(Error::Value);
                }
                out.status = Some(code);
            }
            Segments => {
                let second = first.checked_add(1).ok_or(Error::Layout)?;
                out.segments = Some(self.list(r, |s, b| {
                    let left = s.child(b, first, Begin, 8)?.read_u8()?;
                    let right = s.child(b, second, End, 8)?.read_u8()?;
                    Ok([left, right])
                })?);
            }
            Points => {
                out.points = Some(self.list(r, |s, b| {
                    let p = FVector::read_doubles(&mut s.child(b, first, Point, 192)?)?;
                    p.is_finite().then_some(p).ok_or(Error::Value)
                })?)
            }
            Ceilings | Distances => {
                let (field, expected) = if kind == Ceilings {
                    (&mut out.ceilings, PointCeiling)
                } else {
                    (&mut out.distances, PointDistance)
                };
                *field = Some(self.list(r, |s, b| number(&mut s.child(b, first, expected, 32)?))?);
            }
            Junctions => {
                expect(r, 0)?;
                expect(r, 0)?;
                out.junctions_cleared = true;
            }
            X => out.grid_x = Some(r.read_i32()?),
            Y => out.grid_y = Some(r.read_i32()?),
            TravelDistance => out.travel_distance = Some(number(r)?),
            Ceiling => out.ceiling = Some(number(r)?),
            Floor => out.floor = Some(number(r)?),
            _ => return Err(Error::Layout),
        }
        Ok(())
    }
}

pub fn decode(
    raw: &[u8],
    bits: u32,
    resolve: impl Fn(u32) -> Option<Member>,
) -> Result<Vec<Entry>> {
    let mut r = window(raw, bits)?;
    let mut grid = Grid {
        resolve,
        budget: MAX_TOTAL_LEAVES,
    };
    let mut entries = Vec::new();
    while !r.at_end() {
        entries.push(grid.entry(&mut r)?);
    }
    if entries.is_empty() {
        return Err(Error::Window);
    }
    Ok(entries)
}
