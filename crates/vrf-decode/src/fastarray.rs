#![forbid(unsafe_code)]

//! Fast array framing. The generic view stores ranges in the caller's
//! input instead of copying each payload.

use vrf_base::Cursor;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ChecksumMode {
    Absent,
    Present,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Header {
    pub array_replication_key: i32,
    pub base_replication_key: i32,
    pub num_deletes: u32,
    pub num_changed: u32,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RawField {
    pub handle: u32,
    pub payload_bit_offset: u32,
    pub payload_bit_count: u32,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ChangedItem {
    pub replication_id: i32,
    pub fields: Vec<RawField>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FastArrayDelta {
    pub supports_delta_struct: bool,
    pub header: Header,
    pub deleted_replication_ids: Vec<i32>,
    pub changed_items: Vec<ChangedItem>,
    pub consumed_bits: u32,
}

pub(crate) fn read_header(r: &mut Cursor<'_>, mode: ChecksumMode) -> Option<Header> {
    if !r.read_bit().ok()? {
        return None;
    }
    let array_replication_key = r.read_i32().ok()?;
    let base_replication_key = r.read_i32().ok()?;
    let mut count = || u32::try_from(r.read_i32().ok()?).ok();
    let num_deletes = count()?;
    let num_changed = count()?;
    // Reject impossible reservations before allocating any per-entry storage.
    let min_changed = 40 + u64::from(mode == ChecksumMode::Present);
    let required = 32 * u64::from(num_deletes) + min_changed * u64::from(num_changed);
    (required <= r.remaining()).then_some(Header {
        array_replication_key,
        base_replication_key,
        num_deletes,
        num_changed,
    })
}

fn change(r: &mut Cursor<'_>, mode: ChecksumMode) -> Option<ChangedItem> {
    let replication_id = r.read_i32().ok()?;
    if mode == ChecksumMode::Present {
        r.read_bit().ok()?;
    }
    let mut fields = Vec::new();
    while let Some((handle, payload_bit_count)) = r.read_packed_field_header().ok()? {
        let payload_bit_offset = r.bit_pos() as u32;
        r.take(payload_bit_count.into()).ok()?;
        fields.push(RawField {
            handle,
            payload_bit_offset,
            payload_bit_count,
        });
    }
    Some(ChangedItem {
        replication_id,
        fields,
    })
}

pub fn decode_fast_array_delta(
    payload: &[u8],
    bit_count: u32,
    mode: ChecksumMode,
) -> Option<FastArrayDelta> {
    if payload.len() != bit_count.div_ceil(8) as usize {
        return None;
    }
    let mut r = Cursor::with_bit_len(payload, bit_count.into()).ok()?;
    let header = read_header(&mut r, mode)?;
    let deleted_replication_ids = (0..header.num_deletes)
        .map(|_| r.read_i32().ok())
        .collect::<Option<Vec<_>>>()?;
    let mut changed_items = Vec::with_capacity(header.num_changed.min(8) as usize);
    for _ in 0..header.num_changed {
        changed_items.push(change(&mut r, mode)?);
    }
    r.at_end().then_some(FastArrayDelta {
        supports_delta_struct: true,
        header,
        deleted_replication_ids,
        changed_items,
        consumed_bits: bit_count,
    })
}
