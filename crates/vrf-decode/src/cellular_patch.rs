//! `CellularPatch:NetMulticastUpdateNodeGrid` on two measured patch actors.
//!
//! Pass the parameter rows of one call in physical order. The caller checks
//! the actor, function and declared parameter group, and keeps the original
//! rows even on error. Both X/Y pairs have the same leaf names. Their checksums
//! distinguish `NewGrid.Min` from `NewGrid.Max`. See `docs/CELLULAR_PATCHES.md`.

use crate::{
    FVector,
    decode::read_fixed_vector_normal,
    wire::{is_zero_padded, read_minimal_packed, short_field_width},
};
use vrf_bitio::{BitError, BitReader};

#[cfg(test)]
mod tests;

/// Owner classes with a measured main-stream grid RPC.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    /// `Patch_Thorne_4_SlowField_Production_C`, function handle 3.
    Thorne,
    /// `Patch_Pandemic_X_Circular_C`, function handle 1 on two early builds.
    Pandemic,
}

/// One exported parameter. Use the declared checksum, never the field name alone.
#[derive(Debug, Clone, Copy)]
pub struct Parameter<'a> {
    pub compatible_checksum: u32,
    pub raw_bits: &'a [u8],
    pub bit_count: u32,
}

/// All values of one `FPatchNode` including zero and sentinel states.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Node {
    /// Signed grid coordinates. X varies fastest.
    pub xy: [i32; 2],
    pub floor_z: f32,
    pub ceiling_z: f32,
    /// Grid steps, including `f32::MAX` on many state-4 nodes.
    pub distance: f32,
    pub normal: FVector,
    /// The transmitted bit of `bEdgePoint`.
    pub edge_point: bool,
    /// Numeric code. The `GroundVolumeComponent` enum does not apply here.
    pub status: u8,
}

/// One complete `NewGrid`. The bounds are inclusive, in grid units.
#[derive(Debug, Clone, PartialEq)]
pub struct Grid {
    pub min: [i32; 2],
    pub max: [i32; 2],
    pub lowest_node: f32,
    /// The declared parameter is spelled `HeighestNode`.
    pub highest_node: f32,
    /// Some Pandemic nodes exceed the transmitted value.
    pub max_distance: f32,
    pub line_size: i32,
    pub patch_is_valid: bool,
    /// Absent only in the measured explicit invalid form.
    pub nodes: Option<Vec<Node>>,
}

/// No partial grid is returned on error.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error(transparent)]
    Bits(#[from] BitError),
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

fn version(branch: &str, route: Route) -> Result<&str, Error> {
    let v = branch
        .strip_prefix("++Ares-Core+release-")
        .ok_or(Error::Scope)?;
    let valid = match route {
        Route::Pandemic => matches!(v, "11.09" | "12.00"),
        Route::Thorne => matches!(
            v,
            "11.06"
                | "11.08"
                | "11.09"
                | "11.10"
                | "11.11"
                | "12.00"
                | "12.01"
                | "12.02"
                | "12.03"
                | "12.04"
                | "12.05"
                | "12.06"
                | "12.07"
                | "12.08"
                | "12.09"
                | "13.01"
                | "13.02"
                | "13.04"
                | "13.05"
                | "13.09"
                | "13.10"
                | "13.11"
                | "china-13.11"
        ),
    };
    valid.then_some(v).ok_or(Error::Scope)
}

// At most 169 nodes measured. Even the largest count and one-based index
// require just two groups. Reject overlong representations of small values.
fn expect(r: &mut BitReader<'_>, wanted: u32) -> Result<(), Error> {
    let actual = read_minimal_packed(r)?.ok_or(Error::Array)?;
    if actual != wanted {
        return Err(Error::Array);
    }
    Ok(())
}

fn leaf(r: &mut BitReader<'_>, handle: u32, width: u32) -> Result<(), Error> {
    if let Some(actual) = short_field_width(r, handle) {
        return (actual == width).then_some(()).ok_or(Error::Array);
    }
    expect(r, handle + 1)?;
    expect(r, width)
}

fn node(r: &mut BitReader<'_>, xy: [i32; 2], route: Route) -> Result<Node, Error> {
    leaf(r, 8, 32)?;
    let floor_z = r.read_f32()?;
    leaf(r, 9, 32)?;
    let ceiling_z = r.read_f32()?;
    leaf(r, 10, 32)?;
    let distance = r.read_f32()?;
    leaf(r, 11, 48)?;
    let normal = read_fixed_vector_normal(r)?;
    leaf(r, 12, 1)?;
    let edge_point = r.read_bit()?;
    leaf(r, 13, 3)?;
    let status = r.read_bits(3)? as u8;
    expect(r, 0)?;

    let up = normal.x == 0.0 && normal.y == 0.0 && normal.z == 1.0;
    let norm = normal.x * normal.x + normal.y * normal.y + normal.z * normal.z;
    let origin = xy == [0, 0];
    let valid = match status {
        0 => floor_z == 0.0 && ceiling_z == 0.0 && distance == 0.0 && norm == 0.0,
        2 => up && distance > 0.0 && distance < f32::MAX,
        3 => (norm - 1.0).abs() <= 0.00006 && distance < f32::MAX && (distance == 0.0) == origin,
        4 => up && (distance == f32::MAX || (route == Route::Pandemic && distance > 0.0)),
        _ => false,
    };
    if !valid
        || !floor_z.is_finite()
        || !ceiling_z.is_finite()
        || floor_z > ceiling_z
        || !distance.is_finite()
        || distance < 0.0
        || (origin && status != 3)
        || (edge_point && (route != Route::Pandemic || status != 3))
    {
        return Err(Error::Node);
    }
    Ok(Node {
        xy,
        floor_z,
        ceiling_z,
        distance,
        normal,
        edge_point,
        status,
    })
}

impl Grid {
    fn area(&self) -> Result<u32, Error> {
        let mut size = 1;
        for axis in 0..2 {
            let span = i64::from(self.max[axis]) - i64::from(self.min[axis]) + 1;
            if self.min[axis] > 0
                || self.max[axis] < 0
                || span > 169
                || (axis == 0 && span != i64::from(self.line_size))
            {
                return Err(Error::Bounds);
            }
            size *= span as u32;
        }
        if size > 169 {
            return Err(Error::Bounds);
        }
        Ok(size)
    }

    fn read_nodes(&self, p: Parameter<'_>, route: Route, count: u32) -> Result<Vec<Node>, Error> {
        let mut r = BitReader::with_bit_len(p.raw_bits, p.bit_count.into())?;
        expect(&mut r, count)?;
        let mut nodes = Vec::with_capacity(count as usize);
        let mut low = f32::MAX;
        let mut high = -f32::MAX;
        let mut found = false;
        for i in 0..count {
            expect(&mut r, i + 1)?;
            let x = self.min[0] + (i as i32 % self.line_size);
            let y = self.min[1] + (i as i32 / self.line_size);
            let n = node(&mut r, [x, y], route)?;
            if n.status == 3 {
                low = low.min(n.floor_z);
                high = high.max(n.ceiling_z);
                found |= n.distance == self.max_distance;
            }
            nodes.push(n);
        }
        expect(&mut r, 0)?;
        if !r.at_end() {
            return Err(Error::Array);
        }
        if !found || low != self.lowest_node || high != self.highest_node {
            return Err(Error::Summary);
        }
        Ok(nodes)
    }
}

fn check(p: Parameter<'_>, checksum: u32, width: u32) -> Result<(), Error> {
    if p.compatible_checksum != checksum
        || p.bit_count != width
        || !is_zero_padded(p.raw_bits, width)
    {
        return Err(Error::Parameter);
    }
    Ok(())
}

fn word(p: Parameter<'_>, checksum: u32) -> Result<[u8; 4], Error> {
    check(p, checksum, 32)?;
    p.raw_bits.try_into().map_err(|_| Error::Parameter)
}

/// Decode a complete set of parameter windows from a main-stream call.
/// Pass the full `replay_build` string. Check function checksum 29324730 and
/// the `/Script/ShooterGame.CellularPatch:NetMulticastUpdateNodeGrid`
/// declarations before calling. Node coordinates do not imply world spacing.
pub fn decode(params: &[Parameter<'_>], branch: &str, route: Route) -> Result<Grid, Error> {
    let v = version(branch, route)?;
    let [
        x0,
        y0,
        x1,
        y1,
        low,
        high,
        distance,
        middle @ ..,
        valid,
        stride,
    ] = params
    else {
        return Err(Error::Parameter);
    };
    check(*valid, 87046630, 1)?;
    let mut grid = Grid {
        min: [
            i32::from_le_bytes(word(*x0, 2015810256)?),
            i32::from_le_bytes(word(*y0, 2039689165)?),
        ],
        max: [
            i32::from_le_bytes(word(*x1, 1675081106)?),
            i32::from_le_bytes(word(*y1, 1650608271)?),
        ],
        lowest_node: f32::from_le_bytes(word(*low, 640684540)?),
        highest_node: f32::from_le_bytes(word(*high, 2293516150)?),
        max_distance: f32::from_le_bytes(word(*distance, 934544349)?),
        line_size: i32::from_le_bytes(word(*stride, 1192550726)?),
        patch_is_valid: valid.raw_bits[0] != 0,
        nodes: None,
    };
    let area = grid.area()?;
    match (grid.patch_is_valid, middle) {
        (true, [p]) => {
            // One count and a root terminator, then 260 bits per node.
            // Capacity and indices from 128 each require one extra byte.
            let extra = area.saturating_sub(127) + u32::from(area >= 128);
            check(*p, 303536822, 16 + 260 * area + 8 * extra)?;
            grid.nodes = Some(grid.read_nodes(*p, route, area)?);
        }
        (false, [])
            if route == Route::Thorne
                && matches!(v, "11.09" | "13.01" | "13.05")
                && area == 1
                && grid.lowest_node == f32::MAX
                && grid.highest_node == -f32::MAX
                && grid.max_distance == 0.0 => {}
        _ => return Err(Error::Summary),
    }
    Ok(grid)
}
