//! Complete `LifeChangeEvents` windows inside temporary-death broadcasts.
//!
//! These two game-state functions put the four section members two slots
//! later than the damage component does. The victim remains flagged alive,
//! even when the final health result is zero. A second, independent
//! notification carries the same changes at the damage component's slots.
//! See the life report for declaration, player and registry checks.

use crate::wire;
use vrf_bitio::{BitError, BitReader};

#[cfg(test)]
mod tests;

/// The functions have separate checksums and scopes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    /// `MulticastReceivePlayerTemporaryDeathEvent_Base` with damage.
    Base,
    /// `MulticastReceivePlayerTemporaryDeathEvent_Point`.
    Point,
}

/// One changed section, in wire order. Look up its name in the registry.
/// The first two entries can swap places when there are three.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Change {
    /// `ChangedComponent` references a section, not the victim.
    pub component_net_guid: u32,
    /// `LifeResult` can be 100 after a negative delta.
    pub life_result: f32,
    /// `DeltaLife` is the signed value in the array.
    pub delta_life: f32,
    /// `bAliveAfterChange`, required to be true on these routes.
    pub alive_after_change: bool,
}

/// Reject the entire window on failure.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error(transparent)]
    Bits(#[from] BitError),
    #[error("unmeasured temporary-death branch or route")]
    Scope,
    #[error("invalid temporary-death length, padding or residual bits")]
    Window,
    #[error("unexpected temporary-death array framing")]
    Layout,
    #[error("invalid temporary-death section reference or change")]
    Value,
}

fn layout(build: &str, route: Route) -> Result<(u8, bool), Error> {
    let v = build
        .strip_prefix("++Ares-Core+release-")
        .ok_or(Error::Scope)?;
    match (route, v) {
        (Route::Base, "13.01" | "13.04" | "13.05") => Ok((11, false)),
        (Route::Base, "13.11") => Ok((12, false)),
        (Route::Point, "11.11" | "13.01" | "13.02" | "13.04" | "13.05") => Ok((11, true)),
        (
            Route::Point,
            "11.10" | "12.00" | "12.01" | "12.02" | "12.03" | "12.04" | "12.05" | "12.07" | "12.08"
            | "12.09" | "13.06" | "13.08",
        ) => Ok((11, false)),
        (Route::Point, "13.10" | "13.11" | "china-13.11") => Ok((12, false)),
        _ => Err(Error::Scope),
    }
}

// Every header, including the width of a packed reference, has one group.
fn expect(r: &mut BitReader<'_>, expected: u8) -> Result<(), Error> {
    wire::expect_small(r, expected, Error::Layout)
}

fn reference(r: &mut BitReader<'_>) -> Result<u32, Error> {
    let width = match r.read_u8()? {
        32 => 16,
        48 => 24,
        _ => return Err(Error::Layout),
    };
    let guid = wire::exact_packed(r.sub_reader(width)?, Error::Value)?;
    if guid & 1 != 0 {
        return Err(Error::Value);
    }
    Ok(guid)
}

fn number(r: &mut BitReader<'_>, handle: u8) -> Result<f32, Error> {
    expect(r, handle + 1)?;
    expect(r, 32)?;
    let value = r.read_f32()?;
    if !value.is_finite() {
        return Err(Error::Value);
    }
    Ok(value)
}

/// Read one *present* temporary-death array. Supply the full replay branch
/// and verify the containing RPC and its parameter declarations separately.
/// A Base call with no attacker has no array. Keep that case distinct from
/// an invalid or empty array. Preserve the original bits on all paths.
pub fn decode(raw: &[u8], bit_count: u32, build: &str, route: Route) -> Result<Vec<Change>, Error> {
    let (parent, allow_two) = layout(build, route)?;
    let min = if allow_two { 2 } else { 3 };
    wire::small_array(
        raw,
        bit_count,
        min..=3,
        Error::Layout,
        Error::Window,
        |r, changes, last| {
            expect(r, parent + 2)?;
            let component_net_guid = reference(r)?;
            let life_result = number(r, parent + 2)?;
            let delta_life = number(r, parent + 3)?;
            expect(r, parent + 5)?;
            expect(r, 1)?;
            let alive_after_change = r.read_bit()?;
            expect(r, 0)?;
            if life_result < 0.
                || delta_life > 0.
                || !alive_after_change
                || (last && (delta_life >= 0. || !matches!(life_result, 0. | 100.)))
                || changes
                    .iter()
                    .any(|s: &Change| s.component_net_guid == component_net_guid)
            {
                return Err(Error::Value);
            }
            Ok(Change {
                component_net_guid,
                life_result,
                delta_life,
                alive_after_change,
            })
        },
    )
}
