#![forbid(unsafe_code)]

//! Append directly from packet borrows. A batch owns the final Arrow buffers,
//! so variable-width fields do not require a second, owned copy of the row.

use std::hash::BuildHasher;
use std::sync::Arc;

use arrow_array::builder::StringBuilder;
use arrow_array::types::{
    ArrowPrimitiveType, BinaryType, ByteArrayType, Float32Type, Float64Type, Int32Type, Int64Type,
    UInt8Type, UInt32Type, UInt64Type, Utf8Type,
};
use arrow_array::{
    ArrayRef, BooleanArray, DictionaryArray, GenericByteArray, PrimitiveArray, RecordBatch,
};
use arrow_buffer::{BooleanBuffer, NullBuffer, OffsetBuffer};
use arrow_schema::{DataType, Field};
use vrf_records::FxHashMap;

use crate::ExportError;

type Result<T = ()> = std::result::Result<T, ExportError>;

/// The storage behind a table. Kept separate so checkpoint payloads can
/// use the same projection as their main-stream counterparts.
pub trait Layout<R>: Sized {
    fn fields() -> Vec<Field>;
    fn allocate(rows: usize) -> Self;
    fn check<'a>(rows: impl Iterator<Item = &'a R> + Clone) -> Result
    where
        R: 'a;
    fn append(&mut self, row: &R) -> Result;
    fn drain(&mut self, arrays: &mut Vec<ArrayRef>) -> Result;
    fn recycle(&mut self, arrays: &mut impl Iterator<Item = ArrayRef>);

    fn reuse(&mut self, batch: RecordBatch) {
        let (_, columns, _) = batch.into_parts();
        self.recycle(&mut columns.into_iter());
    }
}

pub(crate) trait Column: Sized {
    type Item<'a>;
    fn field(name: &str) -> Field;
    fn allocate(rows: usize) -> Self;
    fn push(&mut self, value: Option<Self::Item<'_>>) -> Result;
    fn take(&mut self) -> Result<ArrayRef>;
    fn recycle(&mut self, _column: ArrayRef) {}

    // The public, unbounded build_batch path must reject e.g. many
    // references to one long checkpoint ID before trying to allocate 2 GiB.
    fn check<'a>(_values: impl Iterator<Item = Option<Self::Item<'a>>>) -> Result {
        Ok(())
    }
}

pub(crate) type U8 = Numbers<UInt8Type>;
pub(crate) type U32 = Numbers<UInt32Type>;
pub(crate) type U64 = Numbers<UInt64Type>;
pub(crate) type I32 = Numbers<Int32Type>;
pub(crate) type I64 = Numbers<Int64Type>;
pub(crate) type F32 = Numbers<Float32Type>;
pub(crate) type OptU32 = Numbers<UInt32Type, true>;
pub(crate) type OptI32 = Numbers<Int32Type, true>;
pub(crate) type OptI64 = Numbers<Int64Type, true>;
pub(crate) type OptF32 = Numbers<Float32Type, true>;
pub(crate) type OptF64 = Numbers<Float64Type, true>;

// The producer reuses one byte per row. Only a batch containing nulls
// needs an Arrow validity bitmap.
fn pack_validity(valid: &mut Vec<bool>) -> Option<NullBuffer> {
    let nulls = valid
        .contains(&false)
        .then(|| NullBuffer::new(BooleanBuffer::collect_bool(valid.len(), |i| valid[i])));
    valid.clear();
    nulls
}

pub(crate) struct Numbers<T: ArrowPrimitiveType, const NULLABLE: bool = false> {
    values: Vec<T::Native>,
    valid: Vec<bool>,
}

impl<T: ArrowPrimitiveType> Numbers<T> {
    pub(crate) fn extend(&mut self, values: impl Iterator<Item = T::Native>) {
        self.values.extend(values);
    }
}

impl<T: ArrowPrimitiveType, const N: bool> Numbers<T, N> {
    #[inline]
    fn add(&mut self, value: Option<T::Native>) {
        if N {
            self.valid.push(value.is_some());
        }
        self.values.push(value.unwrap_or_default());
    }

    fn finish(&mut self) -> PrimitiveArray<T> {
        PrimitiveArray::new(
            std::mem::take(&mut self.values).into(),
            pack_validity(&mut self.valid),
        )
    }

    fn recover(&mut self, column: ArrayRef, array: fn(&ArrayRef) -> &PrimitiveArray<T>) {
        // Bytes move back into a Vec only when the encoder released all
        // references. An encoder retaining a buffer simply prevents reuse.
        let data = array(&column).values().inner().clone();
        drop(column);
        if let Ok(mut values) = data.into_vec() {
            values.clear();
            self.values = values;
        }
    }
}

impl<T: ArrowPrimitiveType, const N: bool> Column for Numbers<T, N> {
    type Item<'a> = T::Native;

    fn field(name: &str) -> Field {
        Field::new(name, T::DATA_TYPE, N)
    }

    fn allocate(rows: usize) -> Self {
        Self {
            values: Vec::with_capacity(rows),
            valid: Vec::with_capacity(if N { rows } else { 0 }),
        }
    }

    #[inline]
    fn push(&mut self, value: Option<T::Native>) -> Result {
        debug_assert!(N || value.is_some());
        self.add(value);
        Ok(())
    }

    fn take(&mut self) -> Result<ArrayRef> {
        Ok(Arc::new(self.finish()))
    }

    fn recycle(&mut self, column: ArrayRef) {
        use arrow_array::cast::AsArray;
        self.recover(column, |c| c.as_primitive::<T>());
    }
}

pub(crate) struct Flags<const NULLABLE: bool = false>(Vec<Option<bool>>);

impl<const N: bool> Column for Flags<N> {
    type Item<'a> = bool;

    fn field(name: &str) -> Field {
        Field::new(name, DataType::Boolean, N)
    }

    fn allocate(rows: usize) -> Self {
        Self(Vec::with_capacity(rows))
    }

    #[inline]
    fn push(&mut self, value: Option<bool>) -> Result {
        debug_assert!(N || value.is_some());
        self.0.push(value);
        Ok(())
    }

    fn take(&mut self) -> Result<ArrayRef> {
        let len = self.0.len();
        let nulls = (N && self.0.contains(&None))
            .then(|| NullBuffer::new(BooleanBuffer::collect_bool(len, |i| self.0[i].is_some())));
        let bits = BooleanBuffer::collect_bool(len, |i| self.0[i] == Some(true));
        self.0.clear();
        Ok(Arc::new(BooleanArray::new(bits, nulls)))
    }
}

pub(crate) type Text = Bytes<Utf8Type>;
pub(crate) type OptText = Bytes<Utf8Type, true>;
pub(crate) type Binary = Bytes<BinaryType>;
pub(crate) type OptBinary = Bytes<BinaryType, true>;

// Retain ordinary packets without keeping a large payload in each column.
const MAX_SPARE_BYTES: usize = 256 << 10;

pub(crate) struct Bytes<T: ByteArrayType, const NULLABLE: bool = false> {
    offsets: Vec<i32>,
    values: Vec<u8>,
    valid: Vec<bool>,
    kind: std::marker::PhantomData<T>,
}

#[inline]
fn next_offset(current: usize, additional: usize) -> Result<usize> {
    let end = current.saturating_add(additional);
    if end > i32::MAX as usize {
        Err(ExportError::offset())
    } else {
        Ok(end)
    }
}

impl<T: ByteArrayType<Offset = i32>, const N: bool> Column for Bytes<T, N> {
    type Item<'a> = &'a T::Native;

    fn field(name: &str) -> Field {
        Field::new(name, T::DATA_TYPE, N)
    }

    fn allocate(rows: usize) -> Self {
        Self {
            offsets: Vec::with_capacity(rows + 1),
            values: Vec::with_capacity(rows),
            valid: Vec::with_capacity(if N { rows } else { 0 }),
            kind: std::marker::PhantomData,
        }
    }

    fn check<'a>(values: impl Iterator<Item = Option<&'a T::Native>>) -> Result {
        values.flatten().try_fold(0, |offset, value| {
            next_offset(offset, AsRef::<[u8]>::as_ref(value).len())
        })?;
        Ok(())
    }

    #[inline]
    fn push(&mut self, value: Option<&T::Native>) -> Result {
        debug_assert!(N || value.is_some());
        let start = self.values.len();
        if let Some(data) = value {
            let bytes = AsRef::<[u8]>::as_ref(data);
            next_offset(start, bytes.len())?;
            self.values.extend_from_slice(bytes);
        }
        if N {
            self.valid.push(value.is_some());
        }
        self.offsets.push(start as i32);
        Ok(())
    }

    fn take(&mut self) -> Result<ArrayRef> {
        self.offsets.push(self.values.len() as i32);
        let array = GenericByteArray::<T>::try_new(
            OffsetBuffer::new(std::mem::take(&mut self.offsets).into()),
            std::mem::take(&mut self.values).into(),
            pack_validity(&mut self.valid),
        )?;
        Ok(Arc::new(array))
    }

    fn recycle(&mut self, column: ArrayRef) {
        let bytes = column
            .as_any()
            .downcast_ref::<GenericByteArray<T>>()
            .expect("same column");
        let offsets = bytes.offsets().inner().inner().clone();
        let values = bytes.values().clone();
        drop(column);
        if let Ok(mut offsets) = offsets.into_vec() {
            offsets.clear();
            self.offsets = offsets;
        }
        if values.capacity() <= MAX_SPARE_BYTES {
            if let Ok(mut values) = values.into_vec() {
                values.clear();
                self.values = values;
            }
        }
    }
}

/// Only shared paths can be looked up by address. A slot keeps its Arc
/// alive until eviction, even across callbacks with different row owners.
pub(crate) trait Label: AsRef<str> + 'static {
    const CACHE: usize;
    fn shared(&self) -> Option<&Arc<str>>;
}

impl Label for Arc<str> {
    const CACHE: usize = 1024;

    fn shared(&self) -> Option<&Arc<str>> {
        Some(self)
    }
}

impl Label for str {
    const CACHE: usize = 0;

    fn shared(&self) -> Option<&Arc<str>> {
        None
    }
}

pub(crate) type Shared<const DISTINCT: usize, const SIZE: usize, const N: bool = false> =
    Labels<Arc<str>, DISTINCT, SIZE, N>;
pub(crate) type Dict<const DISTINCT: usize, const SIZE: usize, const N: bool = false> =
    Labels<str, DISTINCT, SIZE, N>;

#[derive(Clone)]
struct CachedLabel {
    owner: Arc<str>,
    key: i32,
}

pub(crate) struct Labels<S: Label + ?Sized, const D: usize, const B: usize, const N: bool> {
    keys: Numbers<Int32Type, N>,
    index: FxHashMap<u64, i32>,
    previous: Vec<i32>,
    values: StringBuilder,
    cache: Box<[Option<CachedLabel>]>,
    label: std::marker::PhantomData<fn(&S)>,
}

impl<S: Label + ?Sized, const D: usize, const B: usize, const N: bool> Labels<S, D, B, N> {
    #[inline]
    fn key(&mut self, label: &S) -> Result<i32> {
        let text = label.as_ref();
        if let Some(shared) = label.shared() {
            let address = text.as_ptr() as usize;
            let slot = (address >> 4 ^ address >> 13) & (S::CACHE.wrapping_sub(1));
            if let Some(found) = &self.cache[slot] {
                if Arc::ptr_eq(&found.owner, shared) {
                    return Ok(found.key);
                }
            }
            let next_key = self.previous.len();
            let key = self.intern(text, self.index.hasher().hash_one(text))?;
            // Never pin a second allocation containing an existing label.
            if key as usize == next_key {
                self.cache[slot] = Some(CachedLabel {
                    owner: Arc::clone(shared),
                    key,
                });
            }
            return Ok(key);
        }
        self.intern(text, self.index.hasher().hash_one(text))
    }

    // Use Arrow's own value bytes for equality, avoiding a separate owned
    // string for every distinct value. Compare every hash collision by text.
    fn intern(&mut self, text: &str, hash: u64) -> Result<i32> {
        let head = self.index.entry(hash).or_insert(-1);
        let mut candidate = *head;
        let offsets = self.values.offsets_slice();
        while let Ok(i) = usize::try_from(candidate) {
            let range = offsets[i] as usize..offsets[i + 1] as usize;
            if &self.values.values_slice()[range] == text.as_bytes() {
                return Ok(candidate);
            }
            candidate = self.previous[i];
        }
        let key = i32::try_from(self.previous.len()).map_err(|_| ExportError::offset())?;
        next_offset(self.values.values_slice().len(), text.len())?;
        self.values.append_value(text);
        self.previous.push(*head);
        *head = key;
        Ok(key)
    }
}

impl<S: Label + ?Sized, const D: usize, const B: usize, const N: bool> Column
    for Labels<S, D, B, N>
{
    type Item<'a> = &'a S;

    fn field(name: &str) -> Field {
        let ty = DataType::Dictionary(Box::new(DataType::Int32), Box::new(DataType::Utf8));
        Field::new(name, ty, N)
    }

    fn allocate(rows: usize) -> Self {
        let distinct = D.min(rows);
        Self {
            keys: Numbers::allocate(rows),
            index: FxHashMap::with_capacity_and_hasher(distinct, Default::default()),
            previous: Vec::with_capacity(distinct),
            values: StringBuilder::with_capacity(distinct, distinct * B),
            cache: vec![None; S::CACHE].into_boxed_slice(),
            label: std::marker::PhantomData,
        }
    }

    #[inline]
    fn push(&mut self, value: Option<&S>) -> Result {
        debug_assert!(N || value.is_some());
        let key = value.map(|s| self.key(s)).transpose()?;
        self.keys.add(key);
        Ok(())
    }

    fn take(&mut self) -> Result<ArrayRef> {
        self.cache.fill(None);
        self.index.clear();
        self.previous.clear();
        let labels = Arc::new(self.values.finish());
        let array = DictionaryArray::try_new(self.keys.finish(), labels)?;
        Ok(Arc::new(array))
    }

    fn recycle(&mut self, column: ArrayRef) {
        use arrow_array::cast::AsArray;
        self.keys
            .recover(column, |c| c.as_dictionary::<Int32Type>().keys());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use arrow_array::cast::AsArray;
    use arrow_array::{Array, StringArray};

    #[test]
    fn offsets_are_checked_before_allocation() {
        let end = i32::MAX as usize;
        assert_eq!(next_offset(end - 2, 2).unwrap(), end);
        assert!(next_offset(end, 1).is_err());
        assert!(next_offset(usize::MAX, 9).is_err());
    }

    #[test]
    fn recycled_binary_buffers_keep_empty_values_distinct_from_nulls() {
        let mut binary = OptBinary::allocate(32);
        let first = binary.values.as_ptr();
        let offsets = binary.offsets.as_ptr();
        for _ in 0..3 {
            binary.push(None).unwrap();
            binary.push(Some(&[])).unwrap();
            binary.push(Some(&[0, 0xff, 1])).unwrap();
            let array = binary.take().unwrap();
            let typed = array.as_binary::<i32>();
            assert!(typed.is_null(0));
            assert!(typed.is_valid(1));
            assert!(typed.value(1).is_empty());
            assert_eq!(typed.value(2), &[0, 0xff, 1]);
            assert_eq!(typed.value_offsets(), &[0, 0, 0, 3]);
            binary.recycle(array);
            assert_eq!(binary.values.as_ptr(), first);
            assert_eq!(binary.offsets.as_ptr(), offsets);
        }

        binary.push(Some(&vec![0; MAX_SPARE_BYTES + 1])).unwrap();
        let oversized = binary.take().unwrap();
        binary.recycle(oversized);
        assert_eq!(binary.values.capacity(), 0);
        let empty = binary.take().unwrap();
        assert_eq!(empty.as_binary::<i32>().value_offsets(), &[0]);
    }

    #[test]
    fn flag_batches_reset_validity_and_clear_null_value_bits() {
        let mut flags = Flags::<true>::allocate(128);
        for (len, pattern) in [
            (65, [None, Some(true), Some(false)]),
            (7, [None; 3]),
            (0, [None; 3]),
            (128, [Some(true); 3]),
        ] {
            for i in 0..len {
                flags.push(pattern[i % 3]).unwrap();
            }
            let array = flags.take().unwrap();
            let typed = array.as_boolean();
            assert_eq!(typed.len(), len);
            for i in 0..len {
                let expected = pattern[i % 3];
                assert_eq!(typed.is_valid(i), expected.is_some());
                assert_eq!(typed.value(i), expected.unwrap_or_default());
            }
            assert_eq!(
                typed.nulls().is_none(),
                len == 0 || !pattern.contains(&None)
            );
        }
    }

    #[test]
    fn dictionary_hash_collisions_preserve_first_occurrence_order() {
        let mut labels = Dict::<1, 1>::allocate(1);
        for (text, expected) in [
            ("alpha", 0),
            ("", 1),
            ("alpha\0", 2),
            ("alpha", 0),
            ("", 1),
            ("omega", 3),
            ("alpha\0", 2),
        ] {
            let key = labels.intern(text, 42).unwrap();
            assert_eq!(key, expected);
            labels.keys.add(Some(key));
        }
        let column = labels.take().unwrap();
        let dictionary = column.as_dictionary::<Int32Type>();
        assert_eq!(dictionary.keys().values().as_ref(), [0, 1, 2, 0, 1, 3, 2]);
        assert_eq!(
            dictionary.values().as_string::<i32>(),
            &StringArray::from(vec!["alpha", "", "alpha\0", "omega"])
        );
        assert_eq!(labels.intern("again", 42).unwrap(), 0);
    }

    #[test]
    fn a_completed_numeric_array_returns_its_allocation_to_the_producer() {
        let mut numbers = OptF64::allocate(8192);
        let pointer = numbers.values.as_ptr();
        for n in [8192usize, 7, 65, 8192] {
            for i in 0..n {
                let number = f64::from_bits(0x7ff8_0000_0000_0001 + i as u64);
                numbers.push((i % 2 == 1).then_some(number)).unwrap();
            }
            let array = numbers.take().unwrap();
            let typed = array.as_primitive::<Float64Type>();
            assert_eq!(typed.null_count(), n.div_ceil(2));
            assert_eq!(typed.value(0).to_bits(), 0);
            assert_eq!(typed.value(1).to_bits(), 0x7ff8_0000_0000_0002);
            numbers.recycle(array);
            assert_eq!(numbers.values.as_ptr(), pointer);
            assert_eq!(numbers.values.capacity(), 8192);
            assert!(numbers.values.is_empty());
        }
    }

    #[test]
    fn shared_names_are_deduplicated_by_text_and_reset_between_batches() {
        let mut dictionary = Shared::<3, 8, true>::allocate(8192);
        let repeated: Arc<str> = "repeated".into();
        for pass in 0..2 {
            dictionary.push(None).unwrap();
            dictionary.push(Some(&repeated)).unwrap();
            for i in 0..3000 {
                dictionary
                    .push(Some(&format!("{pass}/{i}").into()))
                    .unwrap();
                dictionary.push(Some(&repeated)).unwrap();
            }
            let duplicate = Arc::from("repeated");
            dictionary.push(Some(&duplicate)).unwrap();
            assert_eq!(Arc::strong_count(&duplicate), 1);
            let array = dictionary.take().unwrap();
            let dict = array.as_dictionary::<Int32Type>();
            assert_eq!(dict.values().len(), 3001);
            let values = dict
                .values()
                .as_any()
                .downcast_ref::<StringArray>()
                .unwrap();
            assert_eq!(values.value(0), "repeated");
            assert_eq!(values.value(1), format!("{pass}/0"));
            assert!(dict.is_null(0));
            assert_eq!(dict.keys().value(0), 0);
            for i in 0..3000 {
                assert_eq!(dict.key(2 + 2 * i), Some(i + 1));
                assert_eq!(dict.key(3 + 2 * i), Some(0));
            }
            assert_eq!(dict.key(6002), Some(0));
            assert_eq!(Arc::strong_count(&repeated), 1);
            dictionary.recycle(array);
        }
    }
}
