//! RepLayout DynamicArray decoder -- parses nested struct arrays from raw bits.
//!
//! ```text
//! elementCount = IntPacked
//! loop: encodedIndex = IntPacked       // 0 ends the array; index = encoded - 1
//!   loop: encodedHandle = IntPacked    // 0 ends the element; handle = encoded - 1
//!         payloadBits = IntPacked, then that many bits (a nested array when
//!         the schema says so)
//! ```
//!
//! Each level allows [`MAX_ELEMENTS`] (4096) elements and up to
//! [`MAX_FIELDS_PER_ELEMENT`] (128) fields per element. At a count limit,
//! the struct walker emits any excess as a `._raw` tail. At
//! [`MAX_RECURSION_DEPTH`] (12), a nested container becomes a single leaf.
//! These leaves also count toward [`MAX_TOTAL_LEAVES`] and
//! [`MAX_TOTAL_PATH_BYTES`]. Exceeding either output limit stops emission
//! for the whole walk. Keep the original bits whenever a walk is incomplete.
//!
//! One [`FlattenedField`] per leaf, with a path such as
//! `Rounds[3].Reports[1].DamageDealt`, or `Rounds[0]._h18` where no name is known.

mod schema;
pub(crate) use schema::TEMPORARY;

use smallvec::SmallVec;
use vrf_bitio::BitReader;

pub use schema::{
    ABILITY_CASTS_SCHEMA, ABILITY_EFFECTS_SCHEMA, ArrayFieldSchema, COMBAT_ROUNDS_SCHEMA,
    COMBAT_ROUNDS_SCHEMA_1310, LIFE_CHANGE_BY_SECTION_SCHEMA, LIFE_CHANGE_DAMAGE_SCHEMA,
    LIFE_CHANGE_DAMAGE_SCHEMA_1310, LIFE_CHANGE_SECTION_SCHEMA,
    LIFE_CHANGE_TEMPORARY_DEATH_POINT_SCHEMA_1310,
};

/// Maximum number of elements per array level.
pub const MAX_ELEMENTS: u32 = 4096;
/// Maximum number of fields per struct element.
pub const MAX_FIELDS_PER_ELEMENT: u32 = 128;
/// Maximum recursion depth for nested arrays.
pub const MAX_RECURSION_DEPTH: u32 = 12;
/// Maximum leaves one struct-array decode emits across every level (real data
/// peaks in the hundreds). Past it leaves are dropped and counted as one
/// truncation, bounding the output of a payload that nests many full levels.
pub const MAX_TOTAL_LEAVES: usize = 65_536;

/// Combined UTF-8 bytes of all emitted paths, including indices and separators.
/// The first leaf that would exceed either output limit ends emission for
/// this walk and counts one truncation. Framing and error counting continue.
pub const MAX_TOTAL_PATH_BYTES: usize = 16 * 1024 * 1024;

/// A field window before a checked walk decides whether to descend.
/// All handles address the enclosing declaration group. The schema's path
/// labels can differ from the wire names (for example, Blueprint suffixes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct ArrayMember {
    /// Zero at the outer array.
    pub depth: u32,
    pub handle: u32,
    pub bit_count: u32,
    pub is_array: bool,
    pub schema_name: Option<&'static str>,
}

enum Policy<'a> {
    Exact,
    Standard,
    Checked(&'a mut dyn FnMut(ArrayMember) -> bool),
}

/// A single flattened field emitted from array decoding.
#[derive(Debug, Clone, Default)]
pub struct FlattenedField {
    /// Dotted path from the array root, e.g. `"[2].Reports[1].DamageDealt"`; the
    /// caller prepends the parent field name.
    pub path: String,
    /// Handle of the leaf field within its containing struct.
    pub handle: u32,
    /// Number of payload bits.
    pub bit_count: u32,
    /// Raw payload bytes (ceil(bit_count/8) bytes); most leaves stay inline.
    pub raw_bits: SmallVec<[u8; 16]>,
}

/// Statistics from one array decode pass.
#[derive(Debug, Clone, Default)]
pub struct ArrayDecodeStats {
    /// Total elements decoded across all array levels.
    pub elements_decoded: u64,
    /// Total leaf fields emitted.
    pub fields_emitted: u64,
    /// Number of times a count, depth or output limit was hit.
    pub truncations: u64,
    /// Read failures, invalid indices, payload overruns or invalid NetGUIDs.
    pub errors: u64,
    /// Declared bits inside a nested window the walk stepped past: what a nested
    /// array left in its window, and every object-reference field after an
    /// element's first. A tally, not an error.
    pub unconsumed_nested_bits: u64,
    /// Bits left in the root window after the index terminator, including a
    /// nonzero trailer. An abandoned tail does not count again here.
    pub unconsumed_root_bits: u64,
    /// Times an element or array level ended at EOF instead of its explicit `0`
    /// terminator: the only sign a payload cut short is not a complete one.
    pub implicit_terminations: u64,
}

impl ArrayDecodeStats {
    /// Add every counter of `other` into `self`. No `..` in the destructure, so
    /// a new field does not compile until it is summed here.
    pub fn merge_from(&mut self, other: &Self) {
        let Self {
            elements_decoded,
            fields_emitted,
            truncations,
            errors,
            unconsumed_nested_bits,
            unconsumed_root_bits,
            implicit_terminations,
        } = other;
        self.elements_decoded += elements_decoded;
        self.fields_emitted += fields_emitted;
        self.truncations += truncations;
        self.errors += errors;
        self.unconsumed_nested_bits += unconsumed_nested_bits;
        self.unconsumed_root_bits += unconsumed_root_bits;
        self.implicit_terminations += implicit_terminations;
    }

    /// Whether a walk recorded none of the five failure shapes: measured routes
    /// emit typed children only from a clean walk. No `..` in the destructure,
    /// so a new field must be classified as work (`_`) or failure first.
    #[must_use]
    pub fn is_clean(&self) -> bool {
        let Self {
            elements_decoded: _,
            fields_emitted: _,
            truncations,
            errors,
            unconsumed_nested_bits,
            unconsumed_root_bits,
            implicit_terminations,
        } = self;
        *truncations == 0
            && *errors == 0
            && *unconsumed_nested_bits == 0
            && *unconsumed_root_bits == 0
            && *implicit_terminations == 0
    }
}

/// Decode a DynamicArray of structs from raw bits into flattened leaves.
///
/// `schema` says which handles at each depth are themselves arrays; `None`
/// emits every field as a leaf. `declared[h]` is the name the REPLAY declares
/// for handle `h` (`&[]` when there is none). A leaf is labelled declaration ->
/// schema -> `_h{handle}`, a container by the schema alone.
pub fn decode_struct_array(
    data: &[u8],
    bit_count: u32,
    schema: Option<&ArrayFieldSchema>,
    declared: &[Option<&str>],
    stats: &mut ArrayDecodeStats,
) -> Vec<FlattenedField> {
    let mut decoder = StructArrayDecoder::for_single_walk(bit_count);
    decoder.decode(data, bit_count, schema, declared, stats);
    decoder.fields
}

/// Walk a flat struct array without accepting the optional trailer. Remaining
/// bits are reported in `unconsumed_root_bits`; callers must check every
/// counter before accepting the leaves.
pub fn decode_struct_array_exact(
    data: &[u8],
    bit_count: u32,
    declared: &[Option<&str>],
    stats: &mut ArrayDecodeStats,
) -> Vec<FlattenedField> {
    let mut decoder = StructArrayDecoder::for_single_walk(bit_count);
    decoder.decode_exact(data, bit_count, declared, stats);
    decoder.fields
}

/// Reusable backing storage for independent struct-array walks. Only the
/// returned slice belongs to the current walk. Use [`Self::trim`] after
/// consuming it to limit retained memory between inputs.
#[derive(Default, Debug, Clone)]
pub struct StructArrayDecoder {
    fields: Vec<FlattenedField>,
    path: String,
    /// Longest prefix written since the last trim.
    dirty_end: usize,
}

impl StructArrayDecoder {
    fn for_single_walk(bit_count: u32) -> Self {
        if bit_count == 0 {
            return Self::default();
        }
        Self {
            fields: Vec::with_capacity(32),
            path: String::with_capacity(64),
            dirty_end: 0,
        }
    }

    /// Like [`decode_struct_array`], borrowing the results until the next call.
    pub fn decode(
        &mut self,
        data: &[u8],
        bit_count: u32,
        schema: Option<&ArrayFieldSchema>,
        declared: &[Option<&str>],
        stats: &mut ArrayDecodeStats,
    ) -> &[FlattenedField] {
        self.walk::<false>(data, bit_count, schema, declared, stats, Policy::Standard)
            .0
    }

    /// Like [`decode_struct_array_exact`], with the same counter requirements.
    pub fn decode_exact(
        &mut self,
        data: &[u8],
        bit_count: u32,
        declared: &[Option<&str>],
        stats: &mut ArrayDecodeStats,
    ) -> &[FlattenedField] {
        self.walk::<false>(data, bit_count, None, declared, stats, Policy::Exact)
            .0
    }

    /// Check wire keys before projecting an array into uniquely indexed rows.
    /// With a schema this follows [`Self::decode`] (including nested arrays
    /// and optional zero trailers). With `None` it follows [`Self::decode_exact`].
    ///
    /// Returns `None` if the walk encounters a repeated index in one array
    /// or a repeated handle in one element. The walk still counts the leaves
    /// it emits. Check [`ArrayDecodeStats::is_clean`] even for `Some`. Framing
    /// errors and per-level count or depth limits can hide duplicates.
    pub fn decode_unique(
        &mut self,
        data: &[u8],
        bit_count: u32,
        schema: Option<&ArrayFieldSchema>,
        declared: &[Option<&str>],
        stats: &mut ArrayDecodeStats,
    ) -> Option<&[FlattenedField]> {
        let policy = if schema.is_some() {
            Policy::Standard
        } else {
            Policy::Exact
        };
        let (fields, refused) = self.walk::<true>(data, bit_count, schema, declared, stats, policy);
        (!refused).then_some(fields)
    }

    /// Validate every field against its live declarations *before* descending
    /// or labelling it. `accept` receives both leaves and containers, including
    /// zero-bit windows. Rejecting a member skips its whole window and withholds
    /// the entire result. Keep the original parent on any refusal.
    ///
    /// Unlike the salvage walkers, this also requires exact zero-padded
    /// storage, nonempty root and nested windows, minimal IntPacked
    /// headers and explicit terminators. With a schema only an unchanged
    /// nonempty array can have an extra zero byte after its index terminator.
    /// Without one the walk is flat and accepts no trailing bits.
    ///
    /// A return value of `None` covers a declaration refusal,
    /// a repeated key or a framing error. The first two can have clean framing.
    /// Counters accumulate as on [`Self::decode_unique`].
    pub fn decode_checked(
        &mut self,
        data: &[u8],
        bit_count: u32,
        schema: Option<&ArrayFieldSchema>,
        declared: &[Option<&str>],
        stats: &mut ArrayDecodeStats,
        mut accept: impl FnMut(ArrayMember) -> bool,
    ) -> Option<&[FlattenedField]> {
        if !crate::wire::is_zero_padded(data, bit_count) {
            stats.errors += 1;
            return None;
        }
        if bit_count == 0 {
            stats.implicit_terminations += 1;
            return None;
        }
        let mut walk = ArrayDecodeStats::default();
        let (fields, refused) = self.walk::<true>(
            data,
            bit_count,
            schema,
            declared,
            &mut walk,
            Policy::Checked(&mut accept),
        );
        stats.merge_from(&walk);
        (!refused && walk.is_clean()).then_some(fields)
    }

    fn walk<const UNIQUE: bool>(
        &mut self,
        data: &[u8],
        bit_count: u32,
        schema: Option<&ArrayFieldSchema>,
        declared: &[Option<&str>],
        stats: &mut ArrayDecodeStats,
        policy: Policy<'_>,
    ) -> (&[FlattenedField], bool) {
        if bit_count == 0 {
            return (&[], false);
        }
        self.path.clear();
        let mut sink = StructSink::<UNIQUE> {
            refused: false,
            policy,
            declared,
            schema,
            depth: 0,
            path: &mut self.path,
            output: &mut self.fields,
            used: 0,
            path_bytes_left: Some(MAX_TOTAL_PATH_BYTES),
        };
        walk_root(data, bit_count, &mut sink, stats);
        let StructSink { used, refused, .. } = sink;
        self.dirty_end = self.dirty_end.max(used);
        (&self.fields[..used], refused)
    }

    /// Release outliers before retaining this decoder between packets.
    /// Keep at most 2,048 slots, with paths and payloads up to 256 bytes each.
    pub fn trim(&mut self) {
        const MAX_SLOTS: usize = 2048;
        const MAX_BYTES: usize = 256;
        if self.fields.capacity() > MAX_SLOTS || self.path.capacity() > MAX_BYTES {
            *self = Self::default();
            return;
        }
        // A short walk may have followed a long one without a trim in
        // between. Check every touched slot, and leave older ones alone.
        for field in &mut self.fields[..self.dirty_end] {
            if field.path.capacity() > MAX_BYTES {
                field.path = String::new();
            }
            if field.raw_bits.capacity() > MAX_BYTES {
                field.raw_bits = SmallVec::new();
            }
        }
        self.dirty_end = 0;
    }
}

/// Decode a RepLayout dynamic array of object references (`TArray<UObject*>`)
/// into `(wire index, NetGUID)` pairs, without diagnostics.
///
/// `MultiItemSlot.MultiContents` (`TArray<AAresItem*>`) is this shape: one
/// field per element holding the item actor's NetGUID as one IntPacked.
/// Malformed input returns what was decoded so far.
pub fn decode_object_ref_array(data: &[u8], bit_count: u32) -> Vec<(u32, u32)> {
    decode_object_ref_array_with_stats(data, bit_count, &mut ArrayDecodeStats::default())
}

/// [`decode_object_ref_array`] with every partial or malformed path counted in
/// `stats`. Pairs, not a dense `Vec`: the array is delta-replicated per element,
/// so the wire index is the only thing that says which slot a GUID belongs in.
///
/// An element's first populated field is its NetGUID, whether or not it
/// decodes; later fields go to `unconsumed_nested_bits` (none in 273,386 real
/// elements), and a zero-width field is skipped untallied.
pub fn decode_object_ref_array_with_stats(
    data: &[u8],
    bit_count: u32,
    stats: &mut ArrayDecodeStats,
) -> Vec<(u32, u32)> {
    object_refs::<false>(data, bit_count, stats).output
}

/// Like [`decode_object_ref_array_with_stats`], returning `None` if the walk
/// encounters repeated element indices or repeated handles within an element.
/// Check [`ArrayDecodeStats::is_clean`] even for `Some` since an incomplete
/// walk can miss duplicates.
pub fn decode_unique_object_ref_array(
    data: &[u8],
    bit_count: u32,
    stats: &mut ArrayDecodeStats,
) -> Option<Vec<(u32, u32)>> {
    let sink = object_refs::<true>(data, bit_count, stats);
    (!sink.duplicate).then_some(sink.output)
}

fn object_refs<const UNIQUE: bool>(
    data: &[u8],
    bit_count: u32,
    stats: &mut ArrayDecodeStats,
) -> ObjectSink<UNIQUE> {
    let mut sink = ObjectSink {
        duplicate: false,
        item: None,
        output: Vec::new(),
    };
    walk_root(data, bit_count, &mut sink, stats);
    sink
}

/// What each walker does where the two differ; the framing loops are shared.
trait Sink {
    const CHECK_DUPLICATES: bool;
    fn record_duplicate(&mut self);
    fn canonical(&self) -> bool {
        false
    }
    /// Whether an index terminator may carry the optional trailer.
    fn trailer(&self, count: u32, elements: u32) -> bool;
    /// The rest of the stream after a limit hit: kept or skipped.
    fn keep_tail(&mut self, reader: &mut BitReader<'_>, stats: &mut ArrayDecodeStats);
    /// One element, around `walk_fields`; returns whether it closed.
    fn element(
        &mut self,
        index: u32,
        reader: &mut BitReader<'_>,
        stats: &mut ArrayDecodeStats,
    ) -> bool;
    /// One present field, `sub` being exactly its possibly empty payload window.
    fn field(&mut self, handle: u32, sub: BitReader<'_>, stats: &mut ArrayDecodeStats);
}

fn walk_root(data: &[u8], bit_count: u32, sink: &mut impl Sink, stats: &mut ArrayDecodeStats) {
    let Ok(mut reader) = BitReader::with_bit_len(data, u64::from(bit_count)) else {
        stats.errors += 1;
        return;
    };
    walk_array(&mut reader, sink, stats);
    stats.unconsumed_root_bits += reader.bits_remaining();
}

// A checked walk never accepts an overlong key or width, including in
// either terminator at the per-level limit. Salvage keeps its old grammar.
fn key(reader: &mut BitReader<'_>, canonical: bool) -> Result<u32, ()> {
    if canonical {
        reader.read_minimal_int_packed().ok().flatten().ok_or(())
    } else {
        reader.read_int_packed().map_err(|_| ())
    }
}

fn header(reader: &mut BitReader<'_>, canonical: bool) -> Result<Option<(u32, u32)>, ()> {
    if !canonical {
        return reader.read_packed_field_header().map_err(|_| ());
    }
    let Some(handle) = key(reader, true)?.checked_sub(1) else {
        return Ok(None);
    };
    Ok(Some((handle, key(reader, true)?)))
}

/// Abandoning an array level consumes its remaining bits so the caller's
/// residual tally never counts the same stop twice.
fn walk_array<S: Sink>(reader: &mut BitReader<'_>, sink: &mut S, stats: &mut ArrayDecodeStats) {
    let canonical = sink.canonical();
    let Ok(element_count) = key(reader, canonical) else {
        stats.errors += 1;
        reader.skip_remaining();
        return;
    };
    if element_count > MAX_ELEMENTS {
        stats.truncations += 1;
        sink.keep_tail(reader, stats);
        return;
    }
    // A sparse delta can visit any index below the declared capacity.
    let mut seen = [0u64; (MAX_ELEMENTS as usize).div_ceil(64)];
    for elements_seen in 0..=MAX_ELEMENTS {
        if reader.at_end() {
            stats.implicit_terminations += 1;
            return;
        }
        // At the limit only the index terminator is still read.
        let encoded_index = if elements_seen < MAX_ELEMENTS {
            key(reader, canonical)
        } else {
            match take_zero_int_packed(reader, canonical) {
                Ok(true) => Ok(0),
                Ok(false) => {
                    stats.truncations += 1;
                    sink.keep_tail(reader, stats);
                    return;
                }
                Err(err) => Err(err),
            }
        };
        let Ok(encoded_index) = encoded_index else {
            stats.errors += 1;
            reader.skip_remaining();
            return;
        };
        if encoded_index == 0 {
            if sink.trailer(element_count, elements_seen) {
                consume_optional_trailing_int_packed(reader, stats);
            }
            return;
        }
        let index = encoded_index - 1;
        if index >= element_count {
            stats.errors += 1;
            reader.skip_remaining();
            return;
        }
        if S::CHECK_DUPLICATES {
            let word = &mut seen[(index / 64) as usize];
            let mask = 1u64 << (index % 64);
            if *word & mask != 0 {
                sink.record_duplicate();
            }
            *word |= mask;
        }
        stats.elements_decoded += 1;
        // An element that did not close has tallied why; reading on would count
        // the same bits again.
        if !sink.element(index, reader, stats) {
            reader.skip_remaining();
            return;
        }
    }
}

/// One element's fields. Returns whether it closed on its zero handle; every
/// other exit has moved a counter first.
fn walk_fields<S: Sink>(
    reader: &mut BitReader<'_>,
    sink: &mut S,
    stats: &mut ArrayDecodeStats,
) -> bool {
    // Handles can span u32. Bound storage by field count and keep it sorted.
    // The usual ascending sequence only needs to append.
    let mut seen = SmallVec::<[u32; MAX_FIELDS_PER_ELEMENT as usize]>::new();
    for field_idx in 0..=MAX_FIELDS_PER_ELEMENT {
        if reader.at_end() {
            stats.implicit_terminations += 1;
            return false;
        }
        if field_idx == MAX_FIELDS_PER_ELEMENT {
            match take_zero_int_packed(reader, sink.canonical()) {
                Ok(true) => return true,
                Ok(false) => {
                    stats.truncations += 1;
                    sink.keep_tail(reader, stats);
                }
                Err(_) => stats.errors += 1,
            }
            return false;
        }
        let (handle, payload_bits) = match header(reader, sink.canonical()) {
            Ok(Some(header)) => header,
            Ok(None) => return true,
            Err(_) => {
                stats.errors += 1;
                return false;
            }
        };
        // Fails only on a payload past the stream: the lost leaves are an
        // error. `sub_reader` advances the parent past the whole window.
        let Ok(sub) = reader.sub_reader(u64::from(payload_bits)) else {
            stats.errors += 1;
            reader.skip_remaining();
            return false;
        };
        if S::CHECK_DUPLICATES {
            if seen.last().is_some_and(|&prev| prev >= handle) {
                match seen.binary_search(&handle) {
                    Ok(_) => sink.record_duplicate(),
                    Err(at) => seen.insert(at, handle),
                }
            } else {
                seen.push(handle);
            }
        }
        sink.field(handle, sub, stats);
    }
    false
}

/// Only a single zero octet is a trailer. Leave other complete values
/// for the residual count and record a truncated IntPacked as an error.
fn consume_optional_trailing_int_packed(reader: &mut BitReader<'_>, stats: &mut ArrayDecodeStats) {
    if reader.bits_remaining() == 8 && take_zero_int_packed(reader, false).is_err() {
        stats.errors += 1;
        reader.skip_remaining();
    }
}

/// Consume the next IntPacked only if it is `0`: `Ok(true)` when it was, and
/// `Ok(false)` or `Err` with the reader untouched.
fn take_zero_int_packed(reader: &mut BitReader<'_>, canonical: bool) -> Result<bool, ()> {
    let mut probe = reader.clone();
    let zero = key(&mut probe, canonical)? == 0;
    if zero {
        *reader = probe;
    }
    Ok(zero)
}

/// The struct walker: one leaf per field, recursing into the schema's nested
/// arrays, with the path built in one reused buffer.
struct StructSink<'a, 'd, 'v, const UNIQUE: bool> {
    refused: bool,
    policy: Policy<'v>,
    /// Names the REPLAY declares for this group's handles, indexed by handle.
    declared: &'a [Option<&'d str>],
    schema: Option<&'a ArrayFieldSchema>,
    depth: u32,
    path: &'a mut String,
    output: &'a mut Vec<FlattenedField>,
    /// Previous calls may have left more rows in the vector.
    used: usize,
    /// None after either output limit has counted its truncation.
    path_bytes_left: Option<usize>,
}

impl<const UNIQUE: bool> StructSink<'_, '_, '_, UNIQUE> {
    /// Push `sub`'s bits as one leaf at `.<label>`.
    fn emit(
        &mut self,
        stats: &mut ArrayDecodeStats,
        handle: u32,
        mut sub: BitReader<'_>,
        label: impl FnOnce(&mut String),
    ) {
        let Some(remaining) = self.path_bytes_left else {
            return;
        };
        let prefix_len = self.path.len();
        self.path.push('.');
        label(self.path);
        if self.used >= MAX_TOTAL_LEAVES || self.path.len() > remaining {
            self.path.truncate(prefix_len);
            self.path_bytes_left = None;
            stats.truncations += 1;
            return;
        }
        self.path_bytes_left = Some(remaining - self.path.len());
        let bit_count = sub.bits_remaining();
        if self.output.len() == self.used {
            self.output.push(FlattenedField::default());
        }
        let field = &mut self.output[self.used];
        field.path.clone_from(self.path);
        field.handle = handle;
        field.bit_count = bit_count as u32;
        field.raw_bits.resize((bit_count as usize).div_ceil(8), 0);
        // The copy also overwrites any padding in the last reused byte.
        let _ = sub.copy_bits_to(&mut field.raw_bits, bit_count);
        self.used += 1;
        stats.fields_emitted += 1;
        self.path.truncate(prefix_len);
    }
}

impl<const UNIQUE: bool> Sink for StructSink<'_, '_, '_, UNIQUE> {
    const CHECK_DUPLICATES: bool = UNIQUE;

    fn record_duplicate(&mut self) {
        self.refused = true;
    }

    fn canonical(&self) -> bool {
        matches!(self.policy, Policy::Checked(_))
    }

    fn trailer(&self, count: u32, elements: u32) -> bool {
        match self.policy {
            Policy::Exact => false,
            Policy::Standard => true,
            Policy::Checked(_) => self.schema.is_some() && count != 0 && elements == 0,
        }
    }

    /// Everything left, as one `._raw` leaf.
    fn keep_tail(&mut self, reader: &mut BitReader<'_>, stats: &mut ArrayDecodeStats) {
        let remaining = reader.bits_remaining();
        if remaining != 0 {
            if let Ok(tail) = reader.sub_reader(remaining) {
                self.emit(stats, u32::MAX, tail, |path| path.push_str("_raw"));
            }
        }
    }

    fn element(
        &mut self,
        index: u32,
        reader: &mut BitReader<'_>,
        stats: &mut ArrayDecodeStats,
    ) -> bool {
        let prefix_len = self.path.len();
        self.path.push('[');
        crate::format::push_u32(self.path, index);
        self.path.push(']');
        let closed = walk_fields(reader, self, stats);
        self.path.truncate(prefix_len);
        closed
    }

    fn field(&mut self, handle: u32, mut sub: BitReader<'_>, stats: &mut ArrayDecodeStats) {
        let schema = self.schema;
        let nested = schema.and_then(|s| s.sub_array(handle));
        if let Policy::Checked(accept) = &mut self.policy {
            if !accept(ArrayMember {
                depth: self.depth,
                handle,
                bit_count: sub.bits_remaining() as u32,
                is_array: nested.is_some(),
                schema_name: schema.and_then(|s| s.field_name(handle)),
            }) {
                self.refused = true;
                return;
            }
            if nested.is_some() && sub.at_end() {
                stats.implicit_terminations += 1;
            }
        }
        // An empty container has no array to walk; an empty leaf still exists.
        if nested.is_some() && sub.at_end() {
            return;
        }
        if nested.is_some() && self.depth + 1 < MAX_RECURSION_DEPTH {
            let prefix_len = self.path.len();
            self.path.push('.');
            push_label(self.path, &[], schema, handle);
            self.schema = nested;
            self.depth += 1;
            walk_array(&mut sub, self, stats);
            self.depth -= 1;
            self.schema = schema;
            self.path.truncate(prefix_len);
            // The parent is aligned past the window whatever the child read.
            stats.unconsumed_nested_bits += sub.bits_remaining();
            return;
        }
        // A container past the depth limit is kept as one leaf.
        stats.truncations += u64::from(nested.is_some());
        let declared = if nested.is_some() { &[] } else { self.declared };
        self.emit(stats, handle, sub, |path| {
            push_label(path, declared, schema, handle)
        });
    }
}

/// The object-reference walker. `item` is `None` until an element's first
/// populated field, then that field's NetGUID if it decoded.
struct ObjectSink<const UNIQUE: bool> {
    duplicate: bool,
    item: Option<Option<u32>>,
    output: Vec<(u32, u32)>,
}

impl<const UNIQUE: bool> Sink for ObjectSink<UNIQUE> {
    const CHECK_DUPLICATES: bool = UNIQUE;

    fn record_duplicate(&mut self) {
        self.duplicate = true;
    }

    fn trailer(&self, _: u32, _: u32) -> bool {
        true
    }

    fn keep_tail(&mut self, reader: &mut BitReader<'_>, _: &mut ArrayDecodeStats) {
        reader.skip_remaining();
    }

    fn element(
        &mut self,
        index: u32,
        reader: &mut BitReader<'_>,
        stats: &mut ArrayDecodeStats,
    ) -> bool {
        self.item = None;
        let closed = walk_fields(reader, self, stats);
        // Kept even when the element did not close.
        if let Some(Some(guid)) = self.item {
            self.output.push((index, guid));
            stats.fields_emitted += 1;
        }
        closed
    }

    fn field(&mut self, _: u32, mut sub: BitReader<'_>, stats: &mut ArrayDecodeStats) {
        // Empty fields do not encode a NetGUID or claim the item's slot.
        if sub.at_end() {
            return;
        }
        if self.item.is_some() {
            stats.unconsumed_nested_bits += sub.bits_remaining();
            return;
        }
        let guid = sub.read_int_packed().ok().filter(|_| sub.at_end());
        stats.errors += u64::from(guid.is_none());
        self.item = Some(guid);
    }
}

/// Nested handles share the enclosing group's declarations. Only container
/// path segments use schema labels even when a live declaration differs.
fn push_label(
    path: &mut String,
    declared: &[Option<&str>],
    schema: Option<&ArrayFieldSchema>,
    handle: u32,
) {
    let declared = declared.get(handle as usize).copied().flatten();
    match declared.or_else(|| schema.and_then(|s| s.field_name(handle))) {
        Some(name) => path.push_str(name),
        None => {
            path.push_str("_h");
            crate::format::push_u32(path, handle);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vrf_testkit::{BitWrite, BitWriter};

    const ARRAY_ERROR: [u64; 5] = [1, 0, 0, 0, 0];
    const TRUNCATED: [u64; 5] = [0, 1, 0, 0, 0];
    const IMPLICIT_END: [u64; 5] = [0, 0, 1, 0, 0];

    static INNER: ArrayFieldSchema = ArrayFieldSchema {
        sub_arrays: &[],
        field_names: &[],
    };
    static OUTER: ArrayFieldSchema = ArrayFieldSchema {
        sub_arrays: &[(4, &INNER)],
        field_names: &[(3, "RoundNumber"), (4, "Reports")],
    };

    fn one_element_with_handles(handles: &[(u32, u32)]) -> BitWriter {
        let mut bits = BitWriter::new();
        bits.int_packed(1).int_packed(1);
        for &(handle, width) in handles {
            bits.int_packed(handle + 1)
                .int_packed(width)
                .repeat(true, width as usize);
        }
        bits.int_packed(0).int_packed(0);
        bits
    }

    // The tail counts toward the declared width of Reports at handle 4.
    fn nested(inner: &BitWriter, tail: usize) -> (Vec<u8>, u32) {
        let mut bits = BitWriter::new();
        bits.int_packed(1).int_packed(1).int_packed(5);
        bits.int_packed(inner.bit_len() + tail as u32)
            .extend_bits(inner)
            .repeat(true, tail);
        bits.int_packed(0).int_packed(0).finish()
    }

    #[track_caller]
    fn flatten(
        (data, width): (impl AsRef<[u8]>, u32),
        schema: Option<&ArrayFieldSchema>,
        declared: &[Option<&str>],
        elements: u64,
        expected: [u64; 5],
    ) -> Vec<FlattenedField> {
        let mut stats = ArrayDecodeStats::default();
        let fields = decode_struct_array(data.as_ref(), width, schema, declared, &mut stats);
        assert_eq!(stats.elements_decoded, elements);
        assert_eq!(stats.fields_emitted, fields.len() as u64);
        assert_eq!(anomalies(&stats), expected);
        fields
    }

    #[track_caller]
    fn check_items(
        (data, width): (impl AsRef<[u8]>, u32),
        elements: u64,
        expected: &[(u32, u32)],
        counters: [u64; 5],
    ) {
        let mut stats = ArrayDecodeStats::default();
        let guids = decode_object_ref_array_with_stats(data.as_ref(), width, &mut stats);
        assert_eq!(guids, expected);
        assert_eq!(stats.elements_decoded, elements);
        assert_eq!(stats.fields_emitted, expected.len() as u64);
        assert_eq!(anomalies(&stats), counters);
    }

    #[track_caller]
    fn check_paths(handles: &[(u32, u32)], declared: &[Option<&str>], expected: &[&str]) {
        let bits = one_element_with_handles(handles);
        let fields = flatten(bits.finish(), Some(&OUTER), declared, 1, [0; 5]);
        assert_eq!(
            fields.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(),
            expected
        );
    }

    #[test]
    fn checked_walk_asks_before_descent_and_reuses_only_this_walks_rows() {
        let inner = one_element_with_handles(&[(8, 5)]);
        let (data, bits) = nested(&inner, 0);
        let mut decoder = StructArrayDecoder::default();
        let mut stats = ArrayDecodeStats::default();
        for refusal in [None, Some(4), Some(8), None] {
            let mut visited = Vec::new();
            let rows =
                decoder.decode_checked(&data, bits, Some(&OUTER), &[], &mut stats, |member| {
                    visited.push((
                        member.depth,
                        member.handle,
                        member.schema_name,
                        member.is_array,
                        member.bit_count,
                    ));
                    Some(member.handle) != refusal
                });
            assert_eq!(visited[0], (0, 4, Some("Reports"), true, inner.bit_len()));
            if refusal == Some(4) {
                assert_eq!(visited.len(), 1);
            } else {
                assert_eq!(visited[1], (1, 8, None, false, 5));
            }
            if refusal.is_some() {
                assert!(rows.is_none());
            } else {
                assert_eq!(rows.unwrap()[0].path, "[0].Reports[0]._h8");
            }
        }
        assert_eq!(stats.elements_decoded, 7);
        assert_eq!(stats.fields_emitted, 2);
        assert!(stats.is_clean());
    }

    #[test]
    fn checked_walk_requires_zero_padding_and_only_a_no_change_trailer() {
        let mut decoder = StructArrayDecoder::default();
        let mut stats = ArrayDecodeStats::default();
        let mut check = |data: &[u8], n| {
            decoder
                .decode_checked(data, n, Some(&OUTER), &[], &mut stats, |_| true)
                .is_some()
        };
        assert!(!check(&[], 0));
        assert!(!check(&[0, 0, 0], 16));
        assert!(!check(&[0, 0, 0], 24));
        assert!(check(&[2, 0, 0], 24));
        let mut one = one_element_with_handles(&[(3, 1)]);
        let (mut data, n) = one.finish();
        assert!(check(&data, n));
        *data.last_mut().unwrap() |= 0x80;
        assert!(!check(&data, n));
        let (data, n) = one.int_packed(0).finish();
        assert!(!check(&data, n));
        let (data, n) = nested(&one, 0);
        assert!(!check(&data, n));
        let (data, n) = nested(&BitWriter::new(), 0);
        assert!(!check(&data, n));
        assert_eq!(stats.unconsumed_nested_bits, 8);
        assert_eq!(stats.unconsumed_root_bits, 16);
        assert_eq!(stats.implicit_terminations, 2);
        assert_eq!(stats.errors, 2);
    }

    #[test]
    fn flat_checked_walk_requires_exact_controls_without_changing_salvage() {
        let mut decoder = StructArrayDecoder::default();
        let mut stats = ArrayDecodeStats::default();
        let overlong = [2, 2, 2, 16, 0x3a, 0, 1, 0];
        let names = [Some("Count")];
        assert!(
            decoder
                .decode_checked(&overlong, 64, None, &names, &mut stats, |_| true)
                .is_none()
        );
        assert_eq!(stats.errors, 1);
        assert_eq!(stats.fields_emitted, 1);
        let mut clean = ArrayDecodeStats::default();
        let rows = decoder
            .decode_unique(&overlong, 64, None, &names, &mut clean)
            .unwrap();
        assert_eq!(rows[0].path, "[0].Count");
        assert!(clean.is_clean());
        assert!(
            decoder
                .decode_checked(&[2, 0, 0], 24, None, &[], &mut stats, |_| true)
                .is_none()
        );
        assert_eq!(stats.unconsumed_root_bits, 8);

        let raw = [2, 2, 2, 16, 0x3a, 0, 0];
        for accept in [false, true] {
            let rows = decoder.decode_checked(&raw, 56, None, &names, &mut clean, |m| {
                assert_eq!((m.depth, m.handle, m.bit_count), (0, 0, 8));
                assert!(!m.is_array);
                assert_eq!(m.schema_name, None);
                accept
            });
            assert_eq!(rows.is_some(), accept);
            if let Some(rows) = rows {
                assert_eq!(rows.len(), 1);
                assert_eq!(rows[0].path, "[0].Count");
            }
        }
        assert!(clean.is_clean());
    }

    #[test]
    fn checked_walk_rejects_nonminimal_headers_and_duplicate_keys() {
        let mut decoder = StructArrayDecoder::default();
        let mut stats = ArrayDecodeStats::default();
        let mut refuses = |raw: &[u8]| {
            decoder
                .decode_checked(
                    raw,
                    raw.len() as u32 * 8,
                    Some(&OUTER),
                    &[],
                    &mut stats,
                    |_| true,
                )
                .is_none()
        };
        let original = [2, 2, 8, 16, 0xff, 0, 0];
        for index in [0, 1, 2, 3, 5, 6] {
            let mut bytes = original.to_vec();
            bytes[index] |= 1;
            bytes.insert(index + 1, 0);
            assert!(refuses(&bytes), "index {index}");
        }
        assert!(refuses(&[2, 2, 8, 0, 8, 0, 0, 0]));
        assert!(refuses(&[2, 2, 0, 2, 0, 0]));
        assert!(!refuses(&original));
        assert_eq!(stats.errors, 6);
    }

    #[test]
    fn unique_walk_checks_handles_at_each_depth_and_resets_between_walks() {
        let mut decoder = StructArrayDecoder::default();
        for h in [4, 127, 128, u32::MAX - 1] {
            // Index 0 and handle 4 are also used by the parent.
            let inner = one_element_with_handles(&[(h, 0), (7, 3), (h, 1)]);
            let (raw, bits) = nested(&inner, 0);
            let mut stats = ArrayDecodeStats::default();
            assert!(
                decoder
                    .decode_unique(&raw, bits, Some(&OUTER), &[], &mut stats)
                    .is_none()
            );
            assert!(stats.is_clean());
            assert_eq!(stats.fields_emitted, 3);
            assert_eq!(
                decoder
                    .decode(&raw, bits, Some(&OUTER), &[], &mut stats)
                    .len(),
                3
            );

            let (raw, bits) = nested(&one_element_with_handles(&[(h, 0), (7, 3)]), 0);
            let fields = decoder
                .decode_unique(&raw, bits, Some(&OUTER), &[], &mut stats)
                .unwrap();
            assert_eq!(fields.len(), 2);
            assert!(stats.is_clean());
        }
    }

    #[test]
    fn unique_objects_check_empty_handles_up_to_the_field_limit() {
        for (last, expected) in [(1, Some(vec![(0, 5)])), (2, None)] {
            let mut bits = BitWriter::new();
            bits.int_packed(1).int_packed(1);
            // Descending, empty fields leave the GUID slot open. The final
            // field either fills the gap or repeats the lowest prior handle.
            for encoded in (2..=MAX_FIELDS_PER_ELEMENT).rev() {
                bits.int_packed(encoded).int_packed(0);
            }
            bits.int_packed(last).int_packed(8).int_packed(5);
            let (raw, width) = bits.int_packed(0).int_packed(0).finish();
            let mut stats = ArrayDecodeStats::default();
            assert_eq!(decode_object_ref_array(&raw, width), [(0, 5)]);
            assert_eq!(
                decode_unique_object_ref_array(&raw, width, &mut stats),
                expected
            );
            assert!(stats.is_clean(), "{stats:?}");
            assert_eq!(stats.fields_emitted, 1);
        }
    }

    #[test]
    fn duplicate_empty_elements_count_even_without_flattened_paths() {
        let mut bits = BitWriter::new();
        bits.int_packed(MAX_ELEMENTS);
        for index in [MAX_ELEMENTS, 1, MAX_ELEMENTS] {
            bits.int_packed(index).int_packed(0);
        }
        let (raw, width) = bits.int_packed(0).finish();
        let mut stats = ArrayDecodeStats::default();
        let mut decoder = StructArrayDecoder::default();
        assert!(
            decoder
                .decode_unique(&raw, width, None, &[], &mut stats)
                .is_none()
        );
        assert!(decode_unique_object_ref_array(&raw, width, &mut stats).is_none());
        assert_eq!(stats.fields_emitted, 0);
        assert_eq!(stats.elements_decoded, 6);
        assert!(stats.is_clean());
    }

    #[test]
    fn reused_leaves_replace_the_path_handle_width_and_every_payload_bit() {
        let mut decoder = StructArrayDecoder::default();
        let mut stats = ArrayDecodeStats::default();
        let (data, bits) = nested(&one_element_with_handles(&[(7, 159), (8, 17)]), 0);
        let first = decoder.decode(&data, bits, Some(&OUTER), &[], &mut stats);
        assert_eq!(first.len(), 2);
        assert_eq!(first[0].path, "[0].Reports[0]._h7");
        let path = first[0].path.as_ptr();
        let payload = first[0].raw_bits.as_ptr();
        decoder.trim();

        let (data, bits) = one_element_with_handles(&[(2, 139)]).finish();
        let short = decoder.decode_exact(&data, bits, &[], &mut stats);
        assert_eq!(short.len(), 1);
        let field = &short[0];
        assert_eq!(field.path, "[0]._h2");
        assert_eq!((field.handle, field.bit_count), (2, 139));
        assert_eq!(field.raw_bits.len(), 18);
        assert_eq!(field.raw_bits[..17], [255; 17]);
        assert_eq!(field.raw_bits[17], 7);
        assert_eq!(field.path.as_ptr(), path);
        assert_eq!(field.raw_bits.as_ptr(), payload);

        let (data, bits) = one_element_with_handles(&[(0, 0)]).finish();
        let empty = decoder.decode_exact(&data, bits, &[Some("Zero")], &mut stats);
        assert_eq!(empty[0].path, "[0].Zero");
        assert!(empty[0].raw_bits.is_empty());
        assert_eq!(stats.fields_emitted, 4);
        assert!(stats.is_clean());
    }

    #[test]
    fn every_reused_walk_has_its_own_leaf_cap_diagnostics_and_trailer_policy() {
        let mut decoder = StructArrayDecoder::default();
        let mut stats = ArrayDecodeStats::default();
        let (data, bits) = many_leaves(512, 128);
        assert_eq!(
            decoder.decode_exact(&data, bits, &[], &mut stats).len(),
            MAX_TOTAL_LEAVES
        );
        assert!(stats.is_clean());
        assert!(decoder.decode_exact(&[], 0, &[], &mut stats).is_empty());
        let mut stats = ArrayDecodeStats::default();
        assert!(
            decoder
                .decode_exact(&[2, 2, 2], 24, &[], &mut stats)
                .is_empty()
        );
        assert_eq!(stats.errors, 1);
        assert_eq!(stats.fields_emitted, 0);

        let (mut data, bits) = one_element_with_handles(&[(1, 8)]).finish();
        data.push(0);
        let mut exact = ArrayDecodeStats::default();
        assert_eq!(
            decoder.decode_exact(&data, bits + 8, &[], &mut exact).len(),
            1
        );
        assert_eq!(exact.unconsumed_root_bits, 8);
        let mut optional = ArrayDecodeStats::default();
        assert_eq!(
            decoder
                .decode(&data, bits + 8, None, &[], &mut optional)
                .len(),
            1
        );
        assert!(optional.is_clean());
        decoder.trim();
        assert_eq!(decoder.fields.capacity(), 0);
    }

    #[test]
    fn trim_drops_oversized_storage_even_after_a_shorter_walk() {
        let mut decoder = StructArrayDecoder::default();
        let mut stats = ArrayDecodeStats::default();
        let (data, bits) = one_element_with_handles(&[(1, 1), (2, 2049)]).finish();
        decoder.decode_exact(&data, bits, &[], &mut stats);
        assert!(decoder.fields[1].raw_bits.capacity() > 256);
        let (data, bits) = one_element_with_handles(&[(0, 1)]).finish();
        decoder.decode_exact(&data, bits, &[], &mut stats);
        decoder.trim();
        assert!(decoder.fields[1].raw_bits.capacity() <= 256);

        let name = "x".repeat(300);
        decoder.decode_exact(&data, bits, &[Some(&name)], &mut stats);
        assert!(decoder.path.capacity() > 256);
        decoder.trim();
        assert_eq!(decoder.path.capacity(), 0);
        assert_eq!(decoder.fields.capacity(), 0);
        assert!(stats.is_clean());
    }

    #[test]
    fn a_zero_width_leaf_preserves_presence_and_decodes_as_enum_zero() {
        let data = [2, 2, 2, 0, 0, 0];
        let mut stats = ArrayDecodeStats::default();
        let fields = decode_struct_array_exact(&data, 48, &[], &mut stats);
        assert_eq!(fields.len(), 1, "{stats:?}: {fields:?}");
        let leaf = &fields[0];
        assert_eq!((leaf.path.as_str(), leaf.handle), ("[0]._h0", 0));
        assert_eq!(leaf.bit_count, 0);
        assert!(leaf.raw_bits.is_empty());
        assert_eq!(
            crate::decode_field(
                crate::FieldType::EnumRemainingBits,
                &leaf.raw_bits,
                leaf.bit_count,
            )
            .unwrap(),
            crate::DecodedValue::I64(0)
        );
        assert_eq!(stats.elements_decoded, 1);
        assert_eq!(stats.fields_emitted, 1);
        assert!(stats.is_clean(), "{stats:?}");
        assert_eq!(data, [2, 2, 2, 0, 0, 0]);
    }

    #[test]
    fn a_nested_zero_width_leaf_preserves_its_declared_path() {
        let data = nested(&one_element_with_handles(&[(7, 0)]), 0);
        let names = [None, None, None, None, None, None, None, Some("State")];
        let fields = flatten(data, Some(&OUTER), &names, 2, [0; 5]);
        let [f] = fields.as_slice() else { panic!() };
        assert_eq!(f.path, "[0].Reports[0].State");
        assert_eq!((f.handle, f.bit_count), (7, 0));
        assert!(f.raw_bits.is_empty());
    }

    #[test]
    fn a_zero_width_container_still_has_no_array_to_walk() {
        let empty = one_element_with_handles(&[(4, 0)]);
        assert!(flatten(empty.finish(), Some(&OUTER), &[], 1, [0; 5]).is_empty());
    }

    #[test]
    fn a_zero_width_object_field_still_leaves_the_guid_slot_available() {
        let mut bits = BitWriter::new();
        bits.int_packed(1).int_packed(1);
        bits.int_packed(1).int_packed(0);
        bits.int_packed(3).int_packed(8).int_packed(5);
        bits.int_packed(0).int_packed(0);
        check_items(bits.finish(), 1, &[(0, 5)], [0; 5]);
    }

    #[test]
    fn decode_simple_struct_array() {
        let mut bits = BitWriter::new();
        bits.int_packed(2);
        for (index, handle, width, bit) in [(0, 3, 32, true), (1, 5, 8, false)] {
            bits.int_packed(index + 1)
                .int_packed(handle + 1)
                .int_packed(width);
            bits.repeat(bit, width as usize).int_packed(0);
        }
        let fields = flatten(bits.int_packed(0).finish(), None, &[], 2, [0; 5]);
        let [a, b] = fields.as_slice() else { panic!() };
        assert_eq!((a.path.as_str(), a.handle, a.bit_count), ("[0]._h3", 3, 32));
        assert_eq!((b.path.as_str(), b.handle, b.bit_count), ("[1]._h5", 5, 8));
        assert_eq!(a.raw_bits.as_slice(), [255; 4]);
        assert_eq!(b.raw_bits.as_slice(), [0]);
    }

    #[test]
    fn decode_nested_struct_array() {
        let data = nested(&one_element_with_handles(&[(7, 16)]), 0);
        let fields = flatten(data, Some(&OUTER), &[], 2, [0; 5]);
        let [leaf] = fields.as_slice() else { panic!() };
        assert_eq!(leaf.path, "[0].Reports[0]._h7");
        assert_eq!((leaf.handle, leaf.bit_count), (7, 16));
    }

    #[test]
    fn a_declared_leaf_name_beats_the_schema_name() {
        let mut names = [None; 8];
        names[3] = Some("RoundNum");
        check_paths(&[(3, 32)], &names, &["[0].RoundNum"]);
    }

    #[test]
    fn a_declared_leaf_name_replaces_the_handle_placeholder() {
        let mut names = [None; 8];
        names[7] = Some("StateRemainingTime");
        check_paths(&[(7, 32)], &names, &["[0].StateRemainingTime"]);
    }

    #[test]
    fn an_undeclared_leaf_falls_back_to_schema_then_placeholder() {
        check_paths(&[(3, 32), (7, 32)], &[], &["[0].RoundNumber", "[0]._h7"]);
    }

    #[test]
    fn a_handle_past_the_end_of_the_declaration_falls_back() {
        let names = [None, None, None, Some("RoundNum")];
        check_paths(&[(7, 32)], &names, &["[0]._h7"]);
    }

    #[test]
    fn a_container_segment_keeps_its_schema_name() {
        let data = nested(&one_element_with_handles(&[(5, 32)]), 0);
        let mut names = [None; 8];
        names[4] = Some("NotReports");
        names[5] = Some("RoundNumber");
        let fields = flatten(data, Some(&COMBAT_ROUNDS_SCHEMA), &names, 2, [0; 5]);
        assert_eq!(fields.len(), 1);
        assert_eq!(fields[0].path, "[0].Reports[0].RoundNumber");
    }

    #[test]
    fn empty_array_emits_nothing() {
        let mut stats = ArrayDecodeStats::default();
        let (data, width) = BitWriter::new().int_packed(0).int_packed(0).finish();
        assert!(decode_struct_array(&data, width, None, &[], &mut stats).is_empty());
        assert_eq!(stats.elements_decoded, 0);
        assert_eq!(stats.errors, 0);
        assert!(decode_struct_array(&[], 0, None, &[], &mut stats).is_empty());
        assert_eq!(anomalies(&stats), [0; 5]);
    }

    #[test]
    fn truncated_payload_mid_element_counts_error() {
        let mut bits = BitWriter::new();
        bits.int_packed(2).int_packed(1).int_packed(4);
        bits.int_packed(32).repeat(true, 8);
        assert!(flatten(bits.finish(), None, &[], 1, ARRAY_ERROR).is_empty());
    }

    // Explicit payload widths keep the expected encodings independent.
    fn push_item(bits: &mut BitWriter, index: u32, width: u32, guid: u32) {
        bits.int_packed(index + 1).int_packed(3).int_packed(width);
        bits.int_packed(guid).int_packed(0);
    }

    fn items(capacity: u32, entries: &[(u32, u32, u32)]) -> (Vec<u8>, u32) {
        let mut bits = BitWriter::new();
        bits.int_packed(capacity);
        for &(index, width, guid) in entries {
            push_item(&mut bits, index, width, guid);
        }
        bits.int_packed(0).finish()
    }

    #[test]
    fn decode_object_ref_array_extracts_item_netguids() {
        let (raw, n) = items(2, &[(0, 16, 812), (1, 24, 25492)]);
        assert_eq!(decode_object_ref_array(&raw, n), [(0, 812), (1, 25492)]);
    }

    #[test]
    fn decode_object_ref_array_preserves_a_sparse_wire_index() {
        let (raw, n) = items(3, &[(1, 16, 5150)]);
        assert_eq!(decode_object_ref_array(&raw, n), [(1, 5150)]);
    }

    #[test]
    fn decode_object_ref_array_empty() {
        let (raw, n) = items(0, &[]);
        assert!(decode_object_ref_array(&raw, n).is_empty());
    }

    #[test]
    fn malformed_object_ref_array_exposes_its_failure_stats() {
        let mut bits = BitWriter::new();
        bits.int_packed(1).int_packed(1).int_packed(3);
        bits.int_packed(32).repeat(false, 8);
        check_items(bits.finish(), 1, &[], ARRAY_ERROR);
    }

    /// Every counter a clean walk must leave at zero.
    fn anomalies(stats: &ArrayDecodeStats) -> [u64; 5] {
        [
            stats.errors,
            stats.truncations,
            stats.implicit_terminations,
            stats.unconsumed_root_bits,
            stats.unconsumed_nested_bits,
        ]
    }

    #[test]
    fn an_object_ref_array_ending_at_eof_is_not_a_clean_terminator() {
        let mut bits = BitWriter::new();
        bits.int_packed(2);
        push_item(&mut bits, 0, 8, 5);
        check_items(bits.finish(), 1, &[(0, 5)], IMPLICIT_END);
    }

    #[test]
    fn a_count_only_object_ref_window_is_an_implicit_termination() {
        check_items(([0x02], 8), 0, &[], IMPLICIT_END);
    }

    #[test]
    fn an_object_ref_element_ending_at_eof_counts_once() {
        let mut bits = BitWriter::new();
        bits.int_packed(1).int_packed(1);
        bits.int_packed(3).int_packed(8).int_packed(5);
        check_items(bits.finish(), 1, &[(0, 5)], IMPLICIT_END);
    }

    #[test]
    fn an_extra_field_in_an_object_ref_element_is_tallied() {
        let mut bits = BitWriter::new();
        bits.int_packed(1).int_packed(1);
        bits.int_packed(3).int_packed(8).int_packed(5);
        bits.int_packed(4).int_packed(16).int_packed(300);
        bits.int_packed(0).int_packed(0);
        check_items(bits.finish(), 1, &[(0, 5)], [0, 0, 0, 0, 16]);
    }

    // A malformed first reference still owns the slot.
    #[test]
    fn an_object_ref_element_whose_first_field_fails_yields_no_item() {
        let mut bits = BitWriter::new();
        bits.int_packed(1).int_packed(1);
        bits.int_packed(3)
            .int_packed(16)
            .int_packed(5)
            .repeat(false, 8);
        bits.int_packed(4).int_packed(16).int_packed(777);
        bits.int_packed(0).int_packed(0);
        check_items(bits.finish(), 1, &[], [1, 0, 0, 0, 16]);
    }

    #[test]
    fn terminated_object_ref_arrays_report_no_anomaly() {
        let two = items(2, &[(0, 8, 5), (1, 24, 25492)]);
        check_items(two, 2, &[(0, 5), (1, 25492)], [0; 5]);
        check_items(items(0, &[]), 0, &[], [0; 5]);
    }

    #[test]
    fn read_failure_mid_stream_counts_error() {
        let mut bits = BitWriter::new();
        bits.int_packed(1).int_packed(1).int_packed(4);
        bits.repeat(false, 3); // incomplete width
        assert!(flatten(bits.finish(), None, &[], 1, ARRAY_ERROR).is_empty());
    }

    #[test]
    fn a_nested_array_that_leaves_bits_reports_them() {
        let data = nested(&one_element_with_handles(&[(7, 16)]), 16);
        let fields = flatten(data, Some(&OUTER), &[], 2, [0, 0, 0, 0, 16]);
        assert_eq!(fields.len(), 1);
        assert_eq!(fields[0].path, "[0].Reports[0]._h7");
    }

    #[test]
    fn an_element_ending_at_eof_is_not_a_clean_terminator() {
        let mut bits = BitWriter::new();
        bits.int_packed(1).int_packed(1);
        bits.int_packed(4).int_packed(32).repeat(true, 32);
        let fields = flatten(bits.finish(), None, &[], 1, IMPLICIT_END);
        assert_eq!(fields.len(), 1);
        assert_eq!(fields[0].raw_bits.as_slice(), [255; 4]);
    }

    #[test]
    fn a_cleanly_terminated_array_reports_no_implicit_termination() {
        let bits = one_element_with_handles(&[(3, 32)]);
        assert_eq!(flatten(bits.finish(), None, &[], 1, [0; 5]).len(), 1);
    }

    #[test]
    fn bits_after_the_root_array_terminator_are_tallied() {
        let mut bits = BitWriter::new();
        bits.int_packed(0).int_packed(0).repeat(true, 16);
        assert!(flatten(bits.finish(), None, &[], 0, [0, 0, 0, 16, 0]).is_empty());
    }

    #[test]
    fn an_out_of_range_element_index_is_malformed_not_a_clean_empty_array() {
        let mut bits = BitWriter::new();
        bits.int_packed(1).int_packed(2).repeat(true, 16);
        assert!(flatten(bits.finish(), None, &[], 0, ARRAY_ERROR).is_empty());
    }

    #[test]
    fn a_truncated_trailing_int_packed_is_not_accepted() {
        let mut bits = BitWriter::new();
        bits.int_packed(0).int_packed(0).bits(1, 8);
        assert!(flatten(bits.finish(), None, &[], 0, ARRAY_ERROR).is_empty());
    }

    #[test]
    fn every_root_trailer_byte_is_accounted_for() {
        for byte in 0..=u8::MAX {
            let (residual, errors) = match byte {
                0 => (0, 0),
                b if b & 1 == 1 => (0, 1), // continuation beyond the window
                _ => (8, 0),
            };
            let mut stats = ArrayDecodeStats::default();
            let fields = decode_struct_array(&[0, 0, byte], 24, None, &[], &mut stats);
            assert!(fields.is_empty(), "byte {byte:#04x}");
            assert_eq!(
                anomalies(&stats),
                [errors, 0, 0, residual, 0],
                "byte {byte:#04x}"
            );
        }
    }

    /// One nested window: a one-element inner array, its terminator, then one
    /// trailing byte holding IntPacked `trailer`.
    fn nested_window_with_trailer(trailer: u32) -> (Vec<u8>, u32) {
        nested(one_element_with_handles(&[(7, 16)]).int_packed(trailer), 0)
    }

    #[test]
    fn a_nonzero_trailer_inside_a_nested_window_is_tallied() {
        for (trailer, residual) in [(1, 8), (0, 0)] {
            let data = nested_window_with_trailer(trailer);
            let fields = flatten(data, Some(&OUTER), &[], 2, [0, 0, 0, 0, residual]);
            assert_eq!(fields.len(), 1);
            assert_eq!(fields[0].path, "[0].Reports[0]._h7");
        }
    }

    // Positive capacity with no changed AffectedTargetsArray elements.
    #[test]
    fn a_real_zero_trailer_is_consumed_and_a_flipped_one_is_not() {
        let mut raw = [
            0x02, 0x02, 0x22, 0x40, 0x00, 0x00, 0x80, 0x3f, 0x24, 0x40, 0x20, 0xee, 0x8d, 0x41,
            0x26, 0x30, 0x02, 0x00, 0x00, 0x00, 0x00,
        ];
        let mut stats = ArrayDecodeStats::default();
        let out = decode_struct_array(&raw, 168, Some(&ABILITY_EFFECTS_SCHEMA), &[], &mut stats);

        let paths: Vec<&str> = out.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, ["[0].Value", "[0].Time"], "{paths:?}");
        // Positive payload control: the real Value window is float 1.0.
        assert_eq!(out[0].bit_count, 32);
        assert_eq!(out[0].raw_bits.as_slice(), [0x00, 0x00, 0x80, 0x3f]);
        assert_eq!(
            crate::decode_field(crate::FieldType::Float, &out[0].raw_bits, out[0].bit_count)
                .unwrap(),
            crate::DecodedValue::F64(1.0)
        );
        assert_eq!(anomalies(&stats), [0; 5]);

        // Byte 18 is that trailer. As IntPacked 1 it is no terminator, and
        // the eight bits must surface in the nested window they sit in.
        raw[18] = 0x02;
        let mut stats = ArrayDecodeStats::default();
        let out = decode_struct_array(&raw, 168, Some(&ABILITY_EFFECTS_SCHEMA), &[], &mut stats);
        assert_eq!(out.len(), 2, "the leaves before it are still emitted");
        assert_eq!(stats.unconsumed_nested_bits, 8, "{stats:?}");
        assert_eq!(stats.errors, 0, "{stats:?}");
    }

    #[test]
    fn a_nonzero_trailer_after_an_object_ref_array_is_tallied() {
        for (trailer, residual) in [(2, 8), (0, 0)] {
            check_items(([0, 0, trailer], 24), 0, &[], [0, 0, 0, residual, 0]);
        }
    }

    /// `n` fields at handle 0 with an empty payload: headers, no payload bits.
    fn zero_width_fields(bits: &mut BitWriter, n: u32) {
        for _ in 0..n {
            bits.int_packed(1).int_packed(0);
        }
    }

    #[test]
    fn exactly_max_fields_followed_by_a_terminator_is_not_truncated() {
        let mut bits = BitWriter::new();
        bits.int_packed(2); // elementCount
        bits.int_packed(1); // encodedIndex -> index 0
        zero_width_fields(&mut bits, MAX_FIELDS_PER_ELEMENT);
        bits.int_packed(0); // element terminator, read by the limit check
        bits.int_packed(2); // encodedIndex -> index 1
        bits.int_packed(4).int_packed(32).repeat(true, 32); // handle 3, 32 bits
        bits.int_packed(0); // element terminator
        bits.int_packed(0); // array terminator
        let (data, bit_count) = bits.finish();
        let mut stats = ArrayDecodeStats::default();

        let fields = decode_struct_array(&data, bit_count, None, &[], &mut stats);

        assert_eq!(stats.elements_decoded, 2, "{stats:?}");
        let paths: Vec<&str> = fields.iter().map(|f| f.path.as_str()).collect();
        let mut expected = vec!["[0]._h0"; usize::try_from(MAX_FIELDS_PER_ELEMENT).unwrap()];
        expected.push("[1]._h3");
        assert_eq!(paths, expected);
        assert_eq!(stats.fields_emitted, u64::from(MAX_FIELDS_PER_ELEMENT) + 1);
        assert_eq!(anomalies(&stats), [0; 5], "{stats:?}");
    }

    #[test]
    fn a_field_past_the_field_limit_is_one_truncation() {
        let mut bits = BitWriter::new();
        bits.int_packed(1); // elementCount
        bits.int_packed(1); // encodedIndex -> index 0
        zero_width_fields(&mut bits, MAX_FIELDS_PER_ELEMENT + 1);
        bits.int_packed(0); // element terminator
        bits.int_packed(0); // array terminator
        let (data, bit_count) = bits.finish();
        let mut stats = ArrayDecodeStats::default();

        let fields = decode_struct_array(&data, bit_count, None, &[], &mut stats);

        assert_eq!(anomalies(&stats), TRUNCATED, "{stats:?}");
        // The 129th field's 16-bit header and both terminators: the limit
        // check read that header without consuming it.
        let raw: Vec<(&str, u32)> = fields
            .iter()
            .map(|f| (f.path.as_str(), f.bit_count))
            .collect();
        let mut expected = vec![("[0]._h0", 0); usize::try_from(MAX_FIELDS_PER_ELEMENT).unwrap()];
        expected.push(("[0]._raw", 32));
        assert_eq!(raw, expected);
    }

    #[test]
    fn a_failed_read_at_the_field_limit_is_one_error() {
        let mut bits = BitWriter::new();
        bits.int_packed(1); // elementCount
        bits.int_packed(1); // encodedIndex -> index 0
        zero_width_fields(&mut bits, MAX_FIELDS_PER_ELEMENT);
        bits.repeat(true, 3); // too few bits for the next handle
        let (data, bit_count) = bits.finish();
        let mut stats = ArrayDecodeStats::default();

        let fields = decode_struct_array(&data, bit_count, None, &[], &mut stats);

        assert_eq!(
            fields.len(),
            usize::try_from(MAX_FIELDS_PER_ELEMENT).unwrap()
        );
        assert!(fields.iter().all(|field| field.path == "[0]._h0"
            && field.bit_count == 0
            && field.raw_bits.is_empty()));
        assert_eq!(anomalies(&stats), ARRAY_ERROR, "{stats:?}");
    }

    #[test]
    fn the_object_ref_walker_reads_the_next_int_packed_at_the_field_limit() {
        let element_at_the_limit = || {
            let mut bits = BitWriter::new();
            bits.int_packed(2); // elementCount
            bits.int_packed(1); // encodedIndex -> index 0
            zero_width_fields(&mut bits, MAX_FIELDS_PER_ELEMENT);
            bits
        };
        let mut closed = element_at_the_limit();
        closed.int_packed(0); // element terminator, read by the limit check
        closed.int_packed(2); // encodedIndex -> index 1
        closed.int_packed(3).int_packed(8).int_packed(5); // handle 2: NetGUID 5
        closed.int_packed(0).int_packed(0); // element and array terminators
        let mut over = element_at_the_limit();
        zero_width_fields(&mut over, 1); // a 129th field
        over.int_packed(0).int_packed(0);
        let mut failed = element_at_the_limit();
        failed.repeat(true, 3); // too few bits for the next handle

        for (name, bits, want, counters) in [
            ("closed", closed, vec![(1, 5)], [0; 5]),
            ("129th field", over, vec![], TRUNCATED),
            ("failed read", failed, vec![], ARRAY_ERROR),
        ] {
            let (data, bit_count) = bits.finish();
            let mut stats = ArrayDecodeStats::default();
            let guids = decode_object_ref_array_with_stats(&data, bit_count, &mut stats);
            assert_eq!(guids, want, "{name}");
            assert_eq!(anomalies(&stats), counters, "{name}: {stats:?}");
        }
    }

    /// `elements` elements of `fields` zero-width fields each, at one level.
    fn many_leaves(elements: u32, fields: u32) -> (Vec<u8>, u32) {
        let mut bits = BitWriter::new();
        bits.int_packed(elements);
        for index in 0..elements {
            bits.int_packed(index + 1);
            zero_width_fields(&mut bits, fields);
            bits.int_packed(0); // element terminator
        }
        bits.int_packed(0); // array terminator
        bits.finish()
    }

    #[test]
    fn the_total_leaf_count_is_capped_and_counted_once() {
        let (data, bit_count) = many_leaves(4096, 20);
        let mut stats = ArrayDecodeStats::default();

        let fields = decode_struct_array(&data, bit_count, None, &[], &mut stats);

        assert_eq!(fields.len(), MAX_TOTAL_LEAVES);
        assert_eq!(stats.fields_emitted, MAX_TOTAL_LEAVES as u64);
        assert_eq!(stats.truncations, 1, "{stats:?}");
        assert_eq!(stats.elements_decoded, 4096);
        assert_eq!(stats.errors, 0, "{stats:?}");
    }

    #[test]
    fn total_path_bytes_are_capped_and_counted_once() {
        // The 4-byte prefix and a multibyte name take exactly 1 MiB per leaf.
        let name = "\u{e9}".repeat((1 << 19) - 2);
        let expected = format!("[0].{name}");
        let declared = [Some(name.as_str())];
        let mut decoder = StructArrayDecoder::default();
        for (count, truncations) in [(18, 1), (16, 0)] {
            let (data, bits) = many_leaves(1, count);
            let mut stats = ArrayDecodeStats::default();
            let fields = decoder.decode(&data, bits, None, &declared, &mut stats);
            assert_eq!(fields.len(), 16);
            assert!(fields.iter().all(|f| f.path == expected));
            assert_eq!(stats.fields_emitted, 16);
            assert_eq!(anomalies(&stats), [0, truncations, 0, 0, 0], "{stats:?}");
        }
    }

    #[test]
    fn exactly_the_leaf_cap_is_not_a_truncation() {
        let (data, bit_count) = many_leaves(512, 128);
        let mut stats = ArrayDecodeStats::default();

        let fields = decode_struct_array(&data, bit_count, None, &[], &mut stats);

        assert_eq!(fields.len(), MAX_TOTAL_LEAVES);
        assert!(stats.is_clean(), "{stats:?}");
    }

    #[test]
    fn repeated_element_indices_cannot_bypass_the_element_work_limit() {
        let mut bits = BitWriter::new();
        bits.int_packed(1); // one declared slot
        for _ in 0..=MAX_ELEMENTS {
            bits.int_packed(1); // repeat index 0
            bits.int_packed(0); // empty element
        }
        bits.int_packed(0); // array terminator
        let (data, bit_count) = bits.finish();
        let mut stats = ArrayDecodeStats::default();

        let _ = decode_struct_array(&data, bit_count, None, &[], &mut stats);

        assert_eq!(stats.elements_decoded, u64::from(MAX_ELEMENTS));
        assert_eq!(stats.truncations, 1, "{stats:?}");
    }

    #[test]
    fn both_walkers_read_the_next_int_packed_at_the_element_limit() {
        // Tail bits, width, shared counters, and optional struct raw leaf.
        let cases = [
            (0x0000, 16, [0; 5], None),          // terminator, zero trailer
            (0x0200, 16, [0, 0, 0, 8, 0], None), // terminator, trailer 1
            (0x0100, 16, ARRAY_ERROR, None),     // terminator, cut trailer
            (0x0002, 16, TRUNCATED, Some(16)),   // one element too many
            (0b111, 3, ARRAY_ERROR, None),       // too few bits to read
        ];
        for (tail, width, counters, raw_width) in cases {
            let case = format!("tail {tail:#06x}/{width}");
            let mut bits = BitWriter::new();
            bits.int_packed(1); // one declared slot
            for _ in 0..MAX_ELEMENTS {
                bits.int_packed(1).int_packed(0); // index 0 again, empty element
            }
            bits.bits(tail, width);
            let (data, bit_count) = bits.finish();

            let mut stats = ArrayDecodeStats::default();
            let fields = decode_struct_array(&data, bit_count, None, &[], &mut stats);
            let raw: Vec<(&str, u32)> = fields
                .iter()
                .map(|f| (f.path.as_str(), f.bit_count))
                .collect();
            let want: Vec<(&str, u32)> = raw_width.map(|n| ("._raw", n)).into_iter().collect();
            assert_eq!(raw, want, "{case}");
            assert_eq!(stats.elements_decoded, u64::from(MAX_ELEMENTS), "{case}");
            assert_eq!(anomalies(&stats), counters, "{case}: {stats:?}");

            let mut stats = ArrayDecodeStats::default();
            let guids = decode_object_ref_array_with_stats(&data, bit_count, &mut stats);
            assert!(guids.is_empty(), "{case}: {guids:?}");
            assert_eq!(stats.elements_decoded, u64::from(MAX_ELEMENTS), "{case}");
            assert_eq!(anomalies(&stats), counters, "{case}: {stats:?}");
        }
    }

    // An abandoned tail must not also count as a residual.
    #[test]
    fn an_array_level_stop_counts_once_in_both_walkers() {
        let mut count_cut = BitWriter::new();
        count_cut.repeat(true, 3); // too few bits for the element count
        let mut over_limit = BitWriter::new();
        over_limit.int_packed(MAX_ELEMENTS + 1).repeat(true, 16);
        let mut index_cut = BitWriter::new();
        index_cut.int_packed(2); // elementCount
        push_item(&mut index_cut, 0, 8, 5);
        index_cut.repeat(true, 3); // too few bits for the next index
        let mut out_of_range = BitWriter::new();
        out_of_range.int_packed(1).int_packed(2).repeat(true, 16); // index 1 of 1

        // (case, bits, both walkers' counters, the struct walker's leaves, the
        // object-ref walker's items)
        let cases = [
            ("count read", count_cut, ARRAY_ERROR, vec![], vec![]),
            (
                "count over the limit",
                over_limit,
                TRUNCATED,
                vec![("._raw", 16)],
                vec![],
            ),
            (
                "index read",
                index_cut,
                ARRAY_ERROR,
                vec![("[0]._h2", 8)],
                vec![(0, 5)],
            ),
            (
                "index out of range",
                out_of_range,
                ARRAY_ERROR,
                vec![],
                vec![],
            ),
        ];
        for (case, bits, counters, leaves, items) in cases {
            let (data, bit_count) = bits.finish();
            let mut stats = ArrayDecodeStats::default();
            let fields = decode_struct_array(&data, bit_count, None, &[], &mut stats);
            let got: Vec<(&str, u32)> = fields
                .iter()
                .map(|f| (f.path.as_str(), f.bit_count))
                .collect();
            assert_eq!(got, leaves, "{case}");
            assert_eq!(anomalies(&stats), counters, "{case}: {stats:?}");

            let mut stats = ArrayDecodeStats::default();
            let guids = decode_object_ref_array_with_stats(&data, bit_count, &mut stats);
            assert_eq!(guids, items, "{case}");
            assert_eq!(anomalies(&stats), counters, "{case}: {stats:?}");
        }

        // A nested array whose index read fails: one error, and the outer walk
        // still reads its own element and array terminators.
        let (data, bit_count) = nested(BitWriter::new().int_packed(1), 3);
        let mut stats = ArrayDecodeStats::default();
        let fields = decode_struct_array(&data, bit_count, Some(&OUTER), &[], &mut stats);
        assert!(fields.is_empty(), "{fields:?}");
        assert_eq!(anomalies(&stats), ARRAY_ERROR, "{stats:?}");
    }

    #[test]
    fn the_ability_effects_array_descends_into_its_targets() {
        let raw = [
            0x02, 0x02, 0x26, 0xa0, 0x04, 0x04, 0x2a, 0x40, 0x7e, 0x16, 0x12, 0x3f, 0x00, 0x00,
            0x00, 0x00,
        ];
        let mut stats = ArrayDecodeStats::default();
        let out = decode_struct_array(&raw, 128, Some(&ABILITY_EFFECTS_SCHEMA), &[], &mut stats);
        assert_eq!(stats.errors, 0, "{stats:?}");
        assert_eq!(stats.unconsumed_nested_bits, 0, "{stats:?}");
        assert_eq!(stats.implicit_terminations, 0, "{stats:?}");

        // The sparse update has no AffectedPlayer write.
        let paths: Vec<&str> = out.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, ["[0].AffectedTargetsArray[1].Value"], "{paths:?}");
    }

    #[test]
    fn the_ability_effects_schema_matches_the_declared_handles() {
        assert!(ABILITY_CASTS_SCHEMA.sub_array(13).is_some(), "Effects");
        let effects = ABILITY_CASTS_SCHEMA.sub_array(13).unwrap();
        for (handle, name) in [
            (14, "Statistic"),
            (15, "LocalizedStat"),
            (16, "Value"),
            (17, "Time"),
            (18, "AffectedTargetsArray"),
        ] {
            assert_eq!(effects.field_name(handle), Some(name), "handle {handle}");
        }
        let targets = effects.sub_array(18).expect("AffectedTargetsArray");
        assert_eq!(targets.field_name(19), Some("AffectedPlayer"));
        assert_eq!(targets.field_name(20), Some("Value"));
        assert!(targets.sub_array(19).is_none(), "leaves stay leaves");
    }

    /// Every field, a distinct value, so a field summed into the wrong target
    /// or not summed at all fails here instead of cancelling out.
    fn distinct_stats(base: u64) -> ArrayDecodeStats {
        ArrayDecodeStats {
            elements_decoded: base + 1,
            fields_emitted: base + 2,
            truncations: base + 3,
            errors: base + 4,
            unconsumed_nested_bits: base + 5,
            unconsumed_root_bits: base + 6,
            implicit_terminations: base + 7,
        }
    }

    #[test]
    fn merge_from_sums_every_field_into_its_own_target() {
        let mut total = distinct_stats(0);
        total.merge_from(&distinct_stats(100));
        assert_eq!(total.elements_decoded, 1 + 101);
        assert_eq!(total.fields_emitted, 2 + 102);
        assert_eq!(total.truncations, 3 + 103);
        assert_eq!(total.errors, 4 + 104);
        assert_eq!(total.unconsumed_nested_bits, 5 + 105);
        assert_eq!(total.unconsumed_root_bits, 6 + 106);
        assert_eq!(total.implicit_terminations, 7 + 107);
    }

    #[test]
    fn is_clean_refuses_each_failure_counter_alone_and_ignores_work_counters() {
        let work_only = ArrayDecodeStats {
            elements_decoded: 3,
            fields_emitted: 9,
            ..ArrayDecodeStats::default()
        };
        assert!(work_only.is_clean(), "work counters are not failures");
        assert!(ArrayDecodeStats::default().is_clean());

        for field in [
            |s: &mut ArrayDecodeStats| s.truncations = 1,
            |s: &mut ArrayDecodeStats| s.errors = 1,
            |s: &mut ArrayDecodeStats| s.unconsumed_nested_bits = 1,
            |s: &mut ArrayDecodeStats| s.unconsumed_root_bits = 1,
            |s: &mut ArrayDecodeStats| s.implicit_terminations = 1,
        ] {
            let mut stats = work_only.clone();
            field(&mut stats);
            assert!(!stats.is_clean(), "{stats:?}");
        }
    }

    // Each RPC numbers the same four members from a different parent handle.
    #[test]
    fn the_life_change_array_walks_into_its_members() {
        // MulticastNotifyDamage_Point.LifeChangeEvents, one element.
        let damage: Vec<u8> = vec![
            0x02, 0x02, 0x16, 0x20, 0xE5, 0x3E, 0x18, 0x40, 0x00, 0x80, 0x0E, 0x44, 0x1A, 0x40,
            0x00, 0x00, 0xF0, 0xC1, 0x1C, 0x02, 0x01, 0x00, 0x00,
        ];
        // MulticastNotifyHeal.LifeChangeBySection, one element.
        let heal: Vec<u8> = vec![
            0x02, 0x02, 0x06, 0x20, 0x29, 0x14, 0x08, 0x40, 0xFF, 0x0F, 0x08, 0x42, 0x0A, 0x40,
            0x00, 0x00, 0x80, 0x3F, 0x0C, 0x02, 0x01, 0x00, 0x00,
        ];

        let names = [
            "ChangedComponent",
            "LifeResult",
            "DeltaLife",
            "bAliveAfterChange",
        ];
        for (label, raw, schema) in [
            ("damage", &damage, &LIFE_CHANGE_DAMAGE_SCHEMA),
            ("heal", &heal, &LIFE_CHANGE_BY_SECTION_SCHEMA),
        ] {
            let fields = flatten((raw, 177), Some(schema), &[], 1, [0; 5]);
            assert_eq!(fields.len(), 4, "{label}");
            for ((field, name), width) in fields.iter().zip(names).zip([16, 32, 32, 1]) {
                assert_eq!(field.path, format!("[0].{name}"), "{label}");
                assert_eq!(field.bit_count, width, "{label} {name}");
            }
        }

        // The section schema numbers from 1, so it must not be interchangeable.
        let mut stats = ArrayDecodeStats::default();
        let wrong = decode_struct_array(
            &damage,
            177,
            Some(&LIFE_CHANGE_SECTION_SCHEMA),
            &[],
            &mut stats,
        );
        assert!(
            wrong.iter().all(|f| !f.path.ends_with("LifeResult")),
            "the wrong schema must not happen to name the members: {wrong:?}"
        );
    }

    #[test]
    fn release_1310_array_layouts_walk_observed_payloads() {
        // Captured from the 13.10 replay. This round contains a dealt
        // RegionalDamageInteractions element with 32-bit Hits and Damage.
        let round = crate::test_bits::hex(
            "04040a310802021040a8159c4216610606062040a8159c4226400000c04228400400000036d10202024240a8159c425c0102020260400400000062400000c04200000000000000000000",
        );
        let mut stats = ArrayDecodeStats::default();
        let fields = decode_struct_array(
            &round,
            592,
            Some(&COMBAT_ROUNDS_SCHEMA_1310),
            &[],
            &mut stats,
        );
        assert!(stats.is_clean(), "{stats:?}");
        assert!(
            fields.iter().any(
                |f| f.path.ends_with("RegionalDamageInteractions[0]._h47") && f.bit_count == 32
            ),
            "{fields:?}"
        );
        assert!(
            fields.iter().any(
                |f| f.path.ends_with("RegionalDamageInteractions[0]._h48") && f.bit_count == 32
            )
        );

        // A damage event contains the shifted 16-bit ChangedComponent
        // NetGUID, followed by the float, float and bool members.
        let life = crate::test_bits::hex("0202182029481a40000000001c40000080bf1e02000000");
        let mut stats = ArrayDecodeStats::default();
        let fields = decode_struct_array(
            &life,
            177,
            Some(&LIFE_CHANGE_DAMAGE_SCHEMA_1310),
            &[],
            &mut stats,
        );
        assert!(stats.is_clean(), "{stats:?}");
        assert_eq!(
            crate::decode_field(crate::FieldType::ObjectNetGuid, &fields[0].raw_bits, 16)
                .unwrap()
                .into_columns()
                .0,
            Some(4628),
        );
        assert_eq!(
            fields
                .iter()
                .map(|f| (f.path.as_str(), f.bit_count))
                .collect::<Vec<_>>(),
            vec![
                ("[0].ChangedComponent", 16),
                ("[0].LifeResult", 32),
                ("[0].DeltaLife", 32),
                ("[0].bAliveAfterChange", 1),
            ]
        );
    }
}
