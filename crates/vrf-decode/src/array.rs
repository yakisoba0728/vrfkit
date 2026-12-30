#![forbid(unsafe_code)]

//! RepLayout dynamic arrays. A bounded field failure cannot invalidate a
//! previously read sibling. Callers can retain the prefix for diagnostics
//! or require unique, fully checked keys before projecting child rows.

use smallvec::SmallVec;
use std::fmt::Write;
use vrf_base::{BitSpan, Cursor};
pub use vrf_data::arrays::{
    ABILITY_CASTS as ABILITY_CASTS_SCHEMA, ABILITY_EFFECTS as ABILITY_EFFECTS_SCHEMA,
    COMBAT as COMBAT_ROUNDS_SCHEMA, COMBAT_1310 as COMBAT_ROUNDS_SCHEMA_1310,
    Schema as ArrayFieldSchema, life_changes as life_change_schema,
};

// The catalog owns the four member labels and their relative handles.
// Keep named views for callers that already know the parent RPC.
macro_rules! life_layouts {
    ($($name:ident = $slot:literal),+ $(,)?) => {
        $(
            pub static $name: std::sync::LazyLock<ArrayFieldSchema> =
                std::sync::LazyLock::new(|| *life_change_schema($slot).expect("measured life parent"));
        )+
    };
}

life_layouts! {
    LIFE_CHANGE_SECTION_SCHEMA = 0,
    LIFE_CHANGE_BY_SECTION_SCHEMA = 1,
    LIFE_CHANGE_DAMAGE_SCHEMA = 9,
    LIFE_CHANGE_DAMAGE_SCHEMA_1310 = 10,
    LIFE_CHANGE_TEMPORARY_DEATH_POINT_SCHEMA_1310 = 12,
}

pub const MAX_ELEMENTS: u32 = 4096;
pub const MAX_FIELDS_PER_ELEMENT: u32 = 128;
pub const MAX_RECURSION_DEPTH: u32 = 12;
pub const MAX_TOTAL_LEAVES: usize = 65536;
pub const MAX_TOTAL_PATH_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ArrayMember {
    pub depth: u32,
    pub handle: u32,
    pub bit_count: u32,
    pub is_array: bool,
    pub schema_name: Option<&'static str>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FlattenedField {
    /// Relative path, starting at the first array index.
    pub path: String,
    pub handle: u32,
    pub bit_count: u32,
    pub raw_bits: SmallVec<[u8; 16]>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ArrayDecodeStats {
    pub elements_decoded: u64,
    pub fields_emitted: u64,
    pub truncations: u64,
    pub errors: u64,
    pub unconsumed_nested_bits: u64,
    pub unconsumed_root_bits: u64,
    pub implicit_terminations: u64,
}

impl ArrayDecodeStats {
    pub fn merge_from(&mut self, other: &Self) {
        self.elements_decoded += other.elements_decoded;
        self.fields_emitted += other.fields_emitted;
        self.truncations += other.truncations;
        self.errors += other.errors;
        self.unconsumed_nested_bits += other.unconsumed_nested_bits;
        self.unconsumed_root_bits += other.unconsumed_root_bits;
        self.implicit_terminations += other.implicit_terminations;
    }

    pub fn is_clean(&self) -> bool {
        self.truncations
            | self.errors
            | self.unconsumed_nested_bits
            | self.unconsumed_root_bits
            | self.implicit_terminations
            == 0
    }
}

/// Reusable storage. Each walk borrows only the rows it wrote.
#[derive(Clone, Debug, Default)]
pub struct StructArrayDecoder {
    rows: Vec<FlattenedField>,
    path: String,
    touched: usize,
}

impl StructArrayDecoder {
    pub fn decode(
        &mut self,
        data: &[u8],
        bits: u32,
        schema: Option<&ArrayFieldSchema>,
        declared: &[Option<&str>],
        stats: &mut ArrayDecodeStats,
    ) -> &[FlattenedField] {
        let (n, _) = self.read::<false>((data, bits), schema, declared, stats, Mode::Salvage);
        &self.rows[..n]
    }

    /// Require a flat array with no implicit trailer. Inspect stats for
    /// residual bits or a missing terminator before accepting these leaves.
    pub fn decode_exact(
        &mut self,
        data: &[u8],
        bits: u32,
        declared: &[Option<&str>],
        stats: &mut ArrayDecodeStats,
    ) -> &[FlattenedField] {
        let (n, _) = self.read::<false>((data, bits), None, declared, stats, Mode::Exact);
        &self.rows[..n]
    }

    pub fn decode_unique(
        &mut self,
        data: &[u8],
        bits: u32,
        schema: Option<&ArrayFieldSchema>,
        declared: &[Option<&str>],
        stats: &mut ArrayDecodeStats,
    ) -> Option<&[FlattenedField]> {
        let mode = if schema.is_some() {
            Mode::Salvage
        } else {
            Mode::Exact
        };
        let (n, accepted) = self.read::<true>((data, bits), schema, declared, stats, mode);
        accepted.then_some(&self.rows[..n])
    }

    /// Reject duplicates, non-minimal control integers, dirty high bits and
    /// unsupported members. Inspect the member before descending into it.
    pub fn decode_checked(
        &mut self,
        data: &[u8],
        bits: u32,
        schema: Option<&ArrayFieldSchema>,
        declared: &[Option<&str>],
        stats: &mut ArrayDecodeStats,
        mut accept: impl FnMut(ArrayMember) -> bool,
    ) -> Option<&[FlattenedField]> {
        if !crate::is_zero_padded(data, bits) {
            stats.errors += 1;
            return None;
        }
        if bits == 0 {
            stats.implicit_terminations += 1;
            return None;
        }
        let mut local = ArrayDecodeStats::default();
        let (n, accepted) = self.read::<true>(
            (data, bits),
            schema,
            declared,
            &mut local,
            Mode::Check(&mut accept),
        );
        stats.merge_from(&local);
        (accepted && local.is_clean()).then_some(&self.rows[..n])
    }

    fn read<const UNIQUE: bool>(
        &mut self,
        input: (&[u8], u32),
        schema: Option<&ArrayFieldSchema>,
        declared: &[Option<&str>],
        stats: &mut ArrayDecodeStats,
        mode: Mode<'_>,
    ) -> (usize, bool) {
        if input.1 == 0 {
            return (0, true);
        }
        self.path.clear();
        let mut walk = Walk {
            rows: self,
            declared,
            stats,
            mode,
            objects: None,
            used: 0,
            remaining: Some(MAX_TOTAL_PATH_BYTES),
            refused: false,
        };
        walk.root::<UNIQUE>(input.0, input.1, schema);
        walk.rows.touched = walk.rows.touched.max(walk.used);
        (walk.used, !walk.refused)
    }

    /// Release large one-off paths and payloads, including those in slots
    /// left over from a longer walk preceding the most recent one.
    pub fn trim(&mut self) {
        if self.rows.capacity() > 2048 || self.path.capacity() > 256 {
            *self = Self::default();
        } else {
            for row in &mut self.rows[..self.touched] {
                if row.raw_bits.capacity() > 256 {
                    row.raw_bits = SmallVec::new();
                }
                if row.path.capacity() > 256 {
                    row.path = String::new();
                }
            }
            self.touched = 0;
        }
    }
}

pub fn decode_struct_array(
    data: &[u8],
    bits: u32,
    schema: Option<&ArrayFieldSchema>,
    declared: &[Option<&str>],
    stats: &mut ArrayDecodeStats,
) -> Vec<FlattenedField> {
    let mut scratch = StructArrayDecoder::default();
    scratch.decode(data, bits, schema, declared, stats);
    scratch.rows
}

pub fn decode_struct_array_exact(
    data: &[u8],
    bits: u32,
    declared: &[Option<&str>],
    stats: &mut ArrayDecodeStats,
) -> Vec<FlattenedField> {
    let mut scratch = StructArrayDecoder::default();
    scratch.decode_exact(data, bits, declared, stats);
    scratch.rows
}

pub fn decode_object_ref_array(data: &[u8], bits: u32) -> Vec<(u32, u32)> {
    decode_object_ref_array_with_stats(data, bits, &mut ArrayDecodeStats::default())
}

pub fn decode_object_ref_array_with_stats(
    data: &[u8],
    bits: u32,
    stats: &mut ArrayDecodeStats,
) -> Vec<(u32, u32)> {
    references::<false>(data, bits, stats).0
}

pub fn decode_unique_object_ref_array(
    data: &[u8],
    bits: u32,
    stats: &mut ArrayDecodeStats,
) -> Option<Vec<(u32, u32)>> {
    let (rows, unique) = references::<true>(data, bits, stats);
    unique.then_some(rows)
}

fn references<const UNIQUE: bool>(
    data: &[u8],
    bits: u32,
    stats: &mut ArrayDecodeStats,
) -> (Vec<(u32, u32)>, bool) {
    let mut ids = Vec::new();
    let mut walk = Walk {
        rows: &mut StructArrayDecoder::default(),
        declared: &[],
        stats,
        mode: Mode::Salvage,
        objects: Some(&mut ids),
        used: 0,
        remaining: None,
        refused: false,
    };
    walk.root::<UNIQUE>(data, bits, None);
    let unique = !walk.refused;
    (ids, unique)
}

enum Mode<'a> {
    Salvage,
    Exact,
    Check(&'a mut dyn FnMut(ArrayMember) -> bool),
}

enum Stop {
    Malformed,
    Implicit,
    Limit,
}

struct Walk<'a, 'check> {
    rows: &'a mut StructArrayDecoder,
    declared: &'a [Option<&'a str>],
    stats: &'a mut ArrayDecodeStats,
    mode: Mode<'check>,
    objects: Option<&'a mut Vec<(u32, u32)>>,
    used: usize,
    remaining: Option<usize>,
    refused: bool,
}

impl Walk<'_, '_> {
    fn root<const UNIQUE: bool>(
        &mut self,
        data: &[u8],
        bits: u32,
        schema: Option<&ArrayFieldSchema>,
    ) {
        match Cursor::with_bit_len(data, bits.into()) {
            Ok(input) => self.level::<UNIQUE>(input, schema, 0),
            Err(_) => self.stats.errors += 1,
        }
    }

    fn key(&self, r: &mut Cursor<'_>) -> Result<u32, Stop> {
        if matches!(self.mode, Mode::Check(_)) {
            r.read_minimal_int_packed()
                .ok()
                .flatten()
                .ok_or(Stop::Malformed)
        } else {
            r.packed().map_err(|_| Stop::Malformed)
        }
    }

    /// At either work limit, only a zero terminator may be consumed. A
    /// malformed next key counts as an error, while a valid nonzero key
    /// belongs to the unparsed suffix.
    fn next(&self, r: &mut Cursor<'_>, limit: bool) -> Result<Option<u32>, Stop> {
        if r.at_end() {
            return Err(Stop::Implicit);
        }
        if limit && self.key(&mut r.clone())? != 0 {
            return Err(Stop::Limit);
        }
        Ok(self.key(r)?.checked_sub(1))
    }

    fn level<const UNIQUE: bool>(
        &mut self,
        mut r: Cursor<'_>,
        schema: Option<&ArrayFieldSchema>,
        depth: u32,
    ) {
        let prefix = self.rows.path.len();
        match self.edits::<UNIQUE>(&mut r, schema, depth) {
            Err(Stop::Malformed) => self.stats.errors += 1,
            Err(Stop::Implicit) => self.stats.implicit_terminations += 1,
            Err(Stop::Limit) => {
                self.stats.truncations += 1;
                if self.objects.is_none() && !r.at_end() {
                    self.rows.path.push_str("._raw");
                    self.leaf(u32::MAX, r.remaining_span());
                }
            }
            Ok(()) if depth == 0 => self.stats.unconsumed_root_bits += r.remaining(),
            Ok(()) => self.stats.unconsumed_nested_bits += r.remaining(),
        }
        self.rows.path.truncate(prefix);
    }

    fn edits<const UNIQUE: bool>(
        &mut self,
        r: &mut Cursor<'_>,
        schema: Option<&ArrayFieldSchema>,
        depth: u32,
    ) -> Result<(), Stop> {
        let capacity = self.key(r)?;
        if capacity > MAX_ELEMENTS {
            return Err(Stop::Limit);
        }
        let mut seen = [0u64; 64];
        let mut edits = 0;
        let prefix = self.rows.path.len();
        while let Some(index) = self.next(r, edits == MAX_ELEMENTS)? {
            if index >= capacity {
                return Err(Stop::Malformed);
            }
            if UNIQUE {
                let bucket = &mut seen[(index / 64) as usize];
                let bit = 1u64 << (index % 64);
                self.refused |= *bucket & bit != 0;
                *bucket |= bit;
            }
            edits += 1;
            self.stats.elements_decoded += 1;
            if self.objects.is_none() && self.remaining.is_some() {
                let path = &mut self.rows.path;
                if index < 10 {
                    path.push('[');
                    path.push(char::from(b'0' + index as u8));
                    path.push(']');
                } else {
                    write!(path, "[{index}]").expect("string output");
                }
            }
            self.fields::<UNIQUE>(r, index, schema, depth)?;
            self.rows.path.truncate(prefix);
        }
        let trailer = match self.mode {
            Mode::Exact => false,
            Mode::Salvage => true,
            Mode::Check(_) => schema.is_some() && capacity != 0 && edits == 0,
        };
        if trailer && r.remaining() == 8 && self.key(&mut r.clone())? == 0 {
            r.skip_remaining();
        }
        Ok(())
    }

    fn fields<const UNIQUE: bool>(
        &mut self,
        r: &mut Cursor<'_>,
        index: u32,
        schema: Option<&ArrayFieldSchema>,
        depth: u32,
    ) -> Result<(), Stop> {
        // Common slots need one bit each. Keep sparse, arbitrarily large
        // handles bounded by the field count, never by their numeric value.
        let mut low = 0u64;
        let mut high = SmallVec::<[u32; MAX_FIELDS_PER_ELEMENT as usize]>::new();
        let mut first = true;
        let mut n = 0;
        loop {
            let limit = n == MAX_FIELDS_PER_ELEMENT;
            let (handle, bits) = if limit || matches!(self.mode, Mode::Check(_)) {
                // At the limit a nonzero handle belongs to the raw tail.
                // Checked walks also require minimal encodings for both keys.
                let Some(handle) = self.next(r, limit)? else {
                    break;
                };
                (handle, self.key(r)?)
            } else {
                if r.at_end() {
                    return Err(Stop::Implicit);
                }
                let Some(header) = r.read_packed_field_header().map_err(|_| Stop::Malformed)?
                else {
                    break;
                };
                header
            };
            let span = r.take(bits.into()).map_err(|_| Stop::Malformed)?;
            n += 1;
            if UNIQUE {
                if handle < 64 {
                    let bit = 1u64 << handle;
                    self.refused |= low & bit != 0;
                    low |= bit;
                } else if high.last().is_none_or(|&h| h < handle) {
                    high.push(handle);
                } else {
                    match high.binary_search(&handle) {
                        Ok(_) => self.refused = true,
                        Err(at) => high.insert(at, handle),
                    }
                }
            }
            if let Some(out) = self.objects.as_mut() {
                if span.is_empty() {
                    continue;
                }
                if !first {
                    self.stats.unconsumed_nested_bits += span.bit_len();
                    continue;
                }
                first = false;
                let mut value = span.cursor();
                if let Some(guid) = value.packed().ok().filter(|_| value.at_end()) {
                    out.push((index, guid));
                    self.stats.fields_emitted += 1;
                } else {
                    self.stats.errors += 1;
                }
            } else {
                self.member::<UNIQUE>(handle, span, schema, depth);
            }
        }
        Ok(())
    }

    fn member<const UNIQUE: bool>(
        &mut self,
        handle: u32,
        span: BitSpan<'_>,
        schema: Option<&ArrayFieldSchema>,
        depth: u32,
    ) {
        // Checked callbacks need the catalog label even if a live name
        // overrides it. Other walks can skip the leaf lookup on a hit.
        let (nested, schema_name, label) =
            match schema.and_then(|s| s.arrays.iter().find(|a| a.0 == handle)) {
                Some(&(_, name, child)) => (Some(child), Some(name), Some(name)),
                None => {
                    let declared = self.declared.get(handle as usize).copied().flatten();
                    let name = if declared.is_none() || matches!(self.mode, Mode::Check(_)) {
                        schema.and_then(|s| s.leaves.iter().find(|a| a.0 == handle).map(|a| a.1))
                    } else {
                        None
                    };
                    (None, name, declared.or(name))
                }
            };
        if let Mode::Check(accept) = &mut self.mode {
            if !accept(ArrayMember {
                depth,
                handle,
                bit_count: span.bit_len() as u32,
                is_array: nested.is_some(),
                schema_name,
            }) {
                self.refused = true;
                return;
            }
            if nested.is_some() && span.is_empty() {
                self.stats.implicit_terminations += 1;
            }
        }
        if nested.is_some() && span.is_empty() {
            return;
        }
        let child = nested.is_some() && depth + 1 < MAX_RECURSION_DEPTH;
        // Continue parsing every field after the output limit. No later
        // leaf may spend the exhausted label budget, even on scratch work.
        if self.remaining.is_none() {
            if child {
                self.level::<UNIQUE>(span.cursor(), nested, depth + 1);
            } else {
                self.stats.truncations += u64::from(nested.is_some());
            }
            return;
        }
        let path = &mut self.rows.path;
        let prefix = path.len();
        let minimum = prefix
            .saturating_add(1)
            .saturating_add(label.map_or(0, str::len));
        if !child && (self.used >= MAX_TOTAL_LEAVES || self.remaining.is_some_and(|n| minimum > n))
        {
            self.remaining = None;
            self.stats.truncations += 1 + u64::from(nested.is_some());
            return;
        }
        path.push('.');
        if let Some(label) = label {
            path.push_str(label);
        } else {
            write!(path, "_h{handle}").expect("string output");
        }
        if child {
            self.level::<UNIQUE>(span.cursor(), nested, depth + 1);
        } else {
            self.stats.truncations += u64::from(nested.is_some());
            self.leaf(handle, span);
        }
        self.rows.path.truncate(prefix);
    }

    fn leaf(&mut self, handle: u32, span: BitSpan<'_>) {
        let Some(budget) = self.remaining else { return };
        let path = &self.rows.path;
        if self.used >= MAX_TOTAL_LEAVES || path.len() > budget {
            self.remaining = None;
            self.stats.truncations += 1;
            return;
        }
        self.remaining = Some(budget - path.len());
        if self.used == self.rows.rows.len() {
            self.rows.rows.push(FlattenedField::default());
        }
        let field = &mut self.rows.rows[self.used];
        field.path.clone_from(path);
        field.handle = handle;
        field.bit_count = span.bit_len() as u32;
        field.raw_bits.resize(span.byte_len(), 0);
        span.copy_to(&mut field.raw_bits).expect("sized output");
        self.stats.fields_emitted += 1;
        self.used += 1;
    }
}
