#![forbid(unsafe_code)]

//! Evaluate a cached declaration decision and account for each attempted
//! field once. Name and checksum precedence belongs to the static catalog.

use crate::{DecodeError, FTextTreeError, FieldType, decode_field, validate_field_reader};
use std::{cmp::Reverse, collections::HashMap, fmt};
use vrf_base::{BitSpan, Cursor, Fault};
use vrf_data::overlay::ProjectionBase;
pub use vrf_data::overlay::{
    CHECKSUMS as CHECKSUM_TYPES, ENTRIES, HANDLES as OVERLAY_HANDLE_TABLE, Origin, OverlayEntry,
    OverlayHandleEntry, Resolution as OverlayResolution, canonical_group, lookup, lookup_checksum,
    lookup_handle, lookup_scoped, resolve as resolve_overlay,
};
use vrf_records::FieldValue;
pub use vrf_records::FieldValue as OverlayResult;
mod table;
pub use table::{
    GroupHashState, OVERLAY_TABLE, OverlayTable, group_hash_state,
    resolve_field_type_with_checksum_hashed,
};

pub fn resolve_field_type_with_checksum(
    group: &str,
    name: Option<&str>,
    handle: Option<u32>,
    crc: Option<u32>,
) -> Option<FieldType> {
    resolve_overlay(group, name, handle, crc).field_type()
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, PartialOrd, Ord)]
pub enum DecodeErrorKind {
    Eof,
    Residual,
    ZeroBits,
    Malformed,
    Rejected,
    Unclassified,
}

impl fmt::Display for DecodeErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(match self {
            Self::Eof => "EOF",
            Self::Residual => "Residual",
            Self::ZeroBits => "ZeroBits",
            Self::Malformed => "Malformed",
            Self::Rejected => "Rejected",
            Self::Unclassified => "Unclassified",
        })
    }
}

impl DecodeErrorKind {
    pub fn from_bit_error(err: &Fault) -> Self {
        use Fault::*;
        match err {
            Eof { .. } => Self::Eof,
            MalformedIntPacked { .. }
            | IntPackedOverflow { .. }
            | InvalidVectorComponent { .. }
            | InvalidLength { .. }
            | InvalidBitLength { .. }
            | InvalidString { .. } => Self::Malformed,
            InvalidSerializedIntMax { .. }
            | InvalidReadWidth { .. }
            | InvalidRotatorWidth { .. }
            | InvalidVectorScale { .. } => Self::Rejected,
            _ => Self::Unclassified,
        }
    }

    pub fn from_decode_error(err: &DecodeError) -> Self {
        use DecodeError::*;
        use FTextTreeError as Text;
        match err {
            BitIo(bit) | FTextTree(Text::BitIo(bit)) => Self::from_bit_error(bit),
            NotFullyConsumed { .. } | FTextTree(Text::TrailingBits { .. }) => Self::Residual,
            RawOrSkip => Self::ZeroBits,
            FTextTree(
                Text::InvalidArgumentCount { .. }
                | Text::InvalidEmptyForm
                | Text::InvalidBool { .. }
                | Text::StringTooLong { .. }
                | Text::MissingStringTerminator
                | Text::DepthLimit { .. }
                | Text::NodeLimit { .. },
            ) => Self::Malformed,
            _ => Self::Rejected,
        }
    }
}

pub const MAX_OVERLAY_ERROR_BUCKETS: usize = 4096;
type Key = (FieldType, u32, DecodeErrorKind);
type Buckets = HashMap<Key, u64>;
type Ranking<'a> = (Reverse<u64>, &'a str, &'a str, String, u32, DecodeErrorKind);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OverlayErrorReport {
    groups: HashMap<Box<str>, HashMap<Box<str>, Buckets>>,
    size: usize,
    overflow: u64,
    total: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OverlayErrorRow {
    pub count: u64,
    pub group_path: String,
    pub field_name: String,
    pub declared_type: String,
    pub bit_count: u32,
    pub error_kind: DecodeErrorKind,
}

impl OverlayErrorReport {
    pub fn bucket_count(&self) -> usize {
        self.size
    }
    pub fn overflow_errors(&self) -> u64 {
        self.overflow
    }
    pub fn total_errors(&self) -> u64 {
        self.total
    }

    pub fn record(
        &mut self,
        group: &str,
        name: &str,
        ty: FieldType,
        bits: u32,
        cause: DecodeErrorKind,
    ) {
        self.add(group, name, (ty, bits, cause), 1);
    }

    fn add(&mut self, group: &str, name: &str, key: Key, n: u64) {
        self.total += n;
        // Once full, a miss must not create even an empty group or field.
        if self.size == MAX_OVERLAY_ERROR_BUCKETS {
            let count = self
                .groups
                .get_mut(group)
                .and_then(|fields| fields.get_mut(name))
                .and_then(|buckets| buckets.get_mut(&key));
            *count.unwrap_or(&mut self.overflow) += n;
            return;
        }
        // New widths and causes on a known field need no fresh strings.
        let fields = match self.groups.get_mut(group) {
            Some(fields) => fields,
            None => self.groups.entry(group.into()).or_default(),
        };
        let buckets = match fields.get_mut(name) {
            Some(buckets) => buckets,
            None => fields.entry(name.into()).or_default(),
        };
        *buckets.entry(key).or_insert_with(|| {
            self.size += 1;
            0
        }) += n;
    }

    fn buckets(&self) -> impl Iterator<Item = (&str, &str, Key, u64)> {
        self.groups.iter().flat_map(|(group, fields)| {
            fields.iter().flat_map(move |(name, counts)| {
                counts
                    .iter()
                    .map(move |(&k, &n)| (group.as_ref(), name.as_ref(), k, n))
            })
        })
    }

    /// Borrow names until after ranking so a repeated long path is only
    /// copied for rows that actually appear in the report.
    fn ranked(&self, n: usize) -> Vec<(Ranking<'_>, FieldType)> {
        if n == 0 {
            return Vec::new();
        }
        let mut rows = Vec::with_capacity(self.size);
        rows.extend(self.buckets().map(|(g, f, (ty, bits, cause), count)| {
            ((Reverse(count), g, f, format!("{ty:?}"), bits, cause), ty)
        }));
        if n < rows.len() {
            rows.select_nth_unstable_by(n, |x, y| x.0.cmp(&y.0));
            rows.truncate(n);
        }
        rows.sort_unstable_by(|x, y| x.0.cmp(&y.0));
        rows
    }

    pub fn top_n(&self, n: usize) -> Vec<OverlayErrorRow> {
        self.ranked(n)
            .into_iter()
            .map(
                |((Reverse(count), group, name, declared_type, bit_count, error_kind), _)| {
                    OverlayErrorRow {
                        count,
                        group_path: group.into(),
                        field_name: name.into(),
                        declared_type,
                        bit_count,
                        error_kind,
                    }
                },
            )
            .collect()
    }

    pub fn merge_from(&mut self, other: &Self) {
        let remaining = MAX_OVERLAY_ERROR_BUCKETS - self.size;
        if remaining > 0 && other.size > remaining {
            for ((Reverse(n), g, f, _, bits, cause), ty) in other.ranked(other.size) {
                self.add(g, f, (ty, bits, cause), n);
            }
        } else {
            for (g, f, k, n) in other.buckets() {
                self.add(g, f, k, n);
            }
        }
        self.total += other.overflow;
        self.overflow += other.overflow;
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OverlayStats {
    pub decoded_ok: u64,
    pub decoded_err: u64,
    pub raw_or_skip: u64,
    pub not_in_table: u64,
    pub no_field_name: u64,
    pub handle_conflicts_refused: u64,
    pub error_report: OverlayErrorReport,
}

impl OverlayStats {
    /// Allow a shared report to be merged separately by the stream owner.
    pub fn merge_counts_from(&mut self, other: &Self) {
        self.decoded_ok += other.decoded_ok;
        self.decoded_err += other.decoded_err;
        self.raw_or_skip += other.raw_or_skip;
        self.not_in_table += other.not_in_table;
        self.no_field_name += other.no_field_name;
        self.handle_conflicts_refused += other.handle_conflicts_refused;
    }

    fn attempt<const ROW: bool, T: Default>(
        &mut self,
        decision: OverlayResolution,
        group: &str,
        name: Option<&str>,
        width: u32,
        decode: impl FnOnce(FieldType) -> Option<Result<T, DecodeError>>,
    ) -> Option<T> {
        let Some((ty, origin)) = decision.entry else {
            self.handle_conflicts_refused += u64::from(decision.handle_conflict);
            self.no_field_name += u64::from(name.is_none());
            self.not_in_table += u64::from(name.is_some());
            return None;
        };
        if !ty.is_typed() {
            self.raw_or_skip += 1;
            return None;
        }
        let cause = if width == 0 && ty != FieldType::EnumRemainingBits {
            DecodeErrorKind::ZeroBits
        } else {
            match decode(ty) {
                Some(Ok(value)) => {
                    // Checked projections retain their underlying v4 coverage
                    // in diagnostics. Failures are reported by both passes.
                    match (ROW, decision.projection_base) {
                        (false, Some(ProjectionBase::Unlisted)) => self.not_in_table += 1,
                        (false, Some(ProjectionBase::Raw)) => self.raw_or_skip += 1,
                        _ => self.decoded_ok += 1,
                    }
                    return Some(value);
                }
                Some(Err(err)) => DecodeErrorKind::from_decode_error(&err),
                None => DecodeErrorKind::ZeroBits,
            }
        };
        let field = match origin {
            Origin::Handle(label) => label,
            _ => name.unwrap_or_default(),
        };
        self.decoded_err += 1;
        self.error_report.record(group, field, ty, width, cause);
        Some(T::default())
    }

    /// A missing outer option means no attempt. An inner null value means
    /// that decoding was attempted and the caller should retain the raw field.
    pub fn apply(
        &mut self,
        decision: OverlayResolution,
        group: &str,
        name: Option<&str>,
        span: BitSpan<'_>,
    ) -> Option<FieldValue> {
        self.apply_with_buffer(decision, group, name, span, String::with_capacity)
    }

    /// As [Self::apply], with a reusable string for geometry projections.
    /// The callback receives a capacity hint. Existing content is discarded.
    pub fn apply_with_buffer(
        &mut self,
        decision: OverlayResolution,
        group: &str,
        name: Option<&str>,
        span: BitSpan<'_>,
        take: impl FnOnce(usize) -> String,
    ) -> Option<FieldValue> {
        self.attempt::<true, _>(
            decision,
            group,
            name,
            span.bit_len().try_into().unwrap_or(u32::MAX),
            |ty| Some(crate::scalar::read::<true>(ty, span.cursor(), take).map(Into::into)),
        )
    }
}

/// Decode a detached field with nullable raw bytes. Zero-width enums have
/// the value zero regardless of whether an empty buffer was retained.
pub fn apply_overlay_resolved(
    decision: OverlayResolution,
    group: &str,
    name: Option<&str>,
    data: Option<&[u8]>,
    bits: u32,
    stats: &mut OverlayStats,
) -> Option<FieldValue> {
    let data = if bits == 0 { Some(&[][..]) } else { data };
    stats.attempt::<true, _>(decision, group, name, bits, |ty| {
        Some(decode_field(ty, data?, bits).map(Into::into))
    })
}

/// Check the next field against the v4 diagnostic catalog without copying
/// bytes or rendering strings. Record-only projections run in [OverlayStats::apply].
pub fn validate_overlay_resolved(
    decision: OverlayResolution,
    group: &str,
    name: Option<&str>,
    mut input: Cursor<'_>,
    bits: u32,
    stats: &mut OverlayStats,
) {
    stats.attempt::<false, _>(decision.for_diagnostics(), group, name, bits, |ty| {
        Some(validate_field_reader(
            ty,
            input.sub_reader(bits.into()).ok()?,
        ))
    });
}
