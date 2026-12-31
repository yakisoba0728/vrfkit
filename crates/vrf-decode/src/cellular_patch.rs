#![forbid(unsafe_code)]

//! Ground patches use a dense row-major grid. Derive the number of nodes
//! from checked bounds before traversing the variable-length parameter.

use crate::{BuildId, FVector, Scope, is_zero_padded, strict};
use vrf_base::{Cursor, Fault};
use vrf_data::arrays::{PANDEMIC, THORNE, THORNE_INVALID};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Route {
    Thorne,
    Pandemic,
}

#[derive(Clone, Copy, Debug)]
pub struct Parameter<'a> {
    pub compatible_checksum: u32,
    pub raw_bits: &'a [u8],
    pub bit_count: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Node {
    pub xy: [i32; 2],
    pub floor_z: f32,
    pub ceiling_z: f32,
    pub distance: f32,
    pub normal: FVector,
    pub edge_point: bool,
    pub status: u8,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Grid {
    pub min: [i32; 2],
    pub max: [i32; 2],
    pub lowest_node: f32,
    pub highest_node: f32,
    pub max_distance: f32,
    pub line_size: i32,
    pub patch_is_valid: bool,
    pub nodes: Option<Vec<Node>>,
}

#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Bits(#[from] Fault),
    #[error("unmeasured cellular patch build or route")]
    Scope,
    #[error("unexpected cellular patch parameter, width or padding")]
    Parameter,
    #[error("invalid cellular patch bounds or line size")]
    Bounds,
    #[error("unexpected cellular patch array layout")]
    Array,
    #[error("invalid cellular patch node")]
    Node,
    #[error("inconsistent cellular patch summary")]
    Summary,
}

type Result<T> = std::result::Result<T, Error>;

impl Parameter<'_> {
    fn check(self, crc: u32, bits: u32) -> Result<()> {
        if self.compatible_checksum != crc
            || self.bit_count != bits
            || !is_zero_padded(self.raw_bits, bits)
        {
            return Err(Error::Parameter);
        }
        Ok(())
    }
    fn word(self, crc: u32) -> Result<[u8; 4]> {
        self.check(crc, 32)?;
        self.raw_bits.try_into().map_err(|_| Error::Parameter)
    }
}

pub fn decode(params: &[Parameter<'_>], branch: &str, route: Route) -> Result<Grid> {
    let mask = match route {
        Route::Thorne => THORNE,
        Route::Pandemic => PANDEMIC,
    };
    let build = BuildId::for_branch(branch)
        .filter(|id| mask.contains(*id, Scope::Main))
        .ok_or(Error::Scope)?;
    let [x0, y0, x1, y1, lo, hi, dist, middle @ .., valid, stride] = params else {
        return Err(Error::Parameter);
    };
    valid.check(87046630, 1)?;
    let mut grid = Grid {
        min: [
            i32::from_le_bytes(x0.word(2015810256)?),
            i32::from_le_bytes(y0.word(2039689165)?),
        ],
        max: [
            i32::from_le_bytes(x1.word(1675081106)?),
            i32::from_le_bytes(y1.word(1650608271)?),
        ],
        lowest_node: f32::from_le_bytes(lo.word(640684540)?),
        highest_node: f32::from_le_bytes(hi.word(2293516150)?),
        max_distance: f32::from_le_bytes(dist.word(934544349)?),
        line_size: i32::from_le_bytes(stride.word(1192550726)?),
        patch_is_valid: valid.raw_bits[0] != 0,
        nodes: None,
    };
    let count = grid.area()?;
    match (grid.patch_is_valid, middle) {
        (true, [nodes]) => grid.nodes = Some(grid.nodes(*nodes, route, count)?),
        (false, [])
            if route == Route::Thorne
                && THORNE_INVALID.contains(build, Scope::Main)
                && count == 1
                && grid.lowest_node == f32::MAX
                && grid.highest_node == -f32::MAX
                && grid.max_distance == 0. => {}
        _ => return Err(Error::Summary),
    }
    Ok(grid)
}

impl Grid {
    fn area(&self) -> Result<u32> {
        let mut area = 1;
        for (i, (&a, &b)) in self.min.iter().zip(&self.max).enumerate() {
            let length = i64::from(b) - i64::from(a) + 1;
            if a > 0 || b < 0 || length > 169 || (i == 0 && length != i64::from(self.line_size)) {
                return Err(Error::Bounds);
            }
            area *= length as u32;
        }
        (area <= 169).then_some(area).ok_or(Error::Bounds)
    }
    fn nodes(&self, p: Parameter<'_>, route: Route, count: u32) -> Result<Vec<Node>> {
        // The count itself and indices 128..=count add one more octet.
        let extra = if count < 128 { 0 } else { count - 126 };
        p.check(303536822, 16 + 260 * count + 8 * extra)?;
        let mut r = Cursor::with_bit_len(p.raw_bits, p.bit_count.into())?;
        expect(&mut r, count)?;
        let mut entries = Vec::with_capacity(count as usize);
        let (mut lo, mut hi, mut found) = (f32::MAX, -f32::MAX, false);
        for i in 0..count {
            expect(&mut r, i + 1)?;
            let xy = [
                self.min[0] + i as i32 % self.line_size,
                self.min[1] + i as i32 / self.line_size,
            ];
            let item = Node::read(&mut r, xy, route)?;
            if item.status == 3 {
                lo = lo.min(item.floor_z);
                hi = hi.max(item.ceiling_z);
                found |= item.distance == self.max_distance;
            }
            entries.push(item);
        }
        expect(&mut r, 0)?;
        if !r.at_end() {
            return Err(Error::Array);
        }
        if !found || self.lowest_node != lo || self.highest_node != hi {
            return Err(Error::Summary);
        }
        Ok(entries)
    }
}

fn expect(r: &mut Cursor<'_>, key: u32) -> Result<()> {
    (strict::packed(r, Error::Array)? == key)
        .then_some(())
        .ok_or(Error::Array)
}
fn leaf(r: &mut Cursor<'_>, h: u32, bits: u32) -> Result<()> {
    let actual = strict::header(r, h, Error::Array, |_| Error::Array)?;
    (actual == bits).then_some(()).ok_or(Error::Array)
}

impl Node {
    fn read(r: &mut Cursor<'_>, xy: [i32; 2], route: Route) -> Result<Self> {
        let mut number = |h| {
            leaf(r, h, 32)?;
            Ok::<_, Error>(r.read_f32()?)
        };
        let floor_z = number(8)?;
        let ceiling_z = number(9)?;
        let distance = number(10)?;
        leaf(r, 11, 48)?;
        let normal = FVector::normal(r)?;
        leaf(r, 12, 1)?;
        let edge_point = r.read_bit()?;
        leaf(r, 13, 3)?;
        let status = r.read_bits(3)? as u8;
        expect(r, 0)?;
        let item = Self {
            xy,
            floor_z,
            ceiling_z,
            distance,
            normal,
            edge_point,
            status,
        };
        item.valid(route).then_some(item).ok_or(Error::Node)
    }
    fn valid(&self, route: Route) -> bool {
        let origin = self.xy == [0, 0];
        let d = self.distance;
        if ![self.floor_z, self.ceiling_z, d]
            .into_iter()
            .all(f32::is_finite)
            || self.floor_z > self.ceiling_z
            || d < 0.
            || (origin && self.status != 3)
            || (self.edge_point && (self.status != 3 || route != Route::Pandemic))
        {
            return false;
        }
        let axis = self.normal.to_array();
        let up = axis == [0., 0., 1.];
        let length2 = axis.into_iter().map(|n| n * n).sum::<f64>();
        match self.status {
            0 => self.floor_z == 0. && self.ceiling_z == 0. && d == 0. && length2 == 0.,
            2 => up && d > 0. && d < f32::MAX,
            3 => (length2 - 1.).abs() <= 0.00006 && d < f32::MAX && (d == 0.) == origin,
            4 => up && (d == f32::MAX || (route == Route::Pandemic && d > 0.)),
            _ => false,
        }
    }
}
