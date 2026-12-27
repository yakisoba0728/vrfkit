//! The effect blobs' reader and terminator checks, and the structural scan
//! that derives an array's element handle pair.

use vrf_bitio::BitReader;

use super::{EffectBlobError, EffectHandles, Result};
use crate::framing::{read_array_count, read_element_index, read_field_header};

/// Allocation limit for the generic effect reader.
pub(super) const MAX_ARRAY_COUNT: u32 = 256;

/// Build a reader over an exact bit window.
pub(super) fn new_blob_reader(raw: &[u8], bit_count: u32) -> Result<BitReader<'_>> {
    let available = (raw.len() as u64) * 8;
    if u64::from(bit_count) > available {
        return Err(EffectBlobError::BitLengthExceedsBuffer {
            bits: bit_count,
            available,
        });
    }
    Ok(BitReader::with_bit_len(raw, u64::from(bit_count))?)
}

/// A spare terminator octet must be zero.
pub(super) fn consume_trailing_terminator(reader: &mut BitReader<'_>) -> Result<()> {
    if reader.bits_remaining() != 8 {
        return Ok(());
    }
    let value = reader.read_int_packed()?;
    if value != 0 {
        return Err(EffectBlobError::NonZeroTerminator { value });
    }
    Ok(())
}

/// Reject a value field whose declared width its type cannot occupy.
pub(super) fn expect_width(context: &'static str, expected: u32, found: u32) -> Result<()> {
    if found == expected {
        Ok(())
    } else {
        Err(EffectBlobError::UnexpectedPayloadWidth {
            context,
            expected,
            found,
        })
    }
}

/// The declared width includes exactly one self-delimiting value.
pub(super) fn settle_field(
    reader: &mut BitReader<'_>,
    start_pos: u64,
    payload_bits: u32,
) -> Result<()> {
    let consumed = reader.position() - start_pos;
    let declared = u64::from(payload_bits);
    if consumed > declared {
        return Err(EffectBlobError::PayloadOverread {
            declared: payload_bits,
            consumed,
        });
    }
    if consumed < declared {
        return Err(EffectBlobError::PayloadUnderread {
            declared: payload_bits,
            consumed,
        });
    }
    Ok(())
}

/// Derive the common adjacent handle pair from a complete array window.
/// Returns `None` when no element is populated. The caller checks the
/// parent declaration and the type of each payload.
///
/// # Errors
/// Rejects incomplete framing, repeated or descending indices, trailing
/// data and elements without the same pair of adjacent handles.
pub fn scan_element_handles(raw: &[u8], bit_count: u32) -> Result<Option<EffectHandles>> {
    scan_reader::<true>(new_blob_reader(raw, bit_count)?)
}

pub(super) fn check_index(index: u32, next: u32) -> Result<()> {
    if index < next {
        return Err(EffectBlobError::NonAscendingIndex {
            index,
            previous: next - 1,
        });
    }
    Ok(())
}

// JSON checks order and termination in the typed walk to preserve its
// existing error precedence. The standalone scanner has no second pass.
pub(super) fn scan_reader<const COMPLETE: bool>(
    mut reader: BitReader<'_>,
) -> Result<Option<EffectHandles>> {
    let count = read_array_count(&mut reader, MAX_ARRAY_COUNT)?;
    let mut base: Option<u32> = None;
    let mut next = 0;
    let mut terminated = count == 0;

    while !reader.at_end() {
        let Some(index) = read_element_index(&mut reader, count)? else {
            consume_trailing_terminator(&mut reader)?;
            terminated = true;
            break;
        };
        if COMPLETE {
            check_index(index, next)?;
            next = index + 1;
        }

        let mut seen = [0u32; 2];
        for (found, slot) in seen.iter_mut().enumerate() {
            let Some((handle, payload_bits)) = read_field_header(&mut reader)? else {
                return Err(EffectBlobError::ElementFieldCount {
                    found: found as u32,
                });
            };
            reader.skip_bits(u64::from(payload_bits))?;
            *slot = handle;
        }
        if read_field_header(&mut reader)?.is_some() {
            return Err(EffectBlobError::ElementFieldCount { found: 3 });
        }

        // Order within the element is not assumed; the tag is the lower handle.
        let (lo, hi) = (seen[0].min(seen[1]), seen[0].max(seen[1]));
        if hi != lo + 1 {
            return Err(EffectBlobError::NonAdjacentHandles {
                first: seen[0],
                second: seen[1],
            });
        }
        match base {
            None => base = Some(lo),
            Some(known) if known != lo => {
                return Err(EffectBlobError::InconsistentHandleBase {
                    expected: known,
                    found: lo,
                });
            }
            Some(_) => {}
        }
    }

    if COMPLETE && !terminated {
        return Err(EffectBlobError::MissingTerminator {
            context: "effect array",
        });
    }
    if COMPLETE && !reader.at_end() {
        return Err(EffectBlobError::ResidualBits {
            remaining: reader.bits_remaining(),
        });
    }
    Ok(base.map(EffectHandles::from_base))
}
