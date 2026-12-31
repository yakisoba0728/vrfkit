#![forbid(unsafe_code)]

use crate::Route;
use std::fmt;

/// Set of companions to collect. Requesting a complete call and a specific
/// argument gives priority to the argument, so each row has a single owner.
#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Routes(u64);

// Reserve the top bit for the grouped-call policy. Route discriminants
// are contiguous in the static data catalog.
const GROUPED: u64 = 1 << 63;
const _: () = assert!(Route::ALL.len() < 64);

impl Routes {
    pub const NONE: Self = Self(0);
    pub const ALL: Self = Self::only(Route::ALL);

    /// The main match summary needs two array parents and no other companions.
    pub const GAMEPLAY: Self = Self::only(&[Route::TrackedRewards, Route::RoundResults]);

    pub const ARMOR: Self = Self::only(&[
        Route::ArmorClearOwner,
        Route::ArmorSetOwner,
        Route::ArmorSetLife,
    ]);

    /// The viewer combines ability, score, blind, firing, life and armor evidence.
    pub const VIEW: Self = Self::only(&[
        Route::DamageBase,
        Route::DamagePoint,
        Route::Heal,
        Route::OverhealDecay,
        Route::SectionLifeChange,
        Route::MultiContents,
        Route::ActiveBlinds,
        Route::LocationPlay,
        Route::ResetForRespawn,
        Route::Resurrect,
        Route::RoundResults,
    ])
    .union(Self::ARMOR);

    #[must_use]
    pub const fn only(routes: &[Route]) -> Self {
        let mut set = 0;
        let mut i = routes.len();
        while i > 0 {
            i -= 1;
            set |= 1 << (routes[i] as u8);
        }
        Self(set)
    }

    #[must_use]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    #[must_use]
    pub const fn all() -> Self {
        Self::ALL
    }

    /// Include supported complete calls with individually routed arguments.
    #[must_use]
    pub const fn grouped_rpcs() -> Self {
        Self(GROUPED | 1 << (Route::DeclaredRpc as u8))
    }

    pub const fn groups_rpc_arguments(self) -> bool {
        self.0 & GROUPED != 0
    }

    pub const fn contains(self, route: Route) -> bool {
        self.0 & (1 << route as u8) != 0
    }

    pub const fn len(self) -> usize {
        (self.0 & !GROUPED).count_ones() as usize
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub fn iter(self) -> impl DoubleEndedIterator<Item = Route> {
        Route::all().filter(move |&r| self.contains(r))
    }
}

impl fmt::Debug for Routes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.groups_rpc_arguments() {
            f.write_str("grouped_rpcs ")?;
        }
        f.debug_set().entries(self.iter()).finish()
    }
}

impl FromIterator<Route> for Routes {
    fn from_iter<T: IntoIterator<Item = Route>>(items: T) -> Self {
        items
            .into_iter()
            .fold(Self::NONE, |routes, r| routes.union(Self::only(&[r])))
    }
}
