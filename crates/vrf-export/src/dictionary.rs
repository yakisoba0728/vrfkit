//! `Dictionary<Int32, Utf8>` column builders.
//!
//! All three produce what arrow's `StringDictionaryBuilder` produces for the
//! same values: one dictionary entry per distinct string in first-occurrence
//! order, one key per row, a null key where the row is null. They differ only
//! in how a row finds its key, so the bytes written to Parquet are unchanged.
//!
//! - [`dict_strs`] hashes the string with a multiplicative hash, cheaper than
//!   arrow's for the short strings these columns hold.
//! - The `fields` and `checkpoint-context` features enable `dict_interned`
//!   and `dict_interned_opt`. Both first look up the address of the `Arc<str>`.
//!   A cache hit reuses the key after hashing a single `usize`. A miss
//!   falls back to a text lookup, so equal strings in different allocations
//!   share one dictionary entry even after eviction.
//!
//! The dictionary's value buffer is sized for the distinct values a column
//! can hold, `min(distinct, rows)`, not for one value per row.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::hash::{BuildHasherDefault, Hasher};
use std::sync::Arc;

use arrow_array::builder::StringBuilder;
use arrow_array::types::Int32Type;
use arrow_array::{DictionaryArray, Int32Array};
use arrow_buffer::{BooleanBuffer, NullBuffer};

use crate::ExportError;
use crate::schema::buffers::offset_overflow;

/// `rustc_hash`'s multiplier (2^64 / pi, rounded), the mixing rustc exercises.
const SEED: u64 = 0x51_7c_c1_b7_27_22_0a_95;

/// A fast, non-cryptographic hasher: the keys are this process's own
/// addresses and strings, so nothing needs to resist an adversary.
#[derive(Default)]
struct FxHasher(u64);

impl FxHasher {
    #[inline]
    fn add(&mut self, word: u64) {
        self.0 = (self.0.rotate_left(5) ^ word).wrapping_mul(SEED);
    }
}

impl Hasher for FxHasher {
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let mut rest = bytes;
        while let Some((chunk, tail)) = rest.split_first_chunk::<8>() {
            self.add(u64::from_le_bytes(*chunk));
            rest = tail;
        }
        if let Some((chunk, tail)) = rest.split_first_chunk::<4>() {
            self.add(u64::from(u32::from_le_bytes(*chunk)));
            rest = tail;
        }
        if let Some((chunk, tail)) = rest.split_first_chunk::<2>() {
            self.add(u64::from(u16::from_le_bytes(*chunk)));
            rest = tail;
        }
        if let Some(&byte) = rest.first() {
            self.add(u64::from(byte));
        }
    }

    #[inline]
    fn write_u8(&mut self, i: u8) {
        self.add(u64::from(i));
    }

    #[inline]
    fn write_usize(&mut self, i: usize) {
        self.add(i as u64);
    }

    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }
}

type FxMap<K> = HashMap<K, i32, BuildHasherDefault<FxHasher>>;

/// The dictionary under construction: its values, and each one's key by text.
struct Dictionary<'a> {
    keys: Vec<i32>,
    has_nulls: bool,
    values: StringBuilder,
    by_text: FxMap<&'a str>,
}

impl<'a> Dictionary<'a> {
    fn new(rows: usize, distinct: usize, bytes_per_value: usize) -> Self {
        let expected = distinct.min(rows);
        Self {
            keys: Vec::with_capacity(rows),
            has_nulls: false,
            values: StringBuilder::with_capacity(
                expected,
                expected.saturating_mul(bytes_per_value),
            ),
            by_text: FxMap::with_capacity_and_hasher(expected, BuildHasherDefault::default()),
        }
    }

    /// The key of `text`, adding it to the dictionary if it is new.
    #[inline]
    fn key_of(&mut self, text: &'a str) -> Result<i32, ExportError> {
        let next_key = self.by_text.len();
        match self.by_text.entry(text) {
            Entry::Occupied(entry) => Ok(*entry.get()),
            Entry::Vacant(entry) => {
                let key = i32::try_from(next_key).map_err(|_| offset_overflow())?;
                // Repeated strings have keys but no additional value bytes.
                if self.values.values_slice().len().saturating_add(text.len()) > i32::MAX as usize {
                    return Err(offset_overflow());
                }
                self.values.append_value(text);
                entry.insert(key);
                Ok(key)
            }
        }
    }

    #[inline]
    fn push_null(&mut self) {
        self.has_nulls = true;
        self.keys.push(-1);
    }

    fn finish(self) -> DictionaryArray<Int32Type> {
        let Self {
            mut keys,
            has_nulls,
            mut values,
            by_text,
        } = self;
        // The text index is no longer needed once every row has its key.
        drop(by_text);
        // A negative key cannot name a dictionary item. Pack the validity
        // bitmap only when required, restoring Arrow's zero at null keys.
        let nulls = has_nulls.then(|| {
            NullBuffer::new(BooleanBuffer::collect_bool(keys.len(), |i| {
                let key = keys[i];
                keys[i] = key.max(0);
                key >= 0
            }))
        });
        let keys = Int32Array::new(keys.into(), nulls);
        DictionaryArray::try_new(keys, Arc::new(values.finish()))
            .expect("every key was issued by the dictionary it indexes")
    }
}

/// A column of optional strings.
pub(crate) fn dict_strs<'a>(
    values: impl ExactSizeIterator<Item = Option<&'a str>>,
    distinct: usize,
    bytes_per_value: usize,
) -> Result<DictionaryArray<Int32Type>, ExportError> {
    let mut dictionary = Dictionary::new(values.len(), distinct, bytes_per_value);
    for value in values {
        match value {
            Some(text) => {
                let key = dictionary.key_of(text)?;
                dictionary.keys.push(key);
            }
            None => dictionary.push_null(),
        }
    }
    Ok(dictionary.finish())
}

#[cfg(any(feature = "fields", feature = "checkpoint-context"))]
/// A column of interned strings that is never null.
pub(crate) fn dict_interned<'a>(
    values: impl ExactSizeIterator<Item = &'a Arc<str>>,
    distinct: usize,
    bytes_per_value: usize,
) -> Result<DictionaryArray<Int32Type>, ExportError> {
    dict_interned_opt(values.map(Some), distinct, bytes_per_value)
}

#[cfg(any(feature = "fields", feature = "checkpoint-context"))]
/// A column of interned strings, null where `None`.
pub(crate) fn dict_interned_opt<'a>(
    values: impl ExactSizeIterator<Item = Option<&'a Arc<str>>>,
    distinct: usize,
    bytes_per_value: usize,
) -> Result<DictionaryArray<Int32Type>, ExportError> {
    let mut dictionary = Dictionary::new(values.len(), distinct, bytes_per_value);
    // A short direct-mapped cache for shared allocations. The borrowed
    // Arcs keep their non-null addresses live throughout the column. Zero
    // marks a cold slot. The high hash bits avoid allocator alignment.
    const SLOTS: usize = 1024;
    let mut cache = [(0usize, 0i32); SLOTS];
    for value in values {
        let Some(name) = value else {
            dictionary.push_null();
            continue;
        };
        let address = Arc::as_ptr(name).cast::<u8>() as usize;
        let index = (address as u64).wrapping_mul(SEED) >> (64 - SLOTS.ilog2());
        let entry = &mut cache[index as usize];
        if entry.0 != address {
            *entry = (address, dictionary.key_of(name)?);
        }
        dictionary.keys.push(entry.1);
    }
    Ok(dictionary.finish())
}

#[cfg(test)]
mod tests {
    use super::*;
    use arrow_array::Array;
    use arrow_array::builder::StringDictionaryBuilder;

    /// What arrow's own builder makes of `values`, the reference every case
    /// below must equal in keys, dictionary and nulls.
    fn reference(
        values: &[Option<&str>],
        distinct: usize,
        bytes: usize,
    ) -> DictionaryArray<Int32Type> {
        let mut builder = StringDictionaryBuilder::<Int32Type>::with_capacity(
            values.len(),
            distinct,
            values.len() * bytes,
        );
        builder.extend(values.iter().copied());
        builder.finish()
    }

    fn assert_same(actual: &DictionaryArray<Int32Type>, expected: &DictionaryArray<Int32Type>) {
        assert_eq!(actual.keys(), expected.keys());
        // Array equality ignores the backing values of null slots.
        assert_eq!(actual.keys().values(), expected.keys().values());
        assert_eq!(actual.values().to_data(), expected.values().to_data());
        assert_eq!(actual.nulls(), expected.nulls());
        assert_eq!(actual.data_type(), expected.data_type());
    }

    #[test]
    fn validity_at_word_boundaries_matches_arrow_builder() {
        for len in [0, 1, 7, 8, 9, 63, 64, 65, 127, 128, 129] {
            for pattern in [
                [None; 3],
                [Some(""), None, Some("b")],
                [None, Some(""), None],
                [Some("a"), Some("b"), Some("")],
            ] {
                let texts: Vec<_> = pattern.into_iter().cycle().take(len).collect();
                assert_same(
                    &dict_strs(texts.iter().copied(), 1, 1).unwrap(),
                    &reference(&texts, 1, 1),
                );
            }
        }
    }

    #[cfg(any(feature = "fields", feature = "checkpoint-context"))]
    fn interned_cases() -> Vec<Vec<Arc<str>>> {
        let shared: Arc<str> = Arc::from("shared");
        vec![
            vec![],
            vec![Arc::from("")],
            vec![shared.clone(); 16_401],
            vec![
                shared.clone(),
                shared,
                Arc::from("distinct allocation"),
                Arc::from("distinct allocation"),
                Arc::from(""),
                Arc::from(""),
                Arc::from("shared"),
                Arc::from("a\0b"),
                Arc::from("\u{03bb}"),
                Arc::from("\u{03bb}"),
                Arc::from("distinct allocation"),
            ],
            (0..513).map(|i| Arc::from(format!("unique-{i}"))).collect(),
        ]
    }

    /// Keys, dictionary and first-occurrence order match arrow's builder, for
    /// an empty column, runs, one string behind several allocations (one entry,
    /// not several), embedded NULs, non-ASCII and more distinct values than the
    /// capacity hint.
    #[test]
    #[cfg(any(feature = "fields", feature = "checkpoint-context"))]
    fn interned_columns_equal_arrow_builder() {
        for values in interned_cases() {
            let texts: Vec<Option<&str>> = values.iter().map(|v| Some(v.as_ref())).collect();
            let expected = reference(&texts, 256, 20);
            assert_same(&dict_interned(values.iter(), 256, 20).unwrap(), &expected);
            assert_same(
                &dict_interned_opt(values.iter().map(Some), 256, 20).unwrap(),
                &expected,
            );
            assert_same(
                &dict_strs(texts.iter().copied(), 256, 20).unwrap(),
                &expected,
            );
        }
    }

    /// Nulls anywhere, including first, last, adjacent and the whole column,
    /// leave the null slots' keys and the validity bitmap as arrow's builder
    /// does, and never enter the dictionary.
    #[test]
    #[cfg(any(feature = "fields", feature = "checkpoint-context"))]
    fn nulls_keep_arrow_builders_keys_and_validity() {
        let a: Arc<str> = Arc::from("a");
        let b: Arc<str> = Arc::from("b");
        let a_again: Arc<str> = Arc::from("a");
        let mut rows: Vec<Vec<Option<&Arc<str>>>> = vec![
            vec![None],
            vec![None, None, None],
            vec![
                None,
                Some(&a),
                None,
                Some(&b),
                Some(&b),
                None,
                Some(&a_again),
                None,
            ],
            vec![Some(&b), Some(&a), None],
        ];
        let many: Vec<Arc<str>> = (0..2049).map(|i| Arc::from(format!("v{i}"))).collect();
        let equal: Vec<Arc<str>> = (0..2049).map(|i| Arc::from(format!("v{i}"))).collect();
        let mut large: Vec<Option<&Arc<str>>> = Vec::new();
        for name in &many {
            large.push(None);
            large.push(Some(name));
            large.push(Some(name));
        }
        large.extend(many.iter().map(Some));
        large.extend(equal.iter().map(Some));
        rows.push(large);
        for values in rows {
            let texts: Vec<Option<&str>> = values.iter().map(|v| v.map(|s| s.as_ref())).collect();
            let expected = reference(&texts, 128, 30);
            assert_same(
                &dict_interned_opt(values.iter().copied(), 128, 30).unwrap(),
                &expected,
            );
            assert_same(
                &dict_strs(texts.iter().copied(), 128, 30).unwrap(),
                &expected,
            );
        }
    }

    /// The text-keyed builder alone, with the cases every feature compiles.
    #[test]
    fn strs_columns_equal_arrow_builder() {
        let columns: [&[Option<&str>]; 5] = [
            &[],
            &[Some("")],
            &[None, Some("b"), None, Some("a"), Some("b"), Some("")],
            &[None],
            &[
                Some("a\0b"),
                Some("\u{03bb}"),
                Some("\u{03bb}"),
                Some("a\0b"),
            ],
        ];
        for column in columns {
            let expected = reference(column, 8, 4);
            assert_same(&dict_strs(column.iter().copied(), 8, 4).unwrap(), &expected);
        }
        let all_null = dict_strs([None, None].into_iter(), 4, 4).unwrap();
        assert_eq!((all_null.values().len(), all_null.null_count()), (0, 2));
    }

    /// Rows past the capacity hint, and distinct values past `distinct`, grow
    /// the dictionary rather than fail.
    #[test]
    fn a_dictionary_larger_than_its_hint_still_matches() {
        let texts: Vec<String> = (0..3000).map(|i| format!("value-{}", i % 2500)).collect();
        let refs: Vec<Option<&str>> = texts.iter().map(|t| Some(t.as_str())).collect();
        assert_same(
            &dict_strs(refs.iter().copied(), 16, 1).unwrap(),
            &reference(&refs, 16, 1),
        );
    }
}
