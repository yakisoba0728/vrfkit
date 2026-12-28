use super::super::table::{Coverage, kind, number, rows};
use super::{Body, Decoder, Method, ParameterGroup, ParameterKind, Scope};
use std::sync::LazyLock;
use vrf_schema::FxHashMap;

type Directory<T> = FxHashMap<&'static str, FxHashMap<u32, Vec<T>>>;
const METHODS: &str = include_str!("../methods.tsv");
const ARGUMENTS: &str = include_str!("../arguments.tsv");

static CALLS: LazyLock<Directory<Method>> = LazyLock::new(|| {
    let mut index = Directory::default();
    for [
        name,
        receiver,
        h,
        crc,
        slots,
        owner,
        params,
        plen,
        shape,
        mask,
    ] in rows(METHODS)
    {
        let handle = number(h);
        let (body, handles) = match shape {
            "zero" => (Body::ZeroBits, 0),
            "omitted" => (Body::Omitted, 0),
            _ => {
                let mut handles = 0u64;
                for h in shape.split(',').map(number) {
                    assert!(h < 64 && h < number(plen) && (1u64 << h) > handles);
                    handles |= 1u64 << h;
                }
                (Body::Parameters, handles)
            }
        };
        let parameters = (params != "-").then(|| ParameterGroup {
            path: params,
            slots: number(plen),
        });
        assert_eq!(parameters.is_some(), body == Body::Parameters);
        let method = Method {
            name,
            receiver,
            handle,
            compatible_checksum: number(crc),
            slots: number(slots),
            component: match owner {
                "actor" => false,
                "component" => true,
                _ => panic!("method receiver"),
            },
            parameters,
            body,
            handles,
            coverage: Coverage::parse(mask),
        };
        index
            .entry(receiver)
            .or_default()
            .entry(handle)
            .or_default()
            .push(method);
    }
    index
});

pub(super) struct Argument {
    group_slots: u32,
    pub name: &'static str,
    pub crc: u32,
    pub kind: ParameterKind,
    coverage: Coverage,
}

static FIELDS: LazyLock<Directory<Argument>> = LazyLock::new(|| {
    let mut index = Directory::default();
    for [params, plen, h, name, crc, ty, mask] in rows(ARGUMENTS) {
        let kind = if let Some(width) = ty.strip_prefix("enum") {
            ParameterKind::Enum(width.parse().expect("measured enum width"))
        } else if ty == "array" {
            ParameterKind::Array
        } else {
            ParameterKind::Scalar(kind(ty))
        };
        let field = Argument {
            name,
            crc: number(crc),
            kind,
            group_slots: number(plen),
            coverage: Coverage::parse(mask),
        };
        index
            .entry(params)
            .or_default()
            .entry(number(h))
            .or_default()
            .push(field);
    }
    index
});

pub(super) fn methods(receiver: &str, h: u32) -> impl Iterator<Item = &'static Method> + use<> {
    CALLS
        .get(receiver)
        .and_then(|m| m.get(&h))
        .into_iter()
        .flatten()
}

#[cfg(test)]
pub(super) fn all() -> impl Iterator<Item = &'static Method> {
    CALLS
        .values()
        .flat_map(|by_slot| by_slot.values().flatten())
}

pub(super) fn argument(
    decoder: Decoder,
    scope: Scope,
    group: ParameterGroup,
    h: u32,
) -> Option<&'static Argument> {
    let mut matches = FIELDS
        .get(group.path)?
        .get(&h)?
        .iter()
        .filter(|a| a.group_slots == group.slots && a.coverage.contains(decoder, scope));
    let field = matches.next()?;
    matches.next().is_none().then_some(field)
}
