use super::table::{Coverage, Index, layout, number, rows};
use super::{Binding, Decoder, Delta, Error, Field, Scope};
use crate::{FieldRecord, FieldValue, PacketSchema, ReplayRecords};
use std::sync::LazyLock;
use vrf_decode::replicated::delta::{self, Layout, Resize};
use vrf_schema::{FxHashMap, NetFieldExportGroup};

pub(super) const ROOTS: &str = include_str!("arrays.tsv");
pub(super) const MEMBERS: &str = include_str!("members.tsv");
pub(super) const RESIZES: &str = include_str!("resizes.tsv");
static ARRAYS: LazyLock<Index> = LazyLock::new(|| Index::parse(ROOTS));

struct Edge {
    root: u32,
    parent: u32,
    relative: u32,
    name: &'static str,
    spelling: Option<u32>,
    layout: Layout,
    repeated: Option<(&'static str, Option<u8>)>,
    coverage: Coverage,
}

static EDGES: LazyLock<FxHashMap<u32, Vec<Edge>>> = LazyLock::new(|| {
    let mut edges = FxHashMap::<_, Vec<_>>::default();
    for [
        root,
        parent,
        rel,
        crc,
        name,
        spelling,
        encoding,
        cpp,
        width,
        mask,
    ] in rows(MEMBERS)
    {
        edges.entry(number(crc)).or_default().push(Edge {
            root: number(root),
            parent: number(parent),
            relative: number(rel),
            name,
            spelling: (spelling != "-").then(|| number(spelling)),
            layout: layout(encoding),
            repeated: (cpp != "-").then(|| (cpp, (width != "-").then(|| width.parse().unwrap()))),
            coverage: Coverage::parse(mask),
        });
    }
    edges
});

static RESIZE: LazyLock<FxHashMap<u32, Coverage>> = LazyLock::new(|| {
    rows(RESIZES)
        .map(|[crc, mask]| (number(crc), Coverage::parse(mask)))
        .collect()
});

impl Edge {
    fn matches_name(&self, name: &str) -> bool {
        match self.spelling {
            None => self.name == name,
            Some(expected) => {
                // Keep a checksum of the complete spelling instead of
                // embedding a generated identifier. This is a separate
                // check from the live compatible checksum.
                self.name
                    .strip_suffix('*')
                    .is_some_and(|prefix| super::super::generated_name(name, prefix))
                    && vrf_schema::property_checksum(name, "TArray", 0) == Some(expected)
            }
        }
    }
}

struct ArrayContext<'a> {
    decoder: Decoder,
    scope: Scope,
    group: &'a NetFieldExportGroup,
    root: u32,
}

impl ArrayContext<'_> {
    fn resize(&self, crc: u32) -> Resize {
        if RESIZE
            .get(&crc)
            .is_some_and(|v| v.contains(self.decoder, self.scope))
        {
            Resize::AllowDoubleZero
        } else {
            Resize::RequireEdits
        }
    }

    fn resolve(&self, parent: Field, handle: u32) -> Option<(u32, Layout)> {
        let field = self.group.get_field(handle)?;
        if field.handle != handle {
            return None;
        }
        let crc = field.compatible_checksum;
        let relative = handle.checked_sub(parent.handle)?;
        let edge = EDGES.get(&crc)?.iter().find(|edge| {
            edge.root == self.root
                && edge.parent == parent.compatible_checksum
                && edge.relative == relative
                && edge.coverage.contains(self.decoder, self.scope)
                && edge.matches_name(&field.name)
        })?;
        if let Some((cpp, width)) = edge.repeated {
            let inner = self
                .group
                .repeated_array_element(parent.handle, cpp, width)?;
            if inner.handle != handle {
                return None;
            }
        }
        if let Some(sig) = super::super::enums::signature(crc) {
            if sig.nested && !sig.verifies(&field.name) {
                return None;
            }
        }
        let layout = match edge.layout {
            Layout::Array(_) => Layout::Array(self.resize(crc)),
            scalar => scalar,
        };
        Some((crc, layout))
    }
}

/// One verified property or argument, with every nested edit in wire order.
/// Its member offsets refer to the original row's retained raw bits.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct ArrayUpdate {
    pub binding: &'static Binding,
    pub delta: Delta,
}

impl Decoder {
    /// Candidate signatures for an outer array checksum in this stream.
    /// The live declaration and the payload must still be checked.
    pub fn array_bindings(self, crc: u32, scope: Scope) -> impl Iterator<Item = &'static Binding> {
        ARRAYS
            .bindings(crc)
            .filter(move |b| b.coverage.contains(self, scope))
    }

    /// Select and check one outer array. Unknown root checksums return None.
    /// A selected row with drift or a bad nested window returns a refusal.
    pub fn array(
        self,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        scope: Scope,
    ) -> Option<Result<ArrayUpdate, Error>> {
        Some(
            ARRAYS
                .resolve(self, schema, row, scope)?
                .and_then(|binding| {
                    let raw = row.raw_bits.as_deref().ok_or(Error::Projection)?;
                    let group = schema
                        .group(binding.field_group())
                        .ok_or(Error::Declaration)?;
                    let root = Field {
                        handle: binding.field_handle(),
                        compatible_checksum: binding.compatible_checksum,
                    };
                    let ctx = ArrayContext {
                        decoder: self,
                        scope,
                        group,
                        root: root.compatible_checksum,
                    };
                    let delta = delta::decode(
                        raw,
                        row.bit_count,
                        root,
                        ctx.resize(ctx.root),
                        |parent, h| ctx.resolve(parent, h),
                    )
                    .map_err(|err| match err {
                        vrf_decode::replicated::Error::Scope => Error::Declaration,
                        _ => Error::Wire(err),
                    })?;
                    if !row.value.is_none() {
                        let name = &group.get_field(root.handle).ok_or(Error::Declaration)?.name;
                        let kind = vrf_decode::EffectArrayKind::from_param_name(name)
                            .ok_or(Error::Projection)?;
                        let projected =
                            vrf_decode::decode_effect_blob_json(kind, raw, row.bit_count)
                                .map_err(|_| Error::Projection)?;
                        if row.value != FieldValue::Str(projected) {
                            return Err(Error::Projection);
                        }
                    }
                    Ok(ArrayUpdate { binding, delta })
                }),
        )
    }

    /// Physical rows in order, including selected refusals.
    pub fn arrays(
        self,
        packet: ReplayRecords<'_>,
        scope: Scope,
    ) -> impl Iterator<Item = (usize, Result<ArrayUpdate, Error>)> {
        packet
            .fields
            .iter()
            .enumerate()
            .filter_map(move |(i, row)| self.array(packet.schema, row, scope).map(|v| (i, v)))
    }
}
