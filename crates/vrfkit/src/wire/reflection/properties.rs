use super::table::Index;
use super::{Binding, Decoder, Error, Name, Scope, Value};
use crate::{FieldDeclaration, FieldRecord, FieldValue, PacketSchema, ReplayRecords};
use std::sync::LazyLock;
use vrf_decode::replicated::value;

mod views;
pub use views::{
    AbilityReference, Channel, ChannelValue, ColorWrite, LossStreakWrite, TeamScoreWrite,
};

pub(super) const PROPERTIES: &str = include_str!("properties.tsv");
static SCALARS: LazyLock<Index> = LazyLock::new(|| Index::parse(PROPERTIES));

/// A single declared write. Offsets, timing and the owner are on the source
/// row. The declaration retains both handles for an RPC argument.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct ScalarUpdate {
    pub binding: &'static Binding,
    pub value: Value,
}

// A mission and an objective use distinct struct seeds. Require the
// corresponding counter declaration as a second witness to that seed.
fn counter(schema: PacketSchema<'_>, b: &Binding) -> bool {
    let expected = match b.compatible_checksum {
        2280432031 => 3423010364,
        3401222917 => 1827127373,
        _ => return true,
    };
    schema.field(b.receiver, b.handle + 1) == Some(("Counter", expected))
}

pub(in crate::wire) fn scalar_context(
    version: &str,
    schema: PacketSchema<'_>,
    row: &FieldRecord,
    field: FieldDeclaration<'_>,
    scope: Scope,
) -> bool {
    let Some(decoder) = Decoder::for_version(version) else {
        return false;
    };
    decoder
        .scalar_bindings(field.compatible_checksum, scope)
        .any(|b| {
            b.receiver == row.group_path.as_ref()
                && b.matches(schema, row, field)
                && counter(schema, b)
        })
}

pub(super) fn consistent(projection: &FieldValue, value: &Value) -> bool {
    match (projection, value) {
        (FieldValue::None, _) => true,
        (FieldValue::I64(a), Value::Code(b)) => *a == i64::from(*b),
        (FieldValue::I64(a), Value::NetGuid(b) | Value::U32(b) | Value::Packed(b)) => {
            *a == i64::from(*b)
        }
        (FieldValue::I64(a), Value::I32(b)) => *a == i64::from(*b),
        (FieldValue::I64(a), Value::I64(b)) => a == b,
        (FieldValue::F64(a), Value::F32(b)) => a.to_bits() == f64::from(*b).to_bits(),
        (FieldValue::F64(a), Value::F64(b)) => a.to_bits() == b.to_bits(),
        (FieldValue::Bool(a), Value::Flag(b)) => a == b,
        (FieldValue::Str(a), Value::Vector(b)) => a == &b.to_string(),
        (FieldValue::Str(a), Value::Rotation(b)) => a == &b.to_string(),
        (FieldValue::Str(a), Value::Name(Name::Index(index))) => a == &index.to_string(),
        (FieldValue::Str(a), Value::Name(Name::Inline { text, number: 0 })) => a == text,
        (FieldValue::Str(a), Value::Name(Name::Inline { text, number })) => {
            a == &format!("{text}_{}", number - 1)
        }
        (FieldValue::Str(a), Value::Text(b)) => a == &b.to_json(),
        (FieldValue::Str(a), Value::String(b)) => a == b,
        _ => false,
    }
}

impl Decoder {
    /// Candidate scalar signatures for an exact release and stream.
    /// A checksum alone is insufficient to project a value.
    pub fn scalar_bindings(self, crc: u32, scope: Scope) -> impl Iterator<Item = &'static Binding> {
        SCALARS
            .bindings(crc)
            .filter(move |b| b.coverage.contains(self, scope))
    }

    /// Decode one scalar property or argument from the current packet.
    /// Unknown checksums return None. A selected source with conflicting
    /// evidence returns a refusal, even if it has an existing typed value.
    pub fn scalar(
        self,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        scope: Scope,
    ) -> Option<Result<ScalarUpdate, Error>> {
        Some(
            SCALARS
                .resolve(self, schema, row, scope)?
                .and_then(|binding| {
                    if !counter(schema, binding) {
                        return Err(Error::Declaration);
                    }
                    let raw = row.raw_bits.as_deref().ok_or(Error::Projection)?;
                    let value =
                        value::decode(raw, row.bit_count, binding.kind().ok_or(Error::Scope)?)?;
                    if !consistent(&row.value, &value) {
                        return Err(Error::Projection);
                    }
                    Ok(ScalarUpdate { binding, value })
                }),
        )
    }

    /// Physical row indices and scalar writes, including selected refusals.
    pub fn scalars(
        self,
        packet: ReplayRecords<'_>,
        scope: Scope,
    ) -> impl Iterator<Item = (usize, Result<ScalarUpdate, Error>)> {
        packet
            .fields
            .iter()
            .enumerate()
            .filter_map(move |(i, row)| self.scalar(packet.schema, row, scope).map(|v| (i, v)))
    }
}
