//! The tab-separated declaration facts are shared with the Python readers.
//! They contain exact paths, names, slot bounds and compatibility checksums.
//! Each coverage column refers to one measured release, in header order.

use super::{Body, Decoder, Error, Scope};
use crate::{FieldDeclaration, FieldRecord, PacketSchema};
use std::sync::LazyLock;
use vrf_decode::replicated::{delta::Layout, delta::Resize, value::Kind};
use vrf_schema::FxHashMap;

pub(super) const VERSIONS: [&str; 29] = [
    "11.06",
    "11.07",
    "11.08",
    "11.09",
    "11.10",
    "11.11",
    "12.00",
    "12.01",
    "12.02",
    "12.03",
    "12.04",
    "12.05",
    "12.06",
    "12.07",
    "12.08",
    "12.09",
    "12.10",
    "12.11",
    "13.00",
    "13.01",
    "13.02",
    "13.04",
    "13.05",
    "13.06",
    "13.08",
    "13.09",
    "13.10",
    "13.11",
    "china-13.11",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Coverage(u64);

impl Coverage {
    pub(super) fn parse(s: &str) -> Self {
        let coverage = Self::parse_optional(s);
        assert_ne!(coverage.0, 0);
        coverage
    }

    pub(crate) fn parse_optional(s: &str) -> Self {
        assert_eq!(s.len(), VERSIONS.len());
        let mut mask = 0;
        for (i, b) in s.bytes().enumerate() {
            let streams = match b {
                b'M' => 1,
                b'C' => 2,
                b'B' => 3,
                b'-' => 0,
                _ => panic!("invalid measured stream"),
            };
            mask |= streams << (2 * i);
        }
        Self(mask)
    }

    pub(crate) fn contains(self, decoder: Decoder, scope: Scope) -> bool {
        let bit = 2 * decoder.version + u8::from(scope == Scope::Checkpoint);
        self.0 & (1 << bit) != 0
    }
}

pub(crate) fn rows<const N: usize>(text: &'static str) -> impl Iterator<Item = [&'static str; N]> {
    text.lines()
        .filter(|line| !line.starts_with('#'))
        .map(|line| {
            line.split('\t')
                .collect::<Vec<_>>()
                .try_into()
                .expect("declaration columns")
        })
}

pub(super) fn number(s: &str) -> u32 {
    s.parse().expect("unsigned declaration constant")
}

pub(super) fn transmitted(shape: &str, slots: &str) -> (Body, u64) {
    match shape {
        "zero" => (Body::ZeroBits, 0),
        "omitted" => (Body::Omitted, 0),
        _ => {
            let mut handles = 0u64;
            for h in shape.split(',').map(number) {
                assert!(h < 64 && h < number(slots) && (1u64 << h) > handles);
                handles |= 1u64 << h;
            }
            (Body::Parameters, handles)
        }
    }
}

pub(super) fn kind(s: &str) -> Kind {
    match s {
        "flag" => Kind::Flag,
        "i32" => Kind::I32,
        "u32" => Kind::U32,
        "word" => Kind::Word,
        "i64" => Kind::I64,
        "u64" => Kind::U64,
        "f32" => Kind::F32,
        "f64" => Kind::F64,
        "ref" => Kind::NetGuid,
        "packed" => Kind::Packed,
        "name" => Kind::Name,
        "attribute_path" => Kind::AttributePath,
        "string" => Kind::String,
        "tagged" => Kind::TaggedString,
        "subject" => Kind::Subject,
        "unique_subject" => Kind::UniqueSubject,
        "text" => Kind::Text,
        "vector" => Kind::Vector,
        "quant1" => Kind::Quantized(1),
        "quant10" => Kind::Quantized(10),
        "quant100" => Kind::Quantized(100),
        "triple" => Kind::Triple,
        "rotation" => Kind::Rotation,
        "normal" => Kind::Normal,
        _ => {
            let width = number(s.strip_prefix("code").expect("scalar kind"));
            assert!((1..=8).contains(&width));
            Kind::Code(width as u8)
        }
    }
}

static SPELLINGS: LazyLock<FxHashMap<u32, u32>> = LazyLock::new(|| {
    rows(include_str!("spellings.tsv"))
        .map(|[crc, fingerprint]| (number(crc), number(fingerprint)))
        .collect()
});

pub(super) fn spelling(actual: &str, name: &str, fingerprint: Option<u32>) -> bool {
    match fingerprint {
        None => actual == name,
        Some(expected) => {
            // This protects the full live spelling independently from the
            // compatible checksum, without recording a generated identifier.
            name.strip_suffix('*')
                .is_some_and(|prefix| super::super::generated_name(actual, prefix))
                && vrf_schema::property_checksum(actual, "TArray", 0) == Some(expected)
        }
    }
}

pub(super) fn parameter_name(actual: &str, name: &str, crc: u32) -> bool {
    if name.ends_with('*') {
        SPELLINGS
            .get(&crc)
            .is_some_and(|&fp| spelling(actual, name, Some(fp)))
    } else {
        name == actual
    }
}

pub(super) fn layout(s: &str) -> Layout {
    match s {
        "array" => Layout::Array(Resize::RequireEdits),
        "empty" => Layout::Empty,
        "opaque" => Layout::Opaque,
        "point" => Layout::FalliblePoint,
        _ => Layout::Scalar(kind(s)),
    }
}

/// An RPC argument has two distinct handles. The outer row names the
/// function. This declaration gives the parameter's own group and handle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Argument {
    pub function_checksum: u32,
    pub group: &'static str,
    pub handle: u32,
    pub slots: u32,
}

/// One exact receiver and property or RPC parameter declaration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Binding {
    /// Bare property or qualified "function.parameter" label. A trailing
    /// asterisk replaces a verified generated identifier for display.
    pub name: &'static str,
    pub compatible_checksum: u32,
    pub receiver: &'static str,
    pub component: bool,
    /// The handle and slot count of the receiving group.
    pub handle: u32,
    pub slots: u32,
    pub argument: Option<Argument>,
    pub(super) coverage: Coverage,
    pub(super) layout: Layout,
}

impl Binding {
    /// The physical argument handle for RPCs and property handle otherwise.
    #[must_use]
    pub fn field_handle(&self) -> u32 {
        self.argument.map_or(self.handle, |a| a.handle)
    }

    /// The property group or inherited parameter group.
    #[must_use]
    pub fn field_group(&self) -> &'static str {
        self.argument.map_or(self.receiver, |a| a.group)
    }

    /// Representation for scalar bindings. Outer arrays return None.
    #[must_use]
    pub fn kind(&self) -> Option<Kind> {
        if let Layout::Scalar(kind) = self.layout {
            Some(kind)
        } else {
            None
        }
    }

    pub(super) fn matches(
        &self,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        field: FieldDeclaration<'_>,
    ) -> bool {
        if row.handle != self.handle
            || row.actor_net_guid == 0
            || !owns(row, self.component)
            || schema.slot_count(self.receiver) != Some(self.slots)
            || field.group_path != self.field_group()
            || field.handle != self.field_handle()
            || field.compatible_checksum != self.compatible_checksum
        {
            return false;
        }
        match self.argument {
            None => field.name == self.name && row.field_name.as_deref() == Some(self.name),
            Some(arg) => self
                .name
                .split_once('.')
                .is_some_and(|(function, parameter)| {
                    parameter_name(field.name, parameter, self.compatible_checksum)
                        && row.field_name.as_deref().and_then(|n| n.split_once('.'))
                            == Some((function, field.name))
                        && schema.field(self.receiver, self.handle)
                            == Some((function, arg.function_checksum))
                        && schema.slot_count(arg.group) == Some(arg.slots)
                }),
        }
    }
}

pub(super) fn owns(row: &FieldRecord, component: bool) -> bool {
    match row.object_net_guid {
        Some(object) => component && object != 0 && object != row.actor_net_guid,
        None => !component,
    }
}

#[derive(Default)]
pub(super) struct Index(FxHashMap<u32, FxHashMap<&'static str, Vec<Binding>>>);

impl Index {
    pub(super) fn parse(text: &'static str) -> Self {
        let mut index = Self::default();
        for [
            crc,
            name,
            encoding,
            receiver,
            owner,
            h,
            slots,
            function,
            params,
            ph,
            plen,
            mask,
        ] in rows(text)
        {
            let compatible_checksum = number(crc);
            let argument = (params != "-").then(|| Argument {
                function_checksum: number(function),
                group: params,
                handle: number(ph),
                slots: number(plen),
            });
            let binding = Binding {
                compatible_checksum,
                receiver,
                name,
                component: match owner {
                    "component" => true,
                    "actor" => false,
                    _ => panic!("invalid receiver ownership"),
                },
                handle: number(h),
                slots: number(slots),
                argument,
                coverage: Coverage::parse(mask),
                layout: layout(encoding),
            };
            index
                .0
                .entry(compatible_checksum)
                .or_default()
                .entry(receiver)
                .or_default()
                .push(binding);
        }
        index
    }

    pub(super) fn bindings(&self, crc: u32) -> impl Iterator<Item = &Binding> {
        self.0
            .get(&crc)
            .into_iter()
            .flat_map(|receivers| receivers.values().flatten())
    }

    pub(super) fn resolve(
        &'static self,
        decoder: Decoder,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        scope: Scope,
    ) -> Option<Result<&'static Binding, Error>> {
        let receivers = self.0.get(&row.compatible_checksum?)?;
        let Some(bindings) = receivers.get(row.group_path.as_ref()) else {
            return Some(Err(Error::Scope));
        };
        let Some(field) = schema.declaration(row) else {
            return Some(Err(Error::Declaration));
        };
        let mut hits = bindings
            .iter()
            .filter(|b| b.coverage.contains(decoder, scope) && b.matches(schema, row, field));
        Some(match (hits.next(), hits.next()) {
            (Some(binding), None) => Ok(binding),
            _ => Err(Error::Scope),
        })
    }
}
