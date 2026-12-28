//! Map replicated properties to field types with a lazy hash index.
//! Use [`resolve_overlay`] once per declaration and [`apply_overlay_resolved`] per value.

mod index;
mod stats;

use std::sync::OnceLock;

use crate::decode::{DecodeError, DecodedValue, FieldType, decode_field, validate_field_reader};
use index::{OverlayIndex, handle_hash, handle_hash_from_group, name_hash, name_hash_from_group};
use vrf_bitio::BitReader;

pub use index::{GroupHashState, group_hash_state};
pub use stats::{
    DecodeErrorKind, MAX_OVERLAY_ERROR_BUCKETS, OverlayErrorReport, OverlayErrorRow, OverlayStats,
};

/// An entry in the table sorted by `(group_path, field_name)`.
#[derive(Debug, Clone, Copy)]
pub struct OverlayEntry {
    pub group_path: &'static str,
    pub field_name: &'static str,
    pub field_type: FieldType,
}

/// An explicit property handle whose name indexes [`OverlayEntry`].
#[derive(Debug, Clone, Copy)]
pub struct OverlayHandleEntry {
    pub group_path: &'static str,
    pub handle: u32,
    pub field_name: &'static str,
}

/// Static overlay entries indexed on first lookup.
#[derive(Debug, Clone)]
pub struct OverlayTable {
    entries: &'static [OverlayEntry],
    handle_entries: &'static [OverlayHandleEntry],
    index: OnceLock<OverlayIndex>,
}

impl OverlayTable {
    /// Create a table from a static slice.
    #[must_use]
    pub const fn new(entries: &'static [OverlayEntry]) -> Self {
        Self::with_handles(entries, &[])
    }

    /// Create a table with explicit-handle fallback metadata.
    #[must_use]
    pub const fn with_handles(
        entries: &'static [OverlayEntry],
        handle_entries: &'static [OverlayHandleEntry],
    ) -> Self {
        Self {
            entries,
            handle_entries,
            index: OnceLock::new(),
        }
    }

    #[inline]
    fn index(&self) -> &OverlayIndex {
        self.index
            .get_or_init(|| OverlayIndex::build(self.entries, self.handle_entries))
    }

    /// Look up the field type for a `(group_path, field_name)` pair.
    #[must_use]
    pub fn lookup(&self, group_path: &str, field_name: &str) -> Option<FieldType> {
        self.lookup_hashed(name_hash(group_path, field_name), group_path, field_name)
    }

    /// Compare names before paths, which often have long common prefixes.
    #[inline]
    fn lookup_hashed(&self, hash: u64, group_path: &str, field_name: &str) -> Option<FieldType> {
        let e = self.entries;
        let hit = |i: usize| e[i].field_name == field_name && e[i].group_path == group_path;
        let i = self.index().by_name.find(hash, hit)?;
        Some(e[i].field_type)
    }

    #[cfg(test)]
    pub(crate) fn lookup_b_prefixed(
        &self,
        group_path: &str,
        field_name: &str,
    ) -> Option<FieldType> {
        self.lookup_b_prefixed_hashed(name_hash(group_path, field_name), group_path, field_name)
    }

    #[inline]
    fn lookup_b_prefixed_hashed(
        &self,
        hash: u64,
        group_path: &str,
        field_name: &str,
    ) -> Option<FieldType> {
        let e = self.entries;
        let hit = |i: usize| {
            e[i].field_name.strip_prefix('b') == Some(field_name) && e[i].group_path == group_path
        };
        let i = self.index().by_stripped_name.find(hash, hit)?;
        Some(e[i].field_type)
    }

    /// Look up the descriptor field name for an explicit property handle.
    #[must_use]
    pub fn lookup_handle(&self, group_path: &str, handle: u32) -> Option<&'static str> {
        self.lookup_handle_hashed(handle_hash(group_path, handle), group_path, handle)
    }

    #[inline]
    fn lookup_handle_hashed(
        &self,
        hash: u64,
        group_path: &str,
        handle: u32,
    ) -> Option<&'static str> {
        let e = self.handle_entries;
        let hit = |i: usize| e[i].handle == handle && e[i].group_path == group_path;
        let i = self.index().by_handle.find(hash, hit)?;
        Some(e[i].field_name)
    }

    /// Number of entries.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the table is empty.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Reference lookup over strictly sorted entries.
    #[cfg(test)]
    pub(crate) fn lookup_by_binary_search(
        &self,
        group_path: &str,
        field_name: &str,
    ) -> Option<FieldType> {
        let idx = self
            .entries
            .binary_search_by(|entry| {
                entry
                    .group_path
                    .cmp(group_path)
                    .then_with(|| entry.field_name.cmp(field_name))
            })
            .ok()?;
        Some(self.entries[idx].field_type)
    }

    #[cfg(test)]
    pub(crate) fn lookup_handle_by_binary_search(
        &self,
        group_path: &str,
        handle: u32,
    ) -> Option<&'static str> {
        let idx = self
            .handle_entries
            .binary_search_by(|entry| {
                entry
                    .group_path
                    .cmp(group_path)
                    .then_with(|| entry.handle.cmp(&handle))
            })
            .ok()?;
        Some(self.handle_entries[idx].field_name)
    }

    #[cfg(test)]
    pub(crate) fn lookup_b_prefixed_by_binary_search(
        &self,
        group_path: &str,
        field_name: &str,
    ) -> Option<FieldType> {
        self.lookup_by_binary_search(group_path, &format!("b{field_name}"))
    }
}

/// Result of applying the overlay to a single field. The default is the
/// all-null row used when a decode was attempted but failed.
#[derive(Default)]
pub struct OverlayResult {
    pub value_i64: Option<i64>,
    pub value_f64: Option<f64>,
    pub value_bool: Option<bool>,
    pub value_str: Option<String>,
}

impl OverlayResult {
    fn from_decoded(value: DecodedValue) -> Self {
        let (value_i64, value_f64, value_bool, value_str) = value.into_columns();
        Self {
            value_i64,
            value_f64,
            value_bool,
            value_str,
        }
    }

    /// The `(value_i64, value_f64, value_bool, value_str)` columns.
    #[must_use]
    pub fn into_columns(self) -> (Option<i64>, Option<f64>, Option<bool>, Option<String>) {
        (
            self.value_i64,
            self.value_f64,
            self.value_bool,
            self.value_str,
        )
    }
}

/// Resolve a property or array member with the same precedence as [`resolve_overlay`].
/// A checksum can supply a type only after direct and aliased table lookups miss.
#[must_use]
pub fn resolve_field_type_with_checksum(
    table: &OverlayTable,
    group_path: &str,
    field_name: Option<&str>,
    handle: Option<u32>,
    checksum: Option<u32>,
) -> Option<FieldType> {
    resolve_field_type_with_checksum_hashed(
        table,
        group_path,
        group_hash_state(group_path),
        field_name,
        handle,
        checksum,
    )
}

/// [`resolve_field_type_with_checksum`] with the [`group_hash_state`] of the exact path.
/// The caller supplies this state unchecked. Use [`resolve_overlay`] to tally conflicts.
#[must_use]
pub fn resolve_field_type_with_checksum_hashed(
    table: &OverlayTable,
    group_path: &str,
    group_state: GroupHashState,
    field_name: Option<&str>,
    handle: Option<u32>,
    checksum: Option<u32>,
) -> Option<FieldType> {
    let mut refused = false;
    resolve_entry(
        table,
        group_path,
        group_state,
        field_name,
        handle,
        checksum,
        &mut refused,
    )
    .map(|(field_type, _)| field_type)
}

/// Swiftplay uses the corresponding Bomb class layout. ClassNetCache and RPC paths
/// have separate declarations, so aliases match only these exact paths.
const GROUP_ALIASES: &[(&str, &str)] = &[
    (
        "/Game/GameModes/_Development/Swiftplay_EndOfRoundCredits\
/Swiftplay_EoRCredits_GameState.Swiftplay_EoRCredits_GameState_C",
        "/Game/GameModes/Bomb/BombGameState.BombGameState_C",
    ),
    (
        "/Game/GameModes/_Development/Swiftplay_EndOfRoundCredits\
/Swiftplay_EoRCredits_PlayerState.Swiftplay_EoRCredits_PlayerState_C",
        "/Game/GameModes/Bomb/BombPlayerState.BombPlayerState_C",
    ),
];

#[must_use]
fn alias_group(group_path: &str) -> Option<&'static str> {
    GROUP_ALIASES
        .iter()
        .find(|(from, _)| *from == group_path)
        .map(|(_, to)| *to)
}

/// Return the class used for overlay and struct lookup, preserving unaliased paths.
#[must_use]
pub fn canonical_group(group_path: &str) -> &str {
    alias_group(group_path).unwrap_or(group_path)
}

/// Inherited NetGUID properties used only when class-specific lookups miss.
const ENGINE_OBJECT_REFS: [&str; 4] = ["Owner", "Instigator", "AttachParent", "Controller"];

/// Type shared by every known donor of this compatible checksum.
/// Unknown or conflicting checksums have no entry.
#[must_use]
pub fn lookup_checksum(checksum: u32) -> Option<FieldType> {
    let index = crate::checksum_table::CHECKSUM_TYPES
        .binary_search_by_key(&checksum, |(key, _)| *key)
        .ok()?;
    Some(crate::checksum_table::CHECKSUM_TYPES[index].1)
}

/// Probe the group, its alias, exact scoped types, engine references and checksum.
fn resolve_entry(
    table: &OverlayTable,
    group_path: &str,
    group_state: GroupHashState,
    field_name: Option<&str>,
    handle: Option<u32>,
    checksum: Option<u32>,
    refused: &mut bool,
) -> Option<(FieldType, DiagnosticName)> {
    if let Some(hit) = resolve_in_group(table, group_path, group_state, field_name, handle, refused)
    {
        return Some(hit);
    }
    let aliased_hit = alias_group(group_path).and_then(|aliased| {
        resolve_in_group(
            table,
            aliased,
            group_hash_state(aliased),
            field_name,
            handle,
            refused,
        )
    });
    if let Some(hit) = aliased_hit {
        return Some(hit);
    }
    let name = field_name?;
    // Same-name properties can have different widths. Scoped types never alias.
    if let Some(checksum) = checksum {
        let scoped = &crate::scoped_types::SCOPED_TYPES;
        if let Ok(index) = scoped.binary_search_by_key(&(name, group_path, checksum), |entry| {
            (entry.0, entry.1, entry.2)
        }) {
            return Some((scoped[index].3, DiagnosticName::Wire));
        }
    }
    if ENGINE_OBJECT_REFS.contains(&name) {
        return Some((FieldType::ObjectNetGuid, DiagnosticName::Wire));
    }
    lookup_checksum(checksum?).map(|field_type| (field_type, DiagnosticName::Wire))
}

/// Probe direct and b-prefixed names before the explicit handle.
fn resolve_in_group(
    table: &OverlayTable,
    group_path: &str,
    group_state: GroupHashState,
    field_name: Option<&str>,
    handle: Option<u32>,
    refused: &mut bool,
) -> Option<(FieldType, DiagnosticName)> {
    if let Some(name) = field_name {
        let hash = name_hash_from_group(group_state, name);
        if let Some(field_type) = table
            .lookup_hashed(hash, group_path, name)
            .or_else(|| table.lookup_b_prefixed_hashed(hash, group_path, name))
        {
            return Some((field_type, DiagnosticName::Wire));
        }
    }

    let handle = handle?;
    let descriptor_name = table.lookup_handle_hashed(
        handle_hash_from_group(group_state, handle),
        group_path,
        handle,
    )?;
    // A new property can fit a stale handle's width. Only an unresolved FName
    // index may differ from the descriptor without contradicting it.
    if let Some(name) = field_name {
        if name != descriptor_name && !is_unresolved_fname_index(name) {
            *refused = true;
            return None;
        }
    }
    let field_type = table.lookup_hashed(
        name_hash_from_group(group_state, descriptor_name),
        group_path,
        descriptor_name,
    )?;
    Some((field_type, DiagnosticName::Descriptor(descriptor_name)))
}

/// Choose the name that supplied the type for diagnostics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DiagnosticName {
    Wire,
    Descriptor(&'static str),
}

/// A decision cached for the exact table, path, field name, handle and checksum.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OverlayResolution {
    entry: Option<(FieldType, DiagnosticName)>,
    refused: bool,
}

impl OverlayResolution {
    /// Whether this field will attempt a typed decode. Raw and Skip return false.
    #[must_use]
    pub fn is_typed(self) -> bool {
        self.entry
            .is_some_and(|(ty, _)| !matches!(ty, FieldType::Raw | FieldType::Skip))
    }
}

/// Resolve direct and b-prefixed names before the explicit handle. Repeat for the
/// alias on a miss, then try scoped types, inherited references and the checksum.
/// Use [`group_hash_state`] for the exact input path, even if it has an alias.
#[must_use]
pub fn resolve_overlay(
    table: &OverlayTable,
    group_path: &str,
    group_state: GroupHashState,
    field_name: Option<&str>,
    handle: u32,
    checksum: Option<u32>,
) -> OverlayResolution {
    let mut refused = false;
    let entry = resolve_entry(
        table,
        group_path,
        group_state,
        field_name,
        Some(handle),
        checksum,
        &mut refused,
    );
    OverlayResolution { entry, refused }
}

/// A bare decimal FName index supplies no declaration.
fn is_unresolved_fname_index(name: &str) -> bool {
    !name.is_empty() && name.bytes().all(|b| b.is_ascii_digit())
}

/// Decode and record a [`resolve_overlay`] decision for the same path and field.
/// An untyped, Raw or Skip field returns `None`. A failed attempt returns a row
/// with all four columns null. A successful row contains one value.
pub fn apply_overlay_resolved(
    resolution: OverlayResolution,
    group_path: &str,
    field_name: Option<&str>,
    raw_bits: Option<&[u8]>,
    bit_count: u32,
    stats: &mut OverlayStats,
) -> Option<OverlayResult> {
    // Even absent bytes represent zero for a zero-bit EnumRemainingBits.
    let data = if bit_count == 0 {
        Some(&[][..])
    } else {
        raw_bits
    };
    apply_resolved(
        resolution,
        group_path,
        field_name,
        data,
        bit_count,
        stats,
        |ft, bytes| decode_field(ft, bytes, bit_count).map(OverlayResult::from_decoded),
    )
}

/// Check a field in place, recording the same tallies and diagnostics as
/// [`apply_overlay_resolved`] after copying the next `bit_count` bits. A short
/// reader is a missing payload. Use only where no decoded value is needed.
pub fn validate_overlay_resolved(
    resolution: OverlayResolution,
    group_path: &str,
    field_name: Option<&str>,
    mut reader: BitReader<'_>,
    bit_count: u32,
    stats: &mut OverlayStats,
) {
    let data = reader.sub_reader(u64::from(bit_count)).ok();
    apply_resolved(
        resolution,
        group_path,
        field_name,
        data,
        bit_count,
        stats,
        validate_field_reader,
    );
}

fn apply_resolved<I, O: Default>(
    resolution: OverlayResolution,
    group_path: &str,
    field_name: Option<&str>,
    data: Option<I>,
    bit_count: u32,
    stats: &mut OverlayStats,
    decode: impl FnOnce(FieldType, I) -> Result<O, DecodeError>,
) -> Option<O> {
    let OverlayResolution { entry, refused } = resolution;
    let (field_type, diagnostic_name) = match entry {
        Some((field_type, DiagnosticName::Wire)) => (field_type, field_name.unwrap_or_default()),
        Some((field_type, DiagnosticName::Descriptor(name))) => (field_type, name),
        None => {
            if field_name.is_none() {
                stats.no_field_name += 1;
            } else {
                stats.not_in_table += 1;
            }
            // A conflict is also an ordinary unresolved field.
            if refused {
                stats.handle_conflicts_refused += 1;
            }
            return None;
        }
    };

    if !resolution.is_typed() {
        stats.raw_or_skip += 1;
        return None;
    }

    let data = match data {
        Some(d) if bit_count > 0 || field_type == FieldType::EnumRemainingBits => d,
        _ => {
            stats.decoded_err += 1;
            stats.error_report.record(
                group_path,
                diagnostic_name,
                field_type,
                bit_count,
                DecodeErrorKind::ZeroBits,
            );
            return Some(O::default());
        }
    };

    match decode(field_type, data) {
        Ok(value) => {
            stats.decoded_ok += 1;
            Some(value)
        }
        Err(e) => {
            stats.decoded_err += 1;
            let kind = DecodeErrorKind::from_decode_error(&e);
            stats
                .error_report
                .record(group_path, diagnostic_name, field_type, bit_count, kind);
            Some(O::default())
        }
    }
}
