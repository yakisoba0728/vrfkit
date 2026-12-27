//! Overlay counters and a bounded report of failures by field and cause.

use std::cmp::Reverse;
use std::collections::HashMap;

use vrf_bitio::BitError;

use crate::decode::{DecodeError, FieldType};
use crate::ftext::FTextTreeError;

/// Cause shown for each failed field in an [`OverlayErrorReport`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum DecodeErrorKind {
    /// The bit reader ran out of input.
    Eof,
    /// The decoder left unconsumed bits.
    Residual,
    /// A required payload was absent or had zero width.
    ZeroBits,
    /// Invalid encoding, length, text or framing.
    Malformed,
    /// Unsupported value, configured limit or invalid decoder parameter.
    Rejected,
    /// A new [`BitError`] without a specific classification.
    Unclassified,
}

impl std::fmt::Display for DecodeErrorKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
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
    /// Classify invalid caller parameters as [`Self::Rejected`] and only a
    /// bit-level [`BitError::Eof`] as [`Self::Eof`].
    pub fn from_bit_error(err: &BitError) -> Self {
        match err {
            BitError::Eof { .. } => Self::Eof,
            BitError::MalformedIntPacked { .. }
            | BitError::IntPackedOverflow { .. }
            | BitError::InvalidVectorComponent { .. }
            | BitError::InvalidLength { .. }
            | BitError::InvalidBitLength { .. }
            | BitError::InvalidString { .. } => Self::Malformed,
            BitError::InvalidSerializedIntMax { .. }
            | BitError::InvalidReadWidth { .. }
            | BitError::InvalidRotatorWidth { .. }
            | BitError::InvalidVectorScale { .. } => Self::Rejected,
            _ => Self::Unclassified,
        }
    }

    pub(crate) fn from_decode_error(err: &DecodeError) -> Self {
        match err {
            DecodeError::BitIo(bit) => Self::from_bit_error(bit),
            DecodeError::NotFullyConsumed { .. } => Self::Residual,
            // Unreachable: the overlay returns before decoding Raw/Skip.
            DecodeError::RawOrSkip => Self::ZeroBits,
            DecodeError::UnsignedOverflow { .. }
            | DecodeError::UnsupportedTextHistory { .. }
            | DecodeError::NonFiniteComponent { .. }
            | DecodeError::UnsupportedStationaryMovement
            | DecodeError::InvalidQuantizationScale { .. }
            | DecodeError::InvalidFNameNumber { .. }
            | DecodeError::ByteArrayLengthCapExceeded { .. } => Self::Rejected,
            DecodeError::FTextTree(tree) => match tree {
                FTextTreeError::BitIo(bit) => Self::from_bit_error(bit),
                FTextTreeError::TrailingBits { .. } => Self::Residual,
                FTextTreeError::UnsupportedHistory { .. }
                | FTextTreeError::UnsupportedNameForm
                | FTextTreeError::UnsupportedArgumentTag { .. }
                | FTextTreeError::NegativeNameSuffix { .. }
                | FTextTreeError::NonFiniteNumber => Self::Rejected,
                FTextTreeError::InvalidArgumentCount { .. }
                | FTextTreeError::InvalidEmptyForm
                | FTextTreeError::InvalidBool { .. }
                | FTextTreeError::StringTooLong { .. }
                | FTextTreeError::MissingStringTerminator
                | FTextTreeError::DepthLimit { .. }
                | FTextTreeError::NodeLimit { .. } => Self::Malformed,
            },
        }
    }
}

/// Maximum distinct buckets retained by an [`OverlayErrorReport`].
pub const MAX_OVERLAY_ERROR_BUCKETS: usize = 4096;

/// Innermost bucket key: (declared type, bit_count, error_kind).
type BucketKey = (FieldType, u32, DecodeErrorKind);

/// Failure counts by group, field, type, bit count and error kind.
/// After [`MAX_OVERLAY_ERROR_BUCKETS`], new keys contribute to [`Self::overflow_errors`]
/// and [`Self::total_errors`] without growing the table.
#[derive(Debug, Clone, Default)]
#[cfg_attr(test, derive(PartialEq, Eq))]
pub struct OverlayErrorReport {
    /// Nested maps allow borrowed keys on repeated errors.
    counts: HashMap<String, HashMap<String, HashMap<BucketKey, u64>>>,
    /// Distinct buckets in `counts`.
    buckets: usize,
    /// Failures whose bucket was refused at the cap.
    overflow: u64,
}

/// One row from the error report, sorted by descending count.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct OverlayErrorRow {
    pub count: u64,
    pub group_path: String,
    pub field_name: String,
    pub declared_type: String,
    pub bit_count: u32,
    pub error_kind: DecodeErrorKind,
}

// Borrow names during ranking. One long path can be shared by thousands
// of buckets even when the caller wants only the first few rows.
struct RankedBucket<'a> {
    count: u64,
    group: &'a str,
    field: &'a str,
    key: BucketKey,
    declared_type: String,
}

impl RankedBucket<'_> {
    fn order(&self) -> (Reverse<u64>, &str, &str, &str, u32, DecodeErrorKind) {
        (
            Reverse(self.count),
            self.group,
            self.field,
            &self.declared_type,
            self.key.1,
            self.key.2,
        )
    }
}

impl OverlayErrorReport {
    /// Record a decode failure.
    pub fn record(
        &mut self,
        group_path: &str,
        field_name: &str,
        field_type: FieldType,
        bit_count: u32,
        kind: DecodeErrorKind,
    ) {
        self.add(group_path, field_name, (field_type, bit_count, kind), 1);
    }

    /// Add `count` to a bucket, opening it only while under the cap.
    fn add(&mut self, group_path: &str, field_name: &str, key: BucketKey, count: u64) {
        if let Some(slot) = self
            .counts
            .get_mut(group_path)
            .and_then(|fields| fields.get_mut(field_name))
            .and_then(|buckets| buckets.get_mut(&key))
        {
            *slot += count;
            return;
        }
        if self.buckets >= MAX_OVERLAY_ERROR_BUCKETS {
            self.overflow += count;
            return;
        }
        self.buckets += 1;
        self.counts
            .entry(group_path.to_owned())
            .or_default()
            .entry(field_name.to_owned())
            .or_default()
            .insert(key, count);
    }

    fn iter(&self) -> impl Iterator<Item = (&str, &str, BucketKey, u64)> {
        self.counts.iter().flat_map(|(group, fields)| {
            fields.iter().flat_map(move |(field, buckets)| {
                buckets
                    .iter()
                    .map(move |(key, &count)| (group.as_str(), field.as_str(), *key, count))
            })
        })
    }

    fn ranked(&self, n: usize) -> Vec<RankedBucket<'_>> {
        if n == 0 || self.buckets == 0 {
            return Vec::new();
        }
        let mut rows = Vec::with_capacity(self.buckets);
        rows.extend(self.iter().map(|(group, field, key, count)| RankedBucket {
            count,
            group,
            field,
            key,
            declared_type: format!("{:?}", key.0),
        }));
        let compare = |a: &RankedBucket<'_>, b: &RankedBucket<'_>| a.order().cmp(&b.order());
        if n < rows.len() {
            rows.select_nth_unstable_by(n, compare);
            rows.truncate(n);
        }
        rows.sort_unstable_by(compare);
        rows
    }

    /// Merge another report into this one. Existing buckets keep counting.
    /// If the remaining slots cannot fit all new buckets, admit them in
    /// `other`'s [`Self::top_n`] order. Everything else joins the overflow
    /// tally, along with the overflow that `other` already recorded.
    pub fn merge_from(&mut self, other: &Self) {
        let room = MAX_OVERLAY_ERROR_BUCKETS - self.buckets;
        if room != 0 && other.buckets > room {
            // Admission at a partial cap must be independent of hash order.
            for row in other.ranked(other.buckets) {
                self.add(row.group, row.field, row.key, row.count);
            }
        } else {
            for (group, field, key, count) in other.iter() {
                self.add(group, field, key, count);
            }
        }
        self.overflow += other.overflow;
    }

    /// Return the top `n` error sources by descending count. Ties use the
    /// group, field, declared type spelling, bit count and error kind.
    pub fn top_n(&self, n: usize) -> Vec<OverlayErrorRow> {
        self.ranked(n)
            .into_iter()
            .map(|row| OverlayErrorRow {
                count: row.count,
                group_path: row.group.to_owned(),
                field_name: row.field.to_owned(),
                declared_type: row.declared_type,
                bit_count: row.key.1,
                error_kind: row.key.2,
            })
            .collect()
    }

    /// Distinct retained buckets.
    pub fn bucket_count(&self) -> usize {
        self.buckets
    }

    /// Failures for new keys encountered after the cap.
    pub fn overflow_errors(&self) -> u64 {
        self.overflow
    }

    /// Total errors across all buckets, including the overflow tally.
    pub fn total_errors(&self) -> u64 {
        self.overflow
            + self
                .counts
                .values()
                .flat_map(|fields| fields.values())
                .flat_map(|buckets| buckets.values())
                .sum::<u64>()
    }
}

/// Statistics from an overlay pass.
#[derive(Debug, Clone, Default)]
#[cfg_attr(test, derive(PartialEq, Eq))]
pub struct OverlayStats {
    /// Fields where the type was known and decoding succeeded.
    pub decoded_ok: u64,
    /// Fields where the type was known but decoding failed.
    pub decoded_err: u64,
    /// Fields where the type is Raw/Skip (intentionally not decoded).
    pub raw_or_skip: u64,
    /// Fields where (group_path, field_name) had no entry in the table.
    pub not_in_table: u64,
    /// Fields where field_name was None (unmapped handle).
    pub no_field_name: u64,
    /// Unresolved fields whose declarations conflict with an explicit handle.
    /// These also count towards `not_in_table`.
    pub handle_conflicts_refused: u64,
    /// Per-field breakdown of the failures, recorded on every failure.
    pub error_report: OverlayErrorReport,
}

impl OverlayStats {
    /// Sum counters only. Merge the shared report separately with [`OverlayErrorReport::merge_from`].
    pub fn merge_counts_from(&mut self, other: &Self) {
        let Self {
            decoded_ok,
            decoded_err,
            raw_or_skip,
            not_in_table,
            no_field_name,
            handle_conflicts_refused,
            error_report: _,
        } = other;
        self.decoded_ok += decoded_ok;
        self.decoded_err += decoded_err;
        self.raw_or_skip += raw_or_skip;
        self.not_in_table += not_in_table;
        self.no_field_name += no_field_name;
        self.handle_conflicts_refused += handle_conflicts_refused;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Eight buckets that all carry the same count, so every pair is a tie and
    /// only the tiebreak decides the order. Named out of alphabetical order so
    /// a report that echoes insertion order cannot pass by accident.
    const TIED: [(&str, &str); 8] = [
        ("GroupD", "delta"),
        ("GroupA", "beta"),
        ("GroupC", "gamma"),
        ("GroupA", "alpha"),
        ("GroupB", "epsilon"),
        ("GroupD", "alpha"),
        ("GroupB", "beta"),
        ("GroupC", "alpha"),
    ];

    fn tied_report() -> OverlayErrorReport {
        let mut report = OverlayErrorReport::default();
        for (group, field) in TIED {
            report.record(group, field, FieldType::Int32, 32, DecodeErrorKind::Eof);
        }
        report
    }

    #[test]
    fn top_n_breaks_count_ties_by_group_then_field() {
        let rows = tied_report().top_n(TIED.len());
        let order: Vec<(&str, &str)> = rows
            .iter()
            .map(|r| (r.group_path.as_str(), r.field_name.as_str()))
            .collect();
        assert_eq!(
            order,
            vec![
                ("GroupA", "alpha"),
                ("GroupA", "beta"),
                ("GroupB", "beta"),
                ("GroupB", "epsilon"),
                ("GroupC", "alpha"),
                ("GroupC", "gamma"),
                ("GroupD", "alpha"),
                ("GroupD", "delta"),
            ]
        );
    }

    #[test]
    fn top_n_still_puts_the_biggest_count_first() {
        let mut report = tied_report();
        report.record(
            "GroupD",
            "delta",
            FieldType::Int32,
            32,
            DecodeErrorKind::Eof,
        );
        let rows = report.top_n(1);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].count, 2);
        assert_eq!(rows[0].group_path, "GroupD");
    }

    #[test]
    fn top_n_breaks_identity_ties_by_error_kind() {
        let mut report = OverlayErrorReport::default();
        // Inserted out of order, so a report echoing insertion order fails.
        for kind in [
            DecodeErrorKind::ZeroBits,
            DecodeErrorKind::Rejected,
            DecodeErrorKind::Residual,
            DecodeErrorKind::Malformed,
            DecodeErrorKind::Eof,
        ] {
            report.record("Group", "Field", FieldType::Int32, 32, kind);
        }

        let kinds: Vec<DecodeErrorKind> = report
            .top_n(5)
            .into_iter()
            .map(|row| row.error_kind)
            .collect();
        assert_eq!(
            kinds,
            vec![
                DecodeErrorKind::Eof,
                DecodeErrorKind::Residual,
                DecodeErrorKind::ZeroBits,
                DecodeErrorKind::Malformed,
                DecodeErrorKind::Rejected,
            ]
        );
    }

    #[test]
    fn top_n_orders_shared_keys_by_type_width_kind_and_slices_n() {
        let mut report = OverlayErrorReport::default();
        let (group, field) = (
            "GroupPathRepeatedAcrossBuckets",
            "FieldNameRepeatedAcrossBuckets",
        );
        for (ty, bits, kind) in [
            (FieldType::UInt32, 32, DecodeErrorKind::Eof),
            (FieldType::Int32, 16, DecodeErrorKind::Residual),
            (FieldType::Int32, 32, DecodeErrorKind::Eof),
            (FieldType::Int32, 32, DecodeErrorKind::Malformed),
            (FieldType::Bool, 1, DecodeErrorKind::ZeroBits),
        ] {
            report.record(group, field, ty, bits, kind);
        }
        let all = report.top_n(usize::MAX);
        fn key(row: &OverlayErrorRow) -> (&str, u32, DecodeErrorKind) {
            (row.declared_type.as_str(), row.bit_count, row.error_kind)
        }
        let full: Vec<_> = all.iter().map(key).collect();
        assert_eq!(
            full,
            vec![
                ("Bool", 1, DecodeErrorKind::ZeroBits),
                ("Int32", 16, DecodeErrorKind::Residual),
                ("Int32", 32, DecodeErrorKind::Eof),
                ("Int32", 32, DecodeErrorKind::Malformed),
                ("UInt32", 32, DecodeErrorKind::Eof),
            ]
        );
        assert!(
            all.iter()
                .all(|r| r.group_path == group && r.field_name == field)
        );
        assert!(report.top_n(0).is_empty());
        assert_eq!(
            report.top_n(3).iter().map(key).collect::<Vec<_>>(),
            full[..3]
        );
    }

    /// Distinct keys past the cap are tallied, not kept: the count stays exact
    /// and an existing bucket keeps counting.
    #[test]
    fn buckets_are_capped_and_the_overflow_is_tallied() {
        let mut report = OverlayErrorReport::default();
        let extra = 10;
        for i in 0..MAX_OVERLAY_ERROR_BUCKETS + extra {
            report.record(
                &format!("Group{i}"),
                "field",
                FieldType::Int32,
                32,
                DecodeErrorKind::Eof,
            );
        }
        assert_eq!(report.bucket_count(), MAX_OVERLAY_ERROR_BUCKETS);
        assert_eq!(report.overflow_errors(), extra as u64);
        assert_eq!(
            report.total_errors(),
            (MAX_OVERLAY_ERROR_BUCKETS + extra) as u64
        );
        assert_eq!(report.top_n(usize::MAX).len(), MAX_OVERLAY_ERROR_BUCKETS);

        // A bucket already kept still counts; a refused one stays refused.
        report.record(
            "Group0",
            "field",
            FieldType::Int32,
            32,
            DecodeErrorKind::Eof,
        );
        report.record("Late", "field", FieldType::Int32, 32, DecodeErrorKind::Eof);
        assert_eq!(report.bucket_count(), MAX_OVERLAY_ERROR_BUCKETS);
        assert_eq!(report.overflow_errors(), extra as u64 + 1);
        assert_eq!(report.top_n(1)[0].count, 2);
        assert_eq!(
            report.total_errors(),
            (MAX_OVERLAY_ERROR_BUCKETS + extra) as u64 + 2
        );
    }

    #[test]
    fn merging_respects_the_cap_and_carries_the_overflow() {
        let full = |prefix: &str, overflow: usize| {
            let mut report = OverlayErrorReport::default();
            for i in 0..MAX_OVERLAY_ERROR_BUCKETS + overflow {
                report.record(
                    &format!("{prefix}{i}"),
                    "f",
                    FieldType::Int32,
                    8,
                    DecodeErrorKind::Eof,
                );
            }
            report
        };
        let mut left = full("L", 3);
        let right = full("R", 5);
        let (left_total, right_total) = (left.total_errors(), right.total_errors());
        left.merge_from(&right);
        assert_eq!(left.bucket_count(), MAX_OVERLAY_ERROR_BUCKETS);
        assert_eq!(left.total_errors(), left_total + right_total);
        assert_eq!(
            left.overflow_errors(),
            3 + 5 + MAX_OVERLAY_ERROR_BUCKETS as u64
        );

        // Under the cap a merge is additive, as before.
        let mut a = tied_report();
        a.merge_from(&tied_report());
        assert_eq!(a.bucket_count(), TIED.len());
        assert_eq!(a.total_errors(), 2 * TIED.len() as u64);
        assert_eq!(a.overflow_errors(), 0);
        assert!(a.top_n(TIED.len()).iter().all(|row| row.count == 2));
    }

    #[test]
    fn a_partial_merge_uses_the_same_order_as_top_n() {
        let mut left = OverlayErrorReport::default();
        for bits in 0..(MAX_OVERLAY_ERROR_BUCKETS - 2) as u32 {
            left.record("Kept", "field", FieldType::Byte, bits, DecodeErrorKind::Eof);
        }
        let mut incoming = tied_report();
        // Even if it ranks below the two new buckets, a previously
        // admitted key must still count.
        incoming.record("Kept", "field", FieldType::Byte, 0, DecodeErrorKind::Eof);
        // Make the last new bucket in this particular hash iteration the
        // most frequent. The result must depend only on the counts and keys.
        let (group, field, ..) = incoming
            .iter()
            .filter(|(name, ..)| *name != "Kept")
            .last()
            .unwrap();
        let (group, field) = (group.to_owned(), field.to_owned());
        incoming.record(&group, &field, FieldType::Int32, 32, DecodeErrorKind::Eof);
        let expected = incoming.top_n(2);
        let total = left.total_errors() + incoming.total_errors();
        left.merge_from(&incoming);
        assert_eq!(left.total_errors(), total);
        assert_eq!(left.bucket_count(), MAX_OVERLAY_ERROR_BUCKETS);
        assert_eq!(left.overflow_errors(), (TIED.len() - 2) as u64);
        let rows = left.top_n(3);
        assert_eq!(rows[0].count, 2);
        assert_eq!(rows[1].count, 2);
        assert_eq!(rows[1].group_path, "Kept");
        for (index, row) in [0, 2].into_iter().zip(expected) {
            assert_eq!(rows[index].group_path, row.group_path);
            assert_eq!(rows[index].field_name, row.field_name);
        }
    }

    /// Every `BitError`, and only `Eof` is an EOF.
    #[test]
    fn only_a_bit_level_eof_is_labelled_eof() {
        let cases = [
            (
                BitError::Eof {
                    position: 0,
                    length: 8,
                    requested: 8,
                },
                DecodeErrorKind::Eof,
            ),
            (
                BitError::MalformedIntPacked { position: 0 },
                DecodeErrorKind::Malformed,
            ),
            (
                BitError::IntPackedOverflow { position: 0 },
                DecodeErrorKind::Malformed,
            ),
            (
                BitError::InvalidLength {
                    position: 0,
                    length: 100,
                },
                DecodeErrorKind::Malformed,
            ),
            (
                BitError::InvalidBitLength {
                    requested: 16,
                    available: 8,
                },
                DecodeErrorKind::Malformed,
            ),
            (
                BitError::InvalidVectorComponent { position: 0 },
                DecodeErrorKind::Malformed,
            ),
            (
                BitError::InvalidString { position: 0 },
                DecodeErrorKind::Malformed,
            ),
            (
                BitError::InvalidSerializedIntMax { max: 0 },
                DecodeErrorKind::Rejected,
            ),
            (
                BitError::InvalidReadWidth { count: 65 },
                DecodeErrorKind::Rejected,
            ),
            (
                BitError::InvalidRotatorWidth { width: 32 },
                DecodeErrorKind::Rejected,
            ),
            (
                BitError::InvalidVectorScale { scale: 0 },
                DecodeErrorKind::Rejected,
            ),
        ];
        for (err, want) in cases {
            assert_eq!(DecodeErrorKind::from_bit_error(&err), want, "{err:?}");
        }
    }

    /// The report prints the kind in a padded column, which a label written
    /// with `write_str` ignores.
    #[test]
    fn kind_labels_honour_the_report_column_width() {
        for kind in [
            DecodeErrorKind::Eof,
            DecodeErrorKind::Residual,
            DecodeErrorKind::ZeroBits,
            DecodeErrorKind::Malformed,
            DecodeErrorKind::Rejected,
            DecodeErrorKind::Unclassified,
        ] {
            let cell = format!("{kind:<12}|");
            assert_eq!(cell.len(), 13, "{cell:?}");
            assert!(cell.starts_with(&kind.to_string()), "{cell:?}");
        }
        // And unpadded where no width is asked for.
        assert_eq!(DecodeErrorKind::Malformed.to_string(), "Malformed");
    }

    fn distinct_counts(base: u64) -> OverlayStats {
        OverlayStats {
            decoded_ok: base + 1,
            decoded_err: base + 2,
            raw_or_skip: base + 3,
            not_in_table: base + 4,
            no_field_name: base + 5,
            handle_conflicts_refused: base + 6,
            error_report: tied_report(),
        }
    }

    /// Each counter lands in its own total, and the per-field breakdown is
    /// left alone: callers merge it into a report shared across passes.
    #[test]
    fn merge_counts_from_sums_every_counter_and_leaves_the_report() {
        let mut total = OverlayStats::default();
        total.merge_counts_from(&distinct_counts(0));
        total.merge_counts_from(&distinct_counts(100));
        assert_eq!(total.decoded_ok, 1 + 101);
        assert_eq!(total.decoded_err, 2 + 102);
        assert_eq!(total.raw_or_skip, 3 + 103);
        assert_eq!(total.not_in_table, 4 + 104);
        assert_eq!(total.no_field_name, 5 + 105);
        assert_eq!(total.handle_conflicts_refused, 6 + 106);
        assert_eq!(total.error_report.total_errors(), 0);
    }
}
