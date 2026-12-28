use super::super::{
    Body, Decoder, ParameterGroup, Scope,
    table::{self, Coverage, layout, number, rows, transmitted},
};
use super::Instance;
use crate::PacketSchema;
use std::sync::LazyLock;
use vrf_decode::replicated::delta::Layout;
use vrf_schema::FxHashMap;

const METHODS: &str = include_str!("../instance_methods.tsv");
const PARAMETERS: &str = include_str!("../instance_parameters.tsv");

/// An exact measured instance and function. Multiple layouts can share
/// the same outer handle when the transmitted optional arguments differ.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct InstanceMethod {
    pub instance: Instance,
    pub receiver: &'static str,
    pub slots: u32,
    pub handle: u32,
    pub name: &'static str,
    pub compatible_checksum: u32,
    pub parameters: Option<ParameterGroup>,
    pub body: Body,
    pub(super) handles: u64,
    pub(super) coverage: Coverage,
}

impl InstanceMethod {
    /// Zero-based handles, excluding arguments omitted on the wire.
    pub fn handles(&self) -> impl Iterator<Item = u32> + '_ {
        (0..64).filter(|&h| self.handles & (1 << h) != 0)
    }
}

pub(super) static CALLS: LazyLock<FxHashMap<&str, Vec<InstanceMethod>>> = LazyLock::new(|| {
    let mut calls = FxHashMap::<_, Vec<_>>::default();
    for [
        name,
        mode,
        context,
        receiver,
        slots,
        h,
        function,
        crc,
        path,
        plen,
        shape,
        mask,
    ] in rows(METHODS)
    {
        let (body, handles) = transmitted(shape, plen);
        let parameters = (path != "-").then(|| ParameterGroup {
            path,
            slots: number(plen),
        });
        assert_eq!(parameters.is_some(), body == Body::Parameters);
        let method = InstanceMethod {
            instance: Instance::new(name, mode, context),
            receiver,
            slots: number(slots),
            handle: number(h),
            name: function,
            compatible_checksum: number(crc),
            parameters,
            body,
            handles,
            coverage: Coverage::parse(mask),
        };
        calls.entry(name).or_default().push(method);
    }
    calls
});

pub(super) struct Argument {
    pub name: &'static str,
    pub crc: u32,
    pub layout: Layout,
    parent: Option<u32>,
    slots: u32,
    spelling: Option<u32>,
    coverage: Coverage,
}

type Arguments = FxHashMap<&'static str, FxHashMap<u32, Vec<Argument>>>;

static ARGUMENTS: LazyLock<Arguments> = LazyLock::new(|| {
    let mut args = Arguments::default();
    for [path, slots, h, name, crc, kind, parent, fp, mask] in rows(PARAMETERS) {
        let field = Argument {
            name,
            crc: number(crc),
            layout: layout(kind),
            parent: (parent != "-").then(|| number(parent)),
            slots: number(slots),
            spelling: (fp != "-").then(|| number(fp)),
            coverage: Coverage::parse(mask),
        };
        args.entry(path)
            .or_default()
            .entry(number(h))
            .or_default()
            .push(field);
    }
    args
});

pub(super) fn argument(
    decoder: Decoder,
    scope: Scope,
    schema: PacketSchema<'_>,
    group: ParameterGroup,
    parent: Option<u32>,
    h: u32,
) -> Option<&'static Argument> {
    let (name, crc) = schema.field(group.path, h)?;
    let mut fields = ARGUMENTS.get(group.path)?.get(&h)?.iter().filter(|a| {
        a.parent == parent
            && a.slots == group.slots
            && a.crc == crc
            && a.coverage.contains(decoder, scope)
            && table::spelling(name, a.name, a.spelling)
    });
    let field = fields.next()?;
    if fields.next().is_some() {
        return None;
    }
    if field.crc == 3_965_480_401 {
        schema
            .group(group.path)?
            .repeated_array_element(parent?, "FVector", None)?;
    }
    Some(field)
}
