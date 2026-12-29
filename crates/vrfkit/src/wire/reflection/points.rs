//! Count gaps in the one array that permits an opaque non-finite point.
//! Re-read only the rejected member's three binary64 words. No coordinates,
//! mantissas or source identities escape into the counters.

use super::{Decoder, Error, MemberValue, Scope};
use crate::{FieldRecord, PacketSchema};
use vrf_bitio::BitReader;

/// IEEE-754 exponent 0x7ff. A nonzero fraction is a NaN. A zero fraction
/// is an infinity with the indicated sign.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct NonFinite {
    pub nan: u64,
    pub positive_infinity: u64,
    pub negative_infinity: u64,
}

impl NonFinite {
    fn observe(&mut self, word: u64) {
        if word >> 52 & 0x7ff != 0x7ff {
            return;
        }
        if word & ((1 << 52) - 1) != 0 {
            self.nan += 1;
        } else if word >> 63 == 0 {
            self.positive_infinity += 1;
        } else {
            self.negative_infinity += 1;
        }
    }
}

/// Aggregate patch diagnostics. A gap may contribute to more than one lane.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct PatchPointCounts {
    pub finite: u64,
    pub gaps: u64,
    /// X, Y and Z, in wire order.
    pub lanes: [NonFinite; 3],
}

impl Decoder {
    /// Verify a Patch Locations update in full before counting any points.
    /// The original [super::ArrayUpdate::points] view still returns an
    /// index and no coordinate at a gap. Unrelated checksums return None.
    pub fn patch_point_counts(
        self,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        scope: Scope,
    ) -> Option<Result<PatchPointCounts, Error>> {
        if row.compatible_checksum != Some(3_532_098_156) {
            return None;
        }
        Some(self.array(schema, row, scope)?.and_then(|update| {
            let mut counts = PatchPointCounts::default();
            for edit in &update.delta.edits {
                let [point] = edit.members.as_slice() else {
                    return Err(Error::Declaration);
                };
                if point.value == MemberValue::Opaque {
                    counts.gaps += 1;
                    let raw = row.raw_bits.as_deref().ok_or(Error::Projection)?;
                    let mut bits = BitReader::with_bit_len(raw, row.bit_count.into())
                        .map_err(|_| Error::Framing)?;
                    bits.skip_bits(point.bit_offset.into())
                        .map_err(|_| Error::Framing)?;
                    for lane in &mut counts.lanes {
                        lane.observe(bits.read_u64().map_err(|_| Error::Framing)?);
                    }
                } else {
                    counts.finite += 1;
                }
            }
            Ok(counts)
        }))
    }
}
