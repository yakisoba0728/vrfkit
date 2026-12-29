//! Measured wire profiles. A profile admits candidates only. Consumers still
//! check the complete live group, slot count, owner and transmitted payload.
//! Grouped calls use [crate::Catalog::functions] and the reflection tables.

mod codes;
mod facts;
mod select;
use crate::{BuildId, BuildMask, Catalog, DeclarationKey, DeclarationKind, Scope};
pub use codes::Codes;
pub use facts::{Group, MAGE, Route};

/// Additional evidence beyond populated declarations. A hole is a reserved
/// handle that must remain empty in this release's live group.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GroupRule {
    pub path: &'static str,
    pub slots: Option<u32>,
    pub holes: &'static [u32],
}

impl GroupRule {
    pub fn matches(self, slots: Option<u32>, mut populated: impl FnMut(u32) -> bool) -> bool {
        slots.is_some_and(|n| {
            self.slots.is_none_or(|size| size == n)
                && self.holes.iter().all(|&h| h < n && !populated(h))
        })
    }
}

/// One live declaration within a route. Alternative zero is shared. Other
/// numbers separate mutually exclusive receiver or layout choices. All
/// requirements for a given choice must match the same packet schema.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Requirement {
    pub alternative: u8,
    pub group: Group,
    pub name: &'static str,
    pub handle: u32,
    pub crc: u32,
    pub kind: DeclarationKind,
    /// C++ type and direct checksum for a generated name ending in '*'.
    pub spelling: Option<(&'static str, u32)>,
}

impl Requirement {
    /// Resolve a receiver family without turning it into a wildcard key.
    pub fn key_for(self, group: &str) -> Option<DeclarationKey<'_>> {
        (self.spelling.is_none() && self.group.matches(group)).then_some(())?;
        DeclarationKey::new(group, self.name, self.handle, self.crc, self.kind)
    }

    pub fn matches(self, key: DeclarationKey<'_>) -> bool {
        self.crc == key.crc()
            && self.handle == key.handle()
            && self.kind == key.kind()
            && self.group.matches(key.group())
            && match self.spelling {
                None => self.name == key.name(),
                Some((ty, crc)) => self.name.strip_suffix('*').is_some_and(|prefix| {
                    crate::generated_name(key.name(), prefix)
                        && crate::property_checksum(key.name(), ty, 0) == Some(crc)
                }),
            }
    }
}

/// A materialized branch/stream decision. Watch declarations are conditional,
/// e.g. arguments checked only when the RPC actually transmits them.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Admission {
    pub enabled: bool,
    pub profile: &'static str,
    pub groups: &'static [GroupRule],
    pub required: &'static [Requirement],
    pub watch: &'static [Requirement],
}

impl Route {
    pub const fn coverage(self) -> BuildMask {
        COVERAGE[self as usize]
    }

    pub fn admission(self, build: BuildId, scope: Scope) -> &'static Admission {
        let offset = build.index() * 2 + usize::from(scope == Scope::Checkpoint);
        &PROFILES[usize::from(PLANS[self as usize][offset])]
    }
}

impl Catalog {
    pub fn route(self, route: Route) -> &'static Admission {
        route.admission(self.build, self.scope)
    }
}

include!(concat!(env!("OUT_DIR"), "/routes.rs"));
