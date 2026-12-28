//! Export wiring: one effect blob in, one JSON array out.

use vrf_bitio::BitReader;

use super::elements::{EffectValue, walk_elements};
use super::framing::{MAX_ARRAY_COUNT, new_blob_reader, scan_reader};
use super::{EffectArrayKind, EffectBlobError, EffectHandles, Result};
use crate::format::{WriteNumbers, push_u32};
use crate::framing::read_array_count;
use crate::types::{FVector, Geometry, VectorJson};

/// Decode one effect-array blob and render it as a JSON array.
///
/// Each element becomes `{"tag":<u32|null>,"value":<value|null>}`, the value a
/// number for [`EffectArrayKind::Float`] and [`EffectArrayKind::Object`] and
/// `{"x":..,"y":..,"z":..}` for [`EffectArrayKind::Vector`]. Unpopulated slots
/// keep their position, so the JSON index is the wire index. `raw` is the
/// parameter payload as `fields.parquet` stores it; `bit_count` is its declared
/// `payload_bits`, **not** `raw.len() * 8`: the padding is not data.
///
/// # Errors
/// [`EffectBlobError`] if the payload is not a well-formed array of this kind,
/// does not consume its window, or holds a float JSON cannot represent. The
/// caller keeps the raw bits and counts the failure.
pub fn decode_effect_blob_json(
    kind: EffectArrayKind,
    raw: &[u8],
    bit_count: u32,
) -> Result<String> {
    // Reserving by count increased resident memory in the export's row buffer.
    let mut out = String::new();
    out.push('[');
    check_blob(kind, new_blob_reader(raw, bit_count)?, Some(&mut out))?;
    out.push(']');
    Ok(out)
}

/// Check an exact effect array window without copying its bits, collecting
/// elements or formatting JSON. All remaining bits belong to the array.
///
/// # Errors
/// The same structural, numeric and trailing-bit errors as
/// [`decode_effect_blob_json`] for this window.
pub fn validate_effect_blob_reader(kind: EffectArrayKind, reader: BitReader<'_>) -> Result<()> {
    check_blob(kind, reader, None)
}

fn check_blob(
    kind: EffectArrayKind,
    mut reader: BitReader<'_>,
    out: Option<&mut String>,
) -> Result<()> {
    // No populated element means any pair decodes the blob identically.
    let handles = scan_reader::<false>(reader.clone())?.unwrap_or(EffectHandles::from_base(0));
    match kind {
        EffectArrayKind::Float => {
            // The export pins the f64 spelling of a widened f32.
            check_values(&mut reader, handles, out, f32::is_finite, |out, v| {
                let _ = out.write_f64(f64::from(v));
            })?;
        }
        EffectArrayKind::Object => {
            check_values(&mut reader, handles, out, |_| true, push_u32)?;
        }
        EffectArrayKind::Vector => {
            check_values(
                &mut reader,
                handles,
                out,
                |v: FVector| v.x.is_finite() && v.y.is_finite() && v.z.is_finite(),
                |out, v| {
                    let _ = VectorJson(&v).write_to(out);
                },
            )?;
        }
    }

    // The declared payload includes even sub-byte tails.
    let remaining = reader.bits_remaining();
    if remaining > 0 {
        return Err(EffectBlobError::ResidualBits { remaining });
    }
    Ok(())
}

fn check_values<V: EffectValue>(
    reader: &mut BitReader<'_>,
    handles: EffectHandles,
    mut out: Option<&mut String>,
    finite: impl Fn(V) -> bool,
    push_value: impl Fn(&mut String, V),
) -> Result<()> {
    let count = read_array_count(reader, MAX_ARRAY_COUNT)?;
    let mut non_finite = None;
    walk_elements(reader, handles, count, |index, element| {
        // An error later in this walk has priority over a non-finite value;
        // the residual-bits check comes after the walk, so it does not.
        if element.value.is_some_and(|value| !finite(value)) {
            non_finite.get_or_insert(index);
            out = None;
        }
        let Some(out) = out.as_deref_mut() else {
            return;
        };
        if index > 0 {
            out.push(',');
        }
        match element.tag_index {
            Some(t) => {
                out.push_str("{\"tag\":");
                push_u32(out, t);
                out.push_str(",\"value\":");
            }
            None => out.push_str("{\"tag\":null,\"value\":"),
        }
        match element.value {
            Some(v) => push_value(out, v),
            None => out.push_str("null"),
        }
        out.push('}');
    })?;
    if let Some(index) = non_finite {
        return Err(EffectBlobError::NonFiniteFloat { index });
    }
    Ok(())
}
