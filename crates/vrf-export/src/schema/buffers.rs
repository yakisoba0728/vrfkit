//! Arrow buffers needed by the enabled table writers.

use crate::ExportError;
use arrow_buffer::{BooleanBuffer, NullBuffer};

/// Utf8 and Binary use signed 32-bit offsets. Check lengths before reserving
/// the Arrow buffer, including repeated references to one shared string.
#[cfg(any(
    test,
    feature = "fields",
    feature = "actors",
    feature = "events",
    feature = "partials",
    feature = "checkpoint-context"
))]
fn column_bytes(mut lengths: impl Iterator<Item = usize>) -> Result<usize, ExportError> {
    lengths
        .try_fold(0usize, usize::checked_add)
        .filter(|&bytes| bytes <= i32::MAX as usize)
        .ok_or_else(offset_overflow)
}

pub(crate) fn offset_overflow() -> ExportError {
    ExportError::Usage("Arrow column exceeds the signed 32-bit offset limit".into())
}

/// Collect values directly into the final buffer. Record validity in the
/// same pass, keeping Arrow's physical default in each null slot.
pub(super) fn optional_primitive<T: arrow_array::types::ArrowPrimitiveType>(
    values: impl ExactSizeIterator<Item = Option<T::Native>>,
) -> arrow_array::PrimitiveArray<T> {
    let n = values.len();
    let mut valid = vec![0u8; n.div_ceil(8)];
    let data = values
        .enumerate()
        .map(|(i, v)| {
            if v.is_some() {
                arrow_buffer::bit_util::set_bit(&mut valid, i);
            }
            v.unwrap_or_default()
        })
        .collect::<Vec<_>>();
    let valid = BooleanBuffer::new(valid.into(), 0, n);
    arrow_array::PrimitiveArray::new(data.into(), nulls(valid))
}

fn nulls(valid: BooleanBuffer) -> Option<NullBuffer> {
    let nulls = NullBuffer::new(valid);
    (nulls.null_count() != 0).then_some(nulls)
}

#[cfg(any(
    test,
    feature = "fields",
    feature = "partials",
    feature = "checkpoint-context"
))]
fn bitmap(mut values: impl ExactSizeIterator<Item = bool>) -> BooleanBuffer {
    BooleanBuffer::collect_bool(values.len(), |_| values.next().expect("exact row count"))
}

#[cfg(any(test, feature = "partials", feature = "checkpoint-context"))]
pub(super) fn boolean_values(
    values: impl ExactSizeIterator<Item = bool>,
) -> arrow_array::BooleanArray {
    arrow_array::BooleanArray::new(bitmap(values), None)
}

#[cfg(any(test, feature = "fields", feature = "checkpoint-context"))]
pub(super) fn optional_boolean_values(
    values: impl ExactSizeIterator<Item = Option<bool>>,
) -> arrow_array::BooleanArray {
    let n = values.len();
    let mut bits = vec![0u8; n.div_ceil(8)];
    let valid = bitmap(values.enumerate().map(|(i, v)| {
        if v == Some(true) {
            arrow_buffer::bit_util::set_bit(&mut bits, i);
        }
        v.is_some()
    }));
    arrow_array::BooleanArray::new(BooleanBuffer::new(bits.into(), 0, n), nulls(valid))
}

/// Pre-size UTF-8 and dense binary columns by their exact encoded length.
#[cfg(any(
    test,
    feature = "actors",
    feature = "events",
    feature = "partials",
    feature = "checkpoint-context"
))]
pub(super) fn byte_values<'a, T: arrow_array::types::ByteArrayType<Offset = i32>>(
    values: impl ExactSizeIterator<Item = Option<&'a T::Native>> + Clone,
) -> Result<arrow_array::GenericByteArray<T>, ExportError> {
    let bytes = column_bytes(
        values
            .clone()
            .map(|v| v.map_or(0, |s| AsRef::<[u8]>::as_ref(s).len())),
    )?;
    let mut builder =
        arrow_array::builder::GenericByteBuilder::<T>::with_capacity(values.len(), bytes);
    builder.extend(values);
    Ok(builder.finish())
}

/// Populate the final offsets and validity bitmap together for sparse raw fields.
#[cfg(any(test, feature = "fields", feature = "checkpoint-context"))]
pub(super) fn optional_binary_values<'a>(
    values: impl ExactSizeIterator<Item = Option<&'a [u8]>> + Clone,
) -> Result<arrow_array::BinaryArray, ExportError> {
    let rows = values.len();
    let bytes = column_bytes(values.clone().map(|value| value.map_or(0, <[u8]>::len)))?;
    let mut offsets = Vec::with_capacity(rows + 1);
    let mut data = Vec::with_capacity(bytes);
    offsets.push(0);
    let valid = bitmap(values.map(|value| {
        if let Some(slice) = value {
            data.extend_from_slice(slice);
        }
        // column_bytes checked every prefix fits an Arrow i32 offset.
        offsets.push(data.len() as i32);
        value.is_some()
    }));
    Ok(arrow_array::BinaryArray::new(
        arrow_buffer::OffsetBuffer::new(offsets.into()),
        data.into(),
        nulls(valid),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use arrow_array::{
        Array, BinaryArray, StringArray,
        types::{BinaryType, Utf8Type},
    };
    #[test]
    fn byte_columns_distinguish_nulls_empty_values_and_multibyte_text() {
        let text = [None, Some(""), Some("x"), Some("\u{03bb}"), Some(""), None];
        assert_eq!(
            byte_values::<Utf8Type>(text.into_iter()).unwrap(),
            StringArray::from_iter(text)
        );
        let bytes = text.map(|s| s.map(str::as_bytes));
        let dense = bytes.map(Option::unwrap_or_default);
        assert_eq!(
            byte_values::<BinaryType>(dense.into_iter().map(Some)).unwrap(),
            BinaryArray::from_iter_values(dense)
        );
        let sparse = optional_binary_values(bytes.into_iter()).unwrap();
        assert_eq!(sparse, BinaryArray::from_iter(bytes));
        assert_eq!(sparse.null_count(), 2);
    }

    #[test]
    fn offset_limit_includes_repeated_values_and_checked_platform_overflow() {
        let max = i32::MAX as usize;
        assert_eq!(column_bytes([max - 1, 1].into_iter()).unwrap(), max);
        for lengths in [[max, 1], [usize::MAX, 1]] {
            assert!(matches!(
                column_bytes(lengths.into_iter()),
                Err(ExportError::Usage(_))
            ));
        }
    }
}
