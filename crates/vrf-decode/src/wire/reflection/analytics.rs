#![forbid(unsafe_code)]

//! Numeric evidence includes the source bit range. Labels describe measured
//! combinations. A valid numeric code can be preserved without a label.

mod evidence;
use super::{
    Decoder, Delta, Edit, Error, Field, MemberValue, Name, Result, Scope, Value, bindings,
};
use crate::{Catalog, replicated::value};
pub use evidence::*;
use smallvec::SmallVec;
use vrf_data::reflection::Bindings;
use vrf_records::{FieldRecord, PacketSchema};

pub use vrf_data::reflection::Metric;

type Indices = SmallVec<[u32; 3]>;

#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct Numeric {
    pub metric: Metric,
    pub compatible_checksum: u32,
    pub raw: u32,
    pub label: Option<&'static str>,
    pub indices: SmallVec<[u32; 3]>,
    pub bit_offset: u32,
    pub bit_count: u32,
    decoder: Decoder,
}

impl Numeric {
    fn label(&self, scope: Scope) -> Option<&'static str> {
        self.decoder
            .catalog(scope)
            .label(self.compatible_checksum, self.raw)
    }
}

const REWARDS: u32 = 976048801;
const SOURCE: u32 = 1118571008;
const STRATEGY: u32 = 3589631714;

fn reward(catalog: Catalog, e: &Edit) -> bool {
    let Some(Name::Inline { text, number: 0 }) = e.name_crc(1337472711) else {
        return false;
    };
    let (Some(source), Some(strategy)) = (e.code_crc(SOURCE), e.code_crc(STRATEGY)) else {
        return false;
    };
    let mut words = [0; 9];
    let mut written = e.members.iter().filter_map(|m| match m.value {
        MemberValue::Scalar(Value::Word(bytes)) => Some(u32::from_le_bytes(bytes)),
        _ => None,
    });
    for slot in &mut words {
        let Some(n) = written.next() else {
            return false;
        };
        *slot = n;
    }
    written.next().is_none()
        && catalog.reward_supported(text, source.into(), strategy.into(), words)
}

fn tuning(e: &Edit, code: u32) -> Option<&'static str> {
    e.packed_crc(469025759)?;
    let b = e.flag_crc(2934329932)?;
    let i = e.int_crc(1796445795)?;
    let f = e.float_crc(2892091147)?;
    let id = e.guid_crc(542250176)?;
    match (code, b, i, f.to_bits(), id) {
        (0, true, 0, 0, 0) => Some("BoolValue"),
        (1, false, 1.., 0, 0) => Some("IntValue"),
        (2, false, 0, _, 0) if f > 0. => Some("FloatValue"),
        (3, _, 0, 0, 128..=16383) if id & 1 == 1 => Some("ClassValue"),
        _ => None,
    }
}

struct Collector {
    catalog: Catalog,
    indices: Indices,
    output: Vec<Numeric>,
}

impl Collector {
    fn visit(&mut self, field: Field, delta: &Delta) {
        let parent = field.compatible_checksum;
        for e in &delta.edits {
            self.indices.push(e.index);
            let measured = parent == REWARDS && reward(self.catalog, e);
            for member in &e.members {
                let crc = member.field.compatible_checksum;
                if let MemberValue::Array(child) = &member.value {
                    if Metric::descends(parent, crc) {
                        self.visit(member.field, child);
                    }
                    continue;
                }
                let Some(metric) = Metric::member(parent, crc) else {
                    continue;
                };
                let raw = match member.value {
                    MemberValue::Scalar(Value::Word(bytes)) => u32::from_le_bytes(bytes),
                    MemberValue::Scalar(Value::Code(code)) => u32::from(code),
                    _ => continue,
                };
                let mut indices = self.indices.clone();
                let label = match metric {
                    Metric::AssistType => self.catalog.label(crc, raw),
                    Metric::RewardSource | Metric::RewardGrantStrategy if measured => {
                        self.catalog.label(crc, raw)
                    }
                    Metric::AbilityTuningType => tuning(e, raw),
                    Metric::RewardWord => {
                        indices.push(member.field.handle - field.handle - 1);
                        match (measured && raw != 0, crc) {
                            (true, 2586379184) => Some("credit_component"),
                            (true, 357274855) => Some("point_component"),
                            _ => None,
                        }
                    }
                    _ => None,
                };
                self.output.push(Numeric {
                    metric,
                    compatible_checksum: crc,
                    raw,
                    label,
                    indices,
                    bit_offset: member.bit_offset,
                    bit_count: member.bit_count,
                    decoder: self.catalog.build.into(),
                });
            }
            self.indices.pop();
        }
    }
}

impl Decoder {
    pub fn analytics(
        self,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        scope: Scope,
    ) -> Option<Result<Vec<Numeric>>> {
        let crc = row.compatible_checksum?;
        let catalog = self.catalog(scope);
        if Metric::array_root(crc) {
            return Some(self.array(schema, row, scope)?.map(|array| {
                let mut collector = Collector {
                    catalog,
                    indices: Indices::new(),
                    output: Vec::new(),
                };
                collector.visit(
                    Field {
                        handle: array.binding.field_handle(),
                        compatible_checksum: crc,
                    },
                    &array.delta,
                );
                collector.output
            }));
        }
        let metric = Metric::direct(crc)?;
        Some(
            self.resolve(Bindings::Analytics, schema, row, scope)?
                .and_then(|binding| {
                    let bytes = row.raw_bits.as_deref().ok_or(Error::Projection)?;
                    let value =
                        value::decode(bytes, row.bit_count, binding.kind().ok_or(Error::Scope)?)?;
                    if !bindings::consistent(&row.value, &value) {
                        return Err(Error::Projection);
                    }
                    let Value::Code(v) = value else {
                        return Err(Error::Declaration);
                    };
                    let raw = u32::from(v);
                    let label = catalog.direct_label(crc, raw);
                    Ok(vec![Numeric {
                        metric,
                        compatible_checksum: crc,
                        raw,
                        label,
                        indices: Indices::new(),
                        bit_count: row.bit_count,
                        bit_offset: 0,
                        decoder: self,
                    }])
                }),
        )
    }
}
