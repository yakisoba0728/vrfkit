//! Complete `LifeChangeEvents` in temporary-death and downed broadcasts.
//!
//! Their section members sit two slots later than the matching damage
//! updates. Alive flags remain true even on zero life results. The second
//! notification must not be counted as independent damage.

use crate::wire;
use vrf_bitio::{BitError, BitReader};

#[cfg(test)]
mod tests;

/// The Base and Point variants have separate checksums and scopes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    /// `MulticastReceivePlayerTemporaryDeathEvent_Base` with damage.
    Base,
    /// `MulticastReceivePlayerTemporaryDeathEvent_Point`.
    Point,
}

/// One transmitted section of the broadcast.
pub use crate::life_changes::Change;

/// Reject the entire window on failure.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error(transparent)]
    Bits(#[from] BitError),
    #[error("unmeasured life notification branch or route")]
    Scope,
    #[error("invalid life notification length, padding or residual bits")]
    Window,
    #[error("unexpected life notification array framing")]
    Layout,
    #[error("invalid life notification section reference or change")]
    Value,
}

/// The measured parameter position, number of sections and life constraints.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    parent: u8,
    allow_two: bool,
    downed: bool,
}

impl Layout {
    /// Game-state temporary-death notification.
    #[must_use]
    pub fn for_branch(build: &str, route: Route) -> Option<Self> {
        let v = wire::measured_version(build)?;
        let (parent, allow_two) = match (route, v) {
            (Route::Base, "13.01" | "13.04" | "13.05") => (11, false),
            (Route::Base, "13.11") => (12, false),
            (Route::Point, "11.11" | "13.01" | "13.02" | "13.04" | "13.05") => (11, true),
            (
                Route::Point,
                "11.10" | "12.00" | "12.01" | "12.02" | "12.03" | "12.04" | "12.05" | "12.07"
                | "12.08" | "12.09" | "13.06" | "13.08",
            ) => (11, false),
            (Route::Point, "13.11") => (12, true),
            (Route::Point, "13.10" | "china-13.11") => (12, false),
            _ => return None,
        };
        Some(Self {
            parent,
            allow_two,
            downed: false,
        })
    }

    /// LifeStateEventsComponent downed notification.
    #[must_use]
    pub fn downed_for_branch(build: &str, route: Route) -> Option<Self> {
        let (parent, allow_two) = match (route, wire::measured_version(build)?) {
            (Route::Base, "13.02") | (Route::Point, "13.04") => (11, false),
            (Route::Point, "13.02" | "13.05" | "13.06") => (11, true),
            (Route::Point, "13.10") => (12, true),
            (Route::Point, "13.11") => (12, false),
            _ => return None,
        };
        Some(Self {
            parent,
            allow_two,
            downed: true,
        })
    }

    /// Zero-based handle within the function's parameter group.
    #[must_use]
    pub const fn parent(self) -> u8 {
        self.parent
    }

    /// Member names and handles for live declaration checks.
    #[cfg(feature = "array")]
    #[must_use]
    pub fn schema(self) -> &'static crate::ArrayFieldSchema {
        if self.parent == 11 {
            &crate::array::TEMPORARY
        } else {
            &crate::LIFE_CHANGE_TEMPORARY_DEATH_POINT_SCHEMA_1310
        }
    }

    /// Decode only a present, complete parameter. The caller verifies the
    /// source object, function and declarations.
    pub fn decode(self, raw: &[u8], bit_count: u32) -> Result<Vec<Change>, Error> {
        let Self {
            parent,
            allow_two,
            downed,
        } = self;
        let min = if allow_two { 2 } else { 3 };
        wire::small_array(
            raw,
            bit_count,
            min..=3,
            Error::Layout,
            Error::Window,
            |r, changes, last| {
                let change = crate::life_changes::read_change(
                    r,
                    parent,
                    reference,
                    Error::Layout,
                    Error::Value,
                )?;
                let Change {
                    component_net_guid,
                    life_result,
                    delta_life,
                    alive_after_change,
                } = change;
                if life_result < 0.
                    || (downed && life_result != 0.)
                    || delta_life > 0.
                    || !alive_after_change
                    || (last && (delta_life >= 0. || !matches!(life_result, 0. | 100.)))
                    || changes
                        .iter()
                        .any(|s: &Change| s.component_net_guid == component_net_guid)
                {
                    return Err(Error::Value);
                }
                Ok(change)
            },
        )
    }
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

/// Read one *present* temporary-death array. Supply the full replay branch
/// and verify the containing RPC and its parameter declarations separately.
/// A Base call with no attacker has no array. Keep that case distinct from
/// an invalid or empty array. Preserve the original bits on all paths.
pub fn decode(raw: &[u8], bit_count: u32, build: &str, route: Route) -> Result<Vec<Change>, Error> {
    Layout::for_branch(build, route)
        .ok_or(Error::Scope)?
        .decode(raw, bit_count)
}
