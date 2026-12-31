#![forbid(unsafe_code)]
//! Measured build, class and reflection data. The build script makes all indexes.
//! Lookups need no heap allocation, filesystem access or catalog initialization pass.

pub mod aliases;
pub mod arrays;
mod checksum;
pub mod client;
pub mod enums;
mod field;
mod key;
pub mod overlay;
mod pool;
pub mod reflection;
pub mod routes;
mod versions;

pub use checksum::{enum_checksum, generated_name, indexed_property_checksum, property_checksum};
pub use field::{FIELD_TYPES, FieldType, RotatorQuantization, VectorQuantization};
pub use key::{DeclarationKey, DeclarationKind};
pub use reflection::Catalog;
pub use routes::Route;
pub use versions::{
    AssistFields, AssistLayout, BOTH, BUILDS, BuildId, BuildMask, CHECKPOINT, EffectLayout,
    EffectSource, GameplayEffectSource, InputLayout, LocationSupport, MAIN, ModifierLayout,
    RevealLayout, RoundLayout, Scope, SelectionLayout, VERSIONS, measured_version,
};

/// Exact public top-level map packages. Never publish an input-derived URL
/// or a package with a path suffix or session query.
pub const LEVEL_PACKAGES: &[&str] = &[
    "/Game/Maps/Ascent/Ascent",
    "/Game/Maps/Bonsai/Bonsai",
    "/Game/Maps/Canyon/Canyon",
    "/Game/Maps/Duality/Duality",
    "/Game/Maps/Foxtrot/Foxtrot",
    "/Game/Maps/Infinity/Infinity",
    "/Game/Maps/Jam/Jam",
    "/Game/Maps/Juliett/Juliett",
    "/Game/Maps/Pitt/Pitt",
    "/Game/Maps/Plummet/Plummet",
    "/Game/Maps/Port/Port",
    "/Game/Maps/Rook/Rook",
    "/Game/Maps/Triad/Triad",
];

/// Provenance for a runtime table, including its exact input for contract export.
#[derive(Clone, Copy)]
pub struct Table {
    pub path: &'static str,
    pub sha256: &'static str,
    pub header: &'static [&'static str],
    pub row_count: usize,
    pub source: &'static str,
}

impl Table {
    /// Data rows in source order. Leading and trailing spaces are significant.
    pub fn rows(self) -> impl Iterator<Item = std::str::Split<'static, char>> {
        self.source
            .lines()
            .filter(|s| !s.starts_with('#'))
            .map(|s| s.split('\t'))
    }
}

include!(concat!(env!("OUT_DIR"), "/metadata.rs"));
