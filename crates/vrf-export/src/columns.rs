#![forbid(unsafe_code)]

//! Append directly from packet borrows. A batch owns the final Arrow buffers,
//! so variable-width fields do not require a second, owned copy of the row.

use std::sync::Arc;

use arrow_array::builder::{BooleanBuilder, GenericByteBuilder, StringBuilder};
use arrow_array::types::{
    ArrowPrimitiveType, BinaryType, ByteArrayType, Float32Type, Float64Type, Int32Type, Int64Type,
    UInt8Type, UInt32Type, UInt64Type, Utf8Type,
};
use arrow_array::{ArrayRef, DictionaryArray, PrimitiveArray, RecordBatch};
use arrow_buffer::NullBufferBuilder;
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

pub(crate) struct Numbers<T: ArrowPrimitiveType, const NULLABLE: bool = false> {
    values: Vec<T::Native>,
    valid: NullBufferBuilder,
}

impl<T: ArrowPrimitiveType, const N: bool> Numbers<T, N> {
    #[inline]
    fn add(&mut self, value: Option<T::Native>) {
        if N {
            self.valid.append(value.is_some());
        }
        self.values.push(value.unwrap_or_default());
    }

    fn finish(&mut self) -> PrimitiveArray<T> {
        PrimitiveArray::new(std::mem::take(&mut self.values).into(), self.valid.finish())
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
            valid: NullBufferBuilder::new(rows),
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

pub(crate) struct Flags<const NULLABLE: bool = false>(BooleanBuilder);

impl<const N: bool> Column for Flags<N> {
    type Item<'a> = bool;

    fn field(name: &str) -> Field {
        Field::new(name, DataType::Boolean, N)
    }

    fn allocate(rows: usize) -> Self {
        Self(BooleanBuilder::with_capacity(rows))
    }

    #[inline]
    fn push(&mut self, value: Option<bool>) -> Result {
        debug_assert!(N || value.is_some());
        self.0.append_option(value);
        Ok(())
    }

    fn take(&mut self) -> Result<ArrayRef> {
        Ok(Arc::new(self.0.finish()))
    }
}

pub(crate) type Text = Bytes<Utf8Type>;
pub(crate) type OptText = Bytes<Utf8Type, true>;
pub(crate) type Binary = Bytes<BinaryType>;
pub(crate) type OptBinary = Bytes<BinaryType, true>;

pub(crate) struct Bytes<T: ByteArrayType, const NULLABLE: bool = false>(GenericByteBuilder<T>);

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
        Self(GenericByteBuilder::with_capacity(rows, rows))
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
        if let Some(value) = value {
            next_offset(
                self.0.values_slice().len(),
                AsRef::<[u8]>::as_ref(value).len(),
            )?;
            self.0.append_value(value);
        } else {
            self.0.append_null();
        }
        Ok(())
    }

    fn take(&mut self) -> Result<ArrayRef> {
        Ok(Arc::new(self.0.finish()))
    }
}

/// Shared paths stay live while the address cache is used. Strings with
/// equal contents in distinct allocations always go through the text map.
pub(crate) trait Label: AsRef<str> + 'static {
    const CACHE: usize;
    fn own(&self) -> Arc<str>;
}

impl Label for Arc<str> {
    const CACHE: usize = 1024;

    fn own(&self) -> Arc<str> {
        Arc::clone(self)
    }
}

impl Label for str {
    const CACHE: usize = 0;

    fn own(&self) -> Arc<str> {
        Arc::from(self)
    }
}

pub(crate) type Shared<const DISTINCT: usize, const SIZE: usize, const N: bool = false> =
    Labels<Arc<str>, DISTINCT, SIZE, N>;
pub(crate) type Dict<const DISTINCT: usize, const SIZE: usize, const N: bool = false> =
    Labels<str, DISTINCT, SIZE, N>;

pub(crate) struct Labels<S: Label + ?Sized, const D: usize, const B: usize, const N: bool> {
    keys: Numbers<Int32Type, N>,
    index: FxHashMap<Arc<str>, i32>,
    values: StringBuilder,
    cache: Box<[(usize, i32)]>,
    label: std::marker::PhantomData<fn(&S)>,
}

impl<S: Label + ?Sized, const D: usize, const B: usize, const N: bool> Labels<S, D, B, N> {
    #[inline]
    fn key(&mut self, label: &S) -> Result<i32> {
        let text = label.as_ref();
        let address = text.as_ptr() as usize;
        let slot = (address >> 4 ^ address >> 13) & (S::CACHE.wrapping_sub(1));
        if S::CACHE != 0 && self.cache[slot].0 == address {
            return Ok(self.cache[slot].1);
        }

        if let Some(&key) = self.index.get(text) {
            return Ok(key);
        }
        let key = i32::try_from(self.index.len()).map_err(|_| ExportError::offset())?;
        next_offset(self.values.values_slice().len(), text.len())?;
        self.values.append_value(text);
        self.index.insert(label.own(), key);
        if S::CACHE != 0 {
            // Only the canonical allocation retained by index may be cached.
            self.cache[slot] = (address, key);
        }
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
            values: StringBuilder::with_capacity(distinct, distinct * B),
            cache: vec![(0, 0); S::CACHE].into_boxed_slice(),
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
        self.cache.fill((0, 0));
        self.index.clear();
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
            dictionary.push(Some(&Arc::from("repeated"))).unwrap();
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
