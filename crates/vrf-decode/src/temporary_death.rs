#![forbid(unsafe_code)]

//! The declaration catalog supplies both the life array parent and the
//! measured number of sections for each downed or temporary death event.

pub use crate::life_changes::Change;
use crate::{BuildId, Scope, life_changes, strict};
use vrf_base::Fault;
use vrf_data::{DeclarationKind, Route as R};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Route {
    Base,
    Point,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Layout {
    parent: u8,
    min: u8,
    downed: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Bits(#[from] Fault),
    #[error("unmeasured life notification branch or route")]
    Scope,
    #[error("invalid life notification length, padding or residual bits")]
    Window,
    #[error("unexpected life notification array framing")]
    Layout,
    #[error("invalid life notification section reference or change")]
    Value,
}

impl Layout {
    pub fn for_branch(build: &str, route: Route) -> Option<Self> {
        Self::lookup(
            build,
            match route {
                Route::Base => R::TemporaryDeathBase,
                Route::Point => R::TemporaryDeathPoint,
            },
        )
    }

    pub fn downed_for_branch(build: &str, route: Route) -> Option<Self> {
        Self::lookup(
            build,
            match route {
                Route::Base => R::DownedBase,
                Route::Point => R::DownedPoint,
            },
        )
    }

    pub(crate) fn lookup(build: &str, route: R) -> Option<Self> {
        let plan = route.admission(BuildId::for_branch(build)?, Scope::Main);
        let min = match plan.profile {
            "two_or_three" => 2,
            "three" => 3,
            _ => return None,
        };
        let entry = plan
            .required
            .iter()
            .find(|d| d.kind == DeclarationKind::Parameter && d.name == "LifeChangeEvents")?;
        Some(Self {
            parent: entry.handle as u8,
            min,
            downed: matches!(route, R::DownedBase | R::DownedPoint),
        })
    }

    pub const fn parent(self) -> u8 {
        self.parent
    }
    pub fn schema(self) -> &'static crate::ArrayFieldSchema {
        crate::life_change_schema(self.parent.into()).expect("measured section parent")
    }

    pub fn decode(self, raw: &[u8], bits: u32) -> Result<Vec<Change>, Error> {
        let r = strict::window(raw, bits, Error::Window)?;
        strict::array(
            r,
            self.min..=3,
            Error::Layout,
            Error::Window,
            |r, prior: &[Change], last| {
                let item =
                    life_changes::read_change(r, self.parent, true, Error::Layout, Error::Value)?;
                let repeated = prior
                    .iter()
                    .any(|p| p.component_net_guid == item.component_net_guid);
                let final_ok = item.delta_life < 0. && matches!(item.life_result, 0. | 100.);
                if repeated
                    || !item.alive_after_change
                    || item.life_result < 0.
                    || item.delta_life > 0.
                    || (self.downed && item.life_result != 0.)
                    || (last && !final_ok)
                {
                    return Err(Error::Value);
                }
                Ok(item)
            },
        )
    }
}

pub fn decode(raw: &[u8], bits: u32, build: &str, route: Route) -> Result<Vec<Change>, Error> {
    Layout::for_branch(build, route)
        .ok_or(Error::Scope)?
        .decode(raw, bits)
}
