//! Match the retained rows against the original, possibly unaligned RPC.
//! A permissively emitted prefix is never a complete health observation.

use super::super::{argument, code, declares, matches_payload, payload, same_source};
use super::{Call, Change, Error, FVector, FieldRecord, Signature, Update, require};
use std::fmt::Write;
use vrf_bitio::BitReader;
use vrf_decode::life_changes::Layout;
use vrf_schema::NetFieldExportGroup;

pub(super) struct Cursor<'a, 'p> {
    pub group: &'a NetFieldExportGroup,
    pub first: &'a FieldRecord,
    function: &'static str,
    rows: &'a [FieldRecord],
    reader: BitReader<'p>,
    rpc_bits: u32,
    parameter_count: u8,
    parameter_bits: u32,
}

fn packed(reader: &mut BitReader<'_>) -> Result<u32, Error> {
    reader
        .read_minimal_int_packed()
        .ok()
        .flatten()
        .ok_or(Error::Health)
}

impl<'a, 'p> Cursor<'a, 'p> {
    pub fn new(
        group: &'a NetFieldExportGroup,
        function: &'static str,
        first: &'a FieldRecord,
        rows: &'a [FieldRecord],
        mut reader: BitReader<'p>,
    ) -> Result<Self, Error> {
        let rpc_bits = u32::try_from(reader.bits_remaining()).map_err(|_| Error::Health)?;
        if reader.read_bit() != Ok(false) {
            return Err(Error::Health);
        }
        Ok(Self {
            group,
            function,
            first,
            rows,
            reader,
            rpc_bits,
            parameter_count: 0,
            parameter_bits: 0,
        })
    }

    pub fn finish(mut self, update: Update) -> Result<Call, Error> {
        if packed(&mut self.reader)? != 0 || !self.reader.at_end() || !self.rows.is_empty() {
            return Err(Error::Health);
        }
        Ok(Call {
            rpc_bits: self.rpc_bits,
            parameter_count: self.parameter_count,
            parameter_bits: self.parameter_bits,
            update,
        })
    }

    pub fn has(&self, slot: u32) -> Result<bool, Error> {
        Ok(packed(&mut self.reader.clone())? == slot + 1)
    }

    pub fn take(&mut self, slot: u32, sig: Signature) -> Result<&'a FieldRecord, Error> {
        let (row, rest) = self.rows.split_first().ok_or(Error::Health)?;
        require(
            declares(self.group, slot, &[sig])
                && argument(self.first, row, self.first.handle, self.function, sig),
        )?;
        let (raw, width) = payload(row)?;
        if packed(&mut self.reader)? != slot + 1
            || packed(&mut self.reader)? != width
            || !self
                .reader
                .sub_reader(u64::from(width))
                .is_ok_and(|p| matches_payload(p, raw, width))
        {
            return Err(Error::Health);
        }
        self.rows = rest;
        // The complete RPC fits in u32. Even the largest layout has
        // fewer than 50 direct slots, all consumed in increasing order.
        self.parameter_bits += width;
        self.parameter_count += 1;
        Ok(row)
    }

    pub fn float(&mut self, slot: u32, sig: Signature) -> Result<f32, Error> {
        float(self.take(slot, sig)?)
    }

    pub fn integer(&mut self, slot: u32, sig: Signature) -> Result<i32, Error> {
        let row = self.take(slot, sig)?;
        let value = i32::from_le_bytes(word(row)?);
        integer(row, value)
    }

    pub fn reference(&mut self, slot: u32, sig: Signature) -> Result<u32, Error> {
        reference(self.take(slot, sig)?)
    }

    pub fn boolean(&mut self, slot: u32, sig: Signature) -> Result<bool, Error> {
        boolean(self.take(slot, sig)?)
    }

    pub fn byte(&mut self, slot: u32, sig: Signature) -> Result<u8, Error> {
        code(self.take(slot, sig)?, 8)
    }

    pub fn point(&mut self, slot: u32, sig: Signature, scale: u32) -> Result<FVector, Error> {
        let row = self.take(slot, sig)?;
        let (raw, bits) = payload(row)?;
        let header = raw.first().ok_or(Error::Code)? & 127;
        if !(65..=96).contains(&header) || bits != 7 + 3 * u32::from(header - 64) {
            return Err(Error::Code);
        }
        let xyz = window(raw, bits)?
            .read_quantized_vector(scale)
            .map_err(|_| Error::Code)?;
        vector(row, xyz)
    }

    // The direction can saturate at the low endpoint. Its caller
    // checks the full Point context before admitting this exception.
    pub fn normal(&mut self, slot: u32, sig: Signature) -> Result<FVector, Error> {
        let row = self.take(slot, sig)?;
        let (raw, bits) = payload(row)?;
        let [a, b, c, d, e, f] = *raw else {
            return Err(Error::Code);
        };
        if bits != 48 {
            return Err(Error::Code);
        }
        vector(
            row,
            [[a, b], [c, d], [e, f]].map(|p| (f64::from(u16::from_le_bytes(p)) - 32768.) / 32767.),
        )
    }

    pub fn bone(&mut self, slot: u32, sig: Signature) -> Result<Option<String>, Error> {
        let row = self.take(slot, sig)?;
        let (raw, bits) = payload(row)?;
        let name = if (raw, bits) == (&[1, 0][..], 9) {
            None
        } else {
            let mut reader = window(raw, bits)?;
            if reader.read_bit() != Ok(false) || !matches!(reader.clone().read_i32(), Ok(2..=256)) {
                return Err(Error::Code);
            }
            let mut value = reader
                .read_terminated_fstring(256)
                .map_err(|_| Error::Code)?;
            let number = reader.read_i32().map_err(|_| Error::Code)?;
            if number < 0 || !reader.at_end() || !value.bytes().all(|b| (32..=126).contains(&b)) {
                return Err(Error::Code);
            }
            if number > 0 {
                write!(value, "_{}", number - 1).expect("write to String");
            }
            Some(value)
        };
        text(row, name.as_deref().unwrap_or("0"))?;
        Ok(name)
    }

    /// The sink presents the children immediately before the original
    /// parent. Each scalar must agree, including nulls and signs of zero.
    pub fn life(&mut self, layout: Layout) -> Result<Vec<Change>, Error> {
        let parent = u32::from(layout.parent());
        let schema = match layout {
            Layout::Section => &vrf_decode::LIFE_CHANGE_SECTION_SCHEMA,
            Layout::BySection => &vrf_decode::LIFE_CHANGE_BY_SECTION_SCHEMA,
            Layout::Damage => &vrf_decode::LIFE_CHANGE_DAMAGE_SCHEMA,
            Layout::DamageWithIcon => &vrf_decode::LIFE_CHANGE_DAMAGE_SCHEMA_1310,
            _ => return Err(Error::Unmeasured),
        };
        require(crate::sink::declares_life_change(
            self.group, schema, parent,
        ))?;
        let name = if layout == Layout::BySection {
            "LifeChangeBySection"
        } else {
            "LifeChangeEvents"
        };
        let crc = self
            .group
            .get_field(parent)
            .ok_or(Error::Declaration)?
            .compatible_checksum;
        let n = self
            .rows
            .iter()
            .take(16)
            .take_while(|r| r.compatible_checksum.is_none())
            .count();
        let (children, rest) = self.rows.split_at(n);
        self.rows = rest;
        let row = self.take(parent, (name, crc))?;
        require(row.value.is_none())?;
        let (raw, bits) = payload(row)?;
        let changes = layout.decode(raw, bits)?;
        require(children.len() == 4 * changes.len())?;
        for (i, (fields, change)) in children.chunks_exact(4).zip(&changes).enumerate() {
            for (field, &(_, key)) in fields.iter().zip(schema.field_names) {
                let path = field
                    .field_name
                    .as_deref()
                    .and_then(|f| f.strip_prefix(self.function))
                    .and_then(|f| f.strip_prefix('.'))
                    .and_then(|f| f.strip_prefix(name));
                let prefix = [b'[', b'0' + i as u8, b']', b'.'];
                require(
                    same_source(self.first, field)
                        && field.handle == self.first.handle
                        && path.and_then(|p| p.as_bytes().strip_prefix(&prefix))
                            == Some(key.as_bytes()),
                )?;
            }
            if reference(&fields[0])? != change.component_net_guid
                || float(&fields[1])?.to_bits() != change.life_result.to_bits()
                || float(&fields[2])?.to_bits() != change.delta_life.to_bits()
                || boolean(&fields[3])? != change.alive_after_change
            {
                return Err(Error::Health);
            }
        }
        Ok(changes)
    }
}

fn word(row: &FieldRecord) -> Result<[u8; 4], Error> {
    let (raw, 32) = payload(row)? else {
        return Err(Error::Code);
    };
    raw.try_into().map_err(|_| Error::Code)
}

fn float(row: &FieldRecord) -> Result<f32, Error> {
    let value = f32::from_le_bytes(word(row)?);
    (value.is_finite()
        && (row.value.is_none()
            || row.value_f64().map(f64::to_bits) == Some(f64::from(value).to_bits())))
    .then_some(value)
    .ok_or(Error::Code)
}

fn integer<T: Into<i64> + Copy>(row: &FieldRecord, value: T) -> Result<T, Error> {
    (row.value.is_none() || row.value_i64() == Some(value.into()))
        .then_some(value)
        .ok_or(Error::Code)
}

fn window(raw: &[u8], bits: u32) -> Result<BitReader<'_>, Error> {
    BitReader::with_bit_len(raw, u64::from(bits)).map_err(|_| Error::Code)
}

fn reference(row: &FieldRecord) -> Result<u32, Error> {
    let (raw, bits) = payload(row)?;
    let mut reader = window(raw, bits)?;
    let value = packed(&mut reader)?;
    if !reader.at_end() || raw.len() != (bits as usize) / 8 {
        return Err(Error::Code);
    }
    integer(row, value)
}

fn boolean(row: &FieldRecord) -> Result<bool, Error> {
    let ([v @ 0..=1], 1) = payload(row)? else {
        return Err(Error::Code);
    };
    let value = *v != 0;
    (row.value.is_none() || row.value_bool() == Some(value))
        .then_some(value)
        .ok_or(Error::Code)
}

fn text(row: &FieldRecord, value: &str) -> Result<(), Error> {
    (row.value.is_none() || row.value_str() == Some(value))
        .then_some(())
        .ok_or(Error::Code)
}

fn vector(row: &FieldRecord, [x, y, z]: [f64; 3]) -> Result<FVector, Error> {
    let result = FVector { x, y, z };
    if !row.value.is_none() {
        text(row, &result.to_string())?;
    }
    Ok(result)
}
