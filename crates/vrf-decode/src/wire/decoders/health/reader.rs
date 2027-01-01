#![forbid(unsafe_code)]

//! A single cursor covers the entire RPC. Child projections never consume
//! an additional argument or contribute a second time to its bit count.

use super::{Call, Change, Error, FVector, FieldRecord, Layout, Proof, Result, Update, require};
use crate::{
    replicated,
    wire::{checks::raw, code, same_source},
};
use vrf_base::Cursor;

fn word(row: &FieldRecord) -> Result<[u8; 4]> {
    let bytes = raw(row)?;
    if row.bit_count != 32 {
        return Err(Error::Code);
    }
    bytes.try_into().map_err(|_| Error::Code)
}

pub fn field_float(row: &FieldRecord) -> Result<f32> {
    let v = f32::from_le_bytes(word(row)?);
    (v.is_finite()
        && (row.value.is_none()
            || row.value_f64().map(f64::to_bits) == Some(f64::from(v).to_bits())))
    .then_some(v)
    .ok_or(Error::Code)
}

fn integer<T: Copy + Into<i64>>(row: &FieldRecord, v: T) -> Result<T> {
    (row.value.is_none() || row.value_i64() == Some(v.into()))
        .then_some(v)
        .ok_or(Error::Code)
}

pub fn field_int(row: &FieldRecord) -> Result<i32> {
    integer(row, i32::from_le_bytes(word(row)?))
}

pub fn field_guid(row: &FieldRecord) -> Result<u32> {
    let id = replicated::net_guid(raw(row)?, row.bit_count).map_err(|_| Error::Code)?;
    integer(row, id)
}

pub fn field_bool(row: &FieldRecord) -> Result<bool> {
    let ([v @ 0..=1], 1) = (raw(row)?, row.bit_count) else {
        return Err(Error::Code);
    };
    let flag = *v != 0;
    (row.value.is_none() || row.value_bool() == Some(flag))
        .then_some(flag)
        .ok_or(Error::Code)
}

pub fn field_vector(row: &FieldRecord, [x, y, z]: [f64; 3]) -> Result<FVector> {
    let v = FVector { x, y, z };
    if !row.value.is_none() && row.value_str() != Some(v.to_string().as_str()) {
        return Err(Error::Code);
    }
    Ok(v)
}

pub(super) struct Reader<'a, 'p> {
    pub proof: Proof<'a>,
    pub first: &'a FieldRecord,
    rows: &'a [FieldRecord],
    bits: Cursor<'p>,
    rpc_bits: u32,
    argument_bits: u32,
    count: u8,
}

fn packed(bits: &mut Cursor<'_>) -> Result<u32> {
    bits.read_minimal_int_packed()
        .ok()
        .flatten()
        .ok_or(Error::Health)
}

impl<'a, 'p> Reader<'a, 'p> {
    pub fn new(proof: Proof<'a>, rows: &'a [FieldRecord], mut bits: Cursor<'p>) -> Result<Self> {
        let rpc_bits = bits.remaining().try_into().map_err(|_| Error::Health)?;
        if bits.read_bit() != Ok(false) {
            return Err(Error::Health);
        }
        Ok(Self {
            proof,
            first: &rows[0],
            rows,
            bits,
            rpc_bits,
            argument_bits: 0,
            count: 0,
        })
    }

    pub fn finish(mut self, update: Update) -> Result<Call> {
        if packed(&mut self.bits)? != 0 || !self.bits.at_end() || !self.rows.is_empty() {
            return Err(Error::Health);
        }
        Ok(Call {
            rpc_bits: self.rpc_bits,
            parameter_bits: self.argument_bits,
            parameter_count: self.count,
            update,
        })
    }

    pub fn has(&self, h: u32) -> Result<bool> {
        Ok(packed(&mut self.bits.clone())? == h + 1)
    }

    pub fn take(&mut self, h: u32) -> Result<&'a FieldRecord> {
        let (row, rest) = self.rows.split_first().ok_or(Error::Health)?;
        self.proof.parameter(self.first, row, h)?;
        let bytes = raw(row)?;
        if packed(&mut self.bits)? != h + 1
            || packed(&mut self.bits)? != row.bit_count
            || !self
                .bits
                .sub_reader(row.bit_count.into())
                .is_ok_and(|r| r.matches_remaining(bytes, row.bit_count.into()))
        {
            return Err(Error::Health);
        }
        self.rows = rest;
        self.count += 1;
        self.argument_bits += row.bit_count;
        Ok(row)
    }

    pub fn float(&mut self, h: u32) -> Result<f32> {
        field_float(self.take(h)?)
    }
    pub fn int(&mut self, h: u32) -> Result<i32> {
        field_int(self.take(h)?)
    }
    pub fn flag(&mut self, h: u32) -> Result<bool> {
        field_bool(self.take(h)?)
    }
    pub fn guid(&mut self, h: u32) -> Result<u32> {
        field_guid(self.take(h)?)
    }
    pub fn byte(&mut self, h: u32) -> Result<u8> {
        code(self.take(h)?, 8).ok_or(Error::Code)
    }

    pub fn point(&mut self, h: u32, scale: u32) -> Result<FVector> {
        let row = self.take(h)?;
        let bytes = raw(row)?;
        let header = bytes.first().ok_or(Error::Code)? & 127;
        if !(65..=96).contains(&header) || row.bit_count != 7 + 3 * u32::from(header - 64) {
            return Err(Error::Code);
        }
        let xyz = Cursor::with_bit_len(bytes, row.bit_count.into())
            .and_then(|mut b| b.read_quantized_vector(scale))
            .map_err(|_| Error::Code)?;
        field_vector(row, xyz)
    }

    pub fn normal(&mut self, h: u32) -> Result<FVector> {
        let row = self.take(h)?;
        let bytes = raw(row)?;
        if row.bit_count != 48 || bytes.len() != 6 {
            return Err(Error::Code);
        }
        let axes = std::array::from_fn(|i| {
            let code = u16::from_le_bytes([bytes[2 * i], bytes[2 * i + 1]]);
            (f64::from(code) - 32768.) / 32767.
        });
        field_vector(row, axes)
    }

    pub fn bone(&mut self, h: u32) -> Result<Option<String>> {
        let row = self.take(h)?;
        let bytes = raw(row)?;
        let label = if row.bit_count == 9 && bytes == [1, 0] {
            None
        } else {
            let mut b =
                Cursor::with_bit_len(bytes, row.bit_count.into()).map_err(|_| Error::Code)?;
            if b.read_bit() != Ok(false) || !matches!(b.clone().read_i32(), Ok(2..=256)) {
                return Err(Error::Code);
            }
            let mut name = b.read_terminated_fstring(256).map_err(|_| Error::Code)?;
            let n = b.read_i32().map_err(|_| Error::Code)?;
            if n < 0 || !b.at_end() || !name.bytes().all(|c| (32..=126).contains(&c)) {
                return Err(Error::Code);
            }
            if n > 0 {
                name.push('_');
                name.push_str(&(n - 1).to_string())
            }
            Some(name)
        };
        if !row.value.is_none() && row.value_str() != Some(label.as_deref().unwrap_or("0")) {
            return Err(Error::Code);
        }
        Ok(label)
    }

    pub fn life(&mut self, layout: Layout) -> Result<Vec<Change>> {
        let parent = u32::from(layout.parent());
        let schema = crate::life_change_schema(parent).ok_or(Error::Unmeasured)?;
        for &(h, _) in schema.leaves {
            self.proof.member(h)?
        }
        let n = self
            .rows
            .iter()
            .take(16)
            .take_while(|r| r.compatible_checksum.is_none())
            .count();
        let (children, rest) = self.rows.split_at(n);
        self.rows = rest;
        let row = self.take(parent)?;
        require(row.value.is_none())?;
        let changes = layout.decode(raw(row)?, row.bit_count)?;
        require(children.len() == 4 * changes.len())?;
        let prefix = row.field_name.as_deref().ok_or(Error::Declaration)?;
        for (i, (chunk, change)) in children.chunks_exact(4).zip(&changes).enumerate() {
            let subscript = [b'[', b'0' + i as u8, b']', b'.'];
            for (child, &(_, label)) in chunk.iter().zip(schema.leaves) {
                let key = child
                    .field_name
                    .as_deref()
                    .and_then(|s| s.strip_prefix(prefix))
                    .and_then(|s| s.as_bytes().strip_prefix(&subscript));
                require(
                    same_source(self.first, child)
                        && child.handle == self.first.handle
                        && key == Some(label.as_bytes()),
                )?;
            }
            if field_guid(&chunk[0])? != change.component_net_guid
                || field_float(&chunk[1])?.to_bits() != change.life_result.to_bits()
                || field_float(&chunk[2])?.to_bits() != change.delta_life.to_bits()
                || field_bool(&chunk[3])? != change.alive_after_change
            {
                return Err(Error::Health);
            }
        }
        Ok(changes)
    }
}
