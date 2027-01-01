//! The measured build columns. Some regional branches reuse a measured column.

#[path = "versions/effects.rs"]
mod effects;
#[path = "versions/layouts.rs"]
mod layouts;
pub use effects::{EffectLayout, EffectSource, GameplayEffectSource, LocationSupport};
pub use layouts::{
    AssistFields, AssistLayout, InputLayout, ModifierLayout, RevealLayout, RoundLayout,
    SelectionLayout,
};
pub(crate) const CHARACTERS: BuildMask = BuildMask::parse("BBBBBBBBBBBBBBBB---BBBBBBBBBB").unwrap();

macro_rules! releases {
    ($($version:literal),+ $(,)?) => {
        /// Short labels in the order used by every coverage column.
        pub const VERSIONS: [&str; 29] = [$($version),+];
        /// Complete, case-sensitive branch strings in the same order.
        pub const BUILDS: [&str; VERSIONS.len()] = [$(concat!("++Ares-Core+release-", $version)),+];
    };
}

releases!(
    "11.06",
    "11.07",
    "11.08",
    "11.09",
    "11.10",
    "11.11",
    "12.00",
    "12.01",
    "12.02",
    "12.03",
    "12.04",
    "12.05",
    "12.06",
    "12.07",
    "12.08",
    "12.09",
    "12.10",
    "12.11",
    "13.00",
    "13.01",
    "13.02",
    "13.04",
    "13.05",
    "13.06",
    "13.08",
    "13.09",
    "13.10",
    "13.11",
    "china-13.11",
);

/// A validated column. Unknown branches have no fallback.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
#[repr(transparent)]
pub struct BuildId(u8);

impl BuildId {
    /// All measured builds in column order.
    pub const ALL: [Self; BUILDS.len()] = {
        let mut ids = [Self(0); BUILDS.len()];
        let mut i = 0;
        while i < ids.len() {
            ids[i] = Self(i as u8);
            i += 1;
        }
        ids
    };

    pub const fn from_index(index: usize) -> Option<Self> {
        if index < BUILDS.len() {
            Some(Self(index as u8))
        } else {
            None
        }
    }

    /// Select the catalog column for an exact replay branch. The six early
    /// China releases share layouts with their global counterparts. Keep the
    /// original branch for payload transforms and replay provenance.
    pub fn for_branch(branch: &str) -> Option<Self> {
        Self::resolve(branch).map(|(build, _)| build)
    }

    /// Return only registered branch names, retaining regional qualifiers
    /// even when the catalog column is shared. Safe for redacted provenance.
    pub fn known_branch(branch: &str) -> Option<&'static str> {
        Self::resolve(branch).map(|(_, name)| name)
    }

    /// Additional exact branches that share a global catalog column.
    /// Their order follows the measured builds in the payload registry.
    pub const SHARED_BRANCHES: [&'static str; 6] = [
        "++Ares-Core+release-china-13.02",
        "++Ares-Core+release-china-13.04",
        "++Ares-Core+release-china-13.05",
        "++Ares-Core+release-china-13.08",
        "++Ares-Core+release-china-13.09",
        "++Ares-Core+release-china-13.10",
    ];

    fn resolve(branch: &str) -> Option<(Self, &'static str)> {
        if let Ok(i) = BUILDS.binary_search(&branch) {
            return Some((Self(i as u8), BUILDS[i]));
        }
        let name = Self::SHARED_BRANCHES
            .into_iter()
            .find(|&name| name == branch)?;
        let (_, version) = name.rsplit_once('-')?;
        Some((Self::for_version(version)?, name))
    }

    /// Select by a short table label, for tools that already have a validated version.
    pub fn for_version(version: &str) -> Option<Self> {
        VERSIONS.binary_search(&version).ok().map(|i| Self(i as u8))
    }

    pub const fn index(self) -> usize {
        self.0 as usize
    }

    pub const fn branch(self) -> &'static str {
        BUILDS[self.index()]
    }

    pub const fn version(self) -> &'static str {
        VERSIONS[self.index()]
    }
}

/// Return the version label only when the entire branch is known.
pub fn measured_version(branch: &str) -> Option<&'static str> {
    BuildId::for_branch(branch).map(BuildId::version)
}

pub const MAIN: u8 = 1;
pub const CHECKPOINT: u8 = 2;
pub const BOTH: u8 = MAIN | CHECKPOINT;

/// Independent packet streams. Checkpoint evidence cannot enable a main-stream rule.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
#[repr(u8)]
pub enum Scope {
    Main = MAIN,
    Checkpoint = CHECKPOINT,
}

impl Scope {
    pub const ALL: [Self; 2] = [Self::Main, Self::Checkpoint];
}

/// Two bits for each build, starting at the least significant bit.
/// An empty mask is useful for unobserved client assets.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
#[repr(transparent)]
pub struct BuildMask(u64);

impl BuildMask {
    pub const EMPTY: Self = Self(0);
    pub const ALL: Self = Self((1 << (2 * BUILDS.len())) - 1);

    pub const fn from_bits(bits: u64) -> Option<Self> {
        if bits & !Self::ALL.0 == 0 {
            Some(Self(bits))
        } else {
            None
        }
    }

    pub const fn bits(self) -> u64 {
        self.0
    }

    pub const fn streams(self, build: BuildId) -> u8 {
        (self.0 >> (2 * build.index())) as u8 & BOTH
    }

    pub const fn contains(self, build: BuildId, scope: Scope) -> bool {
        self.streams(build) & (scope as u8) != 0
    }

    /// Parse exactly one of M, C, B or - per build, including the regional column.
    pub const fn parse(columns: &str) -> Option<Self> {
        if columns.len() != BUILDS.len() {
            return None;
        }
        let mut i = 0;
        let mut bits = 0;
        while i < columns.len() {
            let streams = match columns.as_bytes()[i] {
                b'M' => MAIN,
                b'C' => CHECKPOINT,
                b'B' => BOTH,
                b'-' => 0,
                _ => return None,
            };
            bits |= (streams as u64) << (2 * i);
            i += 1;
        }
        Some(Self(bits))
    }
}
