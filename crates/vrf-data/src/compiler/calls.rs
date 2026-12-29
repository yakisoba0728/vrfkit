//! ClassNetCache methods and instance support declarations.

use super::{
    Row, Strings, Tables, emit_packed, index, intern_slice,
    reflection::{layout, scalar},
};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

fn instance(r: &Row<'_>, strings: &mut Strings) -> String {
    let name = r.required(0);
    let context = r.required(2);
    let source = match r.required(1) {
        "component" => "Component",
        "nested" => "Nested",
        "actor" => "Actor",
        "level" => "Level",
        "placed" => "Placed",
        "map" => "MapTargeting",
        _ => panic!("{}:{}: invalid instance mode", r.path, r.line),
    };
    format!(
        "PackedInstance {{name:{},context:{},source:InstanceSource::{source}}}",
        strings.intern(name),
        strings.intern(context)
    )
}

type Parameters<'a> = BTreeMap<(&'a str, u32, u32), u64>;

fn parameters<'a>(
    t: &Tables<'a>,
    out: &mut String,
    strings: &mut Strings,
    inst: bool,
) -> Parameters<'a> {
    let (stem, ty) = if inst {
        ("instance_parameters", "InstanceParameter")
    } else {
        ("arguments", "Parameter")
    };
    let rows = &t[stem];
    let name = stem.to_ascii_uppercase();
    let fingerprints: BTreeSet<_> = t["spellings"].iter().map(|r| r.num(0)).collect();
    let mut available = Parameters::new();
    for r in rows {
        let (h, n) = r.slot(2, 1);
        let group = r.group(0, true);
        if !inst || r.text(6) == "-" {
            let entry = available.entry((group, n, h)).or_default();
            r.require(*entry & r.mask == 0, "overlapping argument declarations");
            *entry |= r.mask;
        }
    }
    emit_packed(out, &name, ty, rows, |r| {
        let (h, n) = r.slot(2, 1);
        let field = r.required(3);
        let crc = r.nonzero(4);
        let kind = r.required(5);
        let common = format!(
            "group:{},slots:{n},handle:{h},name:{},compatible_checksum:{crc},coverage:{}",
            strings.intern(r.text(0)),
            strings.intern(field),
            r.coverage()
        );
        if inst {
            let parent = (r.text(6) != "-").then(|| r.num(6));
            if let Some(p) = parent {
                r.require(
                    p < h
                        && available
                            .get(&(r.text(0), n, p))
                            .is_some_and(|mask| r.mask & !mask == 0),
                    "missing parent parameter",
                );
            }
            let fp = r.optional(7);
            r.require(
                field.ends_with('*') == fp.is_some(),
                "invalid parameter spelling",
            );
            format!(
                "{common},layout:{},parent:{parent:?},spelling_crc:{fp:?}",
                layout(r, kind)
            )
        } else {
            r.require(
                !field.ends_with('*') || fingerprints.contains(&crc),
                "missing generated spelling",
            );
            let encoded = if let Some(bits) = kind.strip_prefix("enum") {
                let width = r.number(bits);
                r.require((1..=8).contains(&width), "invalid enum width");
                format!("Enum({width})")
            } else if kind == "array" {
                "Array".into()
            } else {
                format!("Scalar({})", scalar(r, kind))
            };
            format!("{common},kind:ParameterKind::{encoded}")
        }
    });
    index(
        out,
        &format!("{name}_BY_KEY"),
        rows.iter().map(|r| (r.text(0), r.num(1), r.num(2))),
    );
    available
}

fn shape(r: &Row<'_>, params: &Parameters<'_>, function: &str, strings: &mut Strings) -> String {
    let i = r.cells.len() - 4;
    let body = match r.text(i + 2) {
        "zero" => "ZeroBits",
        "omitted" => "Omitted",
        _ => "Parameters",
    };
    if body != "Parameters" {
        r.require(
            r.text(i) == "-" && r.text(i + 1) == "-",
            "unexpected parameter group",
        );
        return format!("parameters:None,body:Body::{body},transmitted:0");
    }
    let path = r.group(i, true);
    let slots = r.nonzero(i + 1);
    r.require(
        path.rsplit_once(':').is_some_and(|(_, s)| s == function),
        "wrong method name in group",
    );
    let mut bits = 0u64;
    for h in r.sequence(r.text(i + 2)) {
        r.require(h < 64 && h < slots, "invalid transmitted handle");
        let mask = params.get(&(path, slots, h)).copied().unwrap_or_default();
        r.require(r.mask & !mask == 0, "unmeasured parameter in call shape");
        bits |= 1 << h;
    }
    format!(
        "parameters:Some(({}, {slots})),body:Body::{body},transmitted:{bits}",
        strings.intern(path)
    )
}

fn methods(t: &Tables<'_>, out: &mut String, strings: &mut Strings, inst: bool) {
    let params = parameters(t, out, strings, inst);
    let (stem, ty) = if inst {
        ("instance_methods", "InstanceMethod")
    } else {
        ("methods", "Method")
    };
    let rows = &t[stem];
    let name = stem.to_ascii_uppercase();
    emit_packed(out, &name, ty, rows, |r| {
        let (receiver, handle, slots, label, crc, owner) = if inst {
            (3, 5, 4, 6, 7, format!("instance:{}", instance(r, strings)))
        } else {
            (1, 2, 4, 0, 3, format!("component:{}", r.component(5)))
        };
        let (h, n) = r.slot(handle, slots);
        let path = r.group(receiver, false);
        let method = r.required(label);
        r.require(path.ends_with("_ClassNetCache"), "invalid method receiver");
        format!(
            "{owner},receiver:{},handle:{h},slots:{n},name:{},compatible_checksum:{},{},coverage:{}",
            strings.intern(path),
            strings.intern(method),
            r.nonzero(crc),
            shape(r, &params, method, strings),
            r.coverage()
        )
    });
    if inst {
        index(
            out,
            "INSTANCE_METHODS_BY_KEY",
            rows.iter().map(|r| (r.text(0), r.num(5))),
        );
        index(
            out,
            "INSTANCE_METHODS_BY_NAME",
            rows.iter().map(|r| r.text(0)),
        );
    } else {
        index(
            out,
            "METHODS_BY_KEY",
            rows.iter().map(|r| (r.text(1), r.num(2))),
        );
        index(
            out,
            "METHODS_BY_DECLARATION",
            rows.iter()
                .map(|r| (r.num(3), r.text(1), r.num(2), r.text(0))),
        );
    }
}

fn instances(t: &Tables<'_>, out: &mut String, strings: &mut Strings) {
    let values = &t["instance_values"];
    let known: BTreeMap<_, _> = values
        .iter()
        .enumerate()
        .map(|(i, r)| (r.nonzero(0), i))
        .collect();
    let mut width_pool = Vec::new();
    emit_packed(out, "INSTANCE_VALUES", "InstanceValue", values, |r| {
        let field = r.required(1);
        let fp = r.optional(2);
        r.require(
            field.ends_with('*') == fp.is_some(),
            "instance value needs a spelling",
        );
        let kind = r.required(3);
        let child = r.optional(4);
        let cpp = (r.text(5) != "-").then(|| r.required(5));
        r.require(
            child.is_some() == cpp.is_some() && cpp.is_some() == matches!(kind, "array" | "resize"),
            "inconsistent child type",
        );
        let layout = if kind == "resize" {
            "Layout::Array(Resize::AllowDoubleZero)".into()
        } else {
            layout(r, kind)
        };
        let widths = r.sequence(r.text(6));
        r.require(widths[0] != 0, "missing instance width");
        if let Some(width) = kind.strip_prefix("code") {
            r.require(widths == [r.number(width)], "code width mismatch");
        }
        format!(
            "compatible_checksum:{},name:{},spelling_crc:{fp:?},layout:{layout},child_checksum:{child:?},child_type:{},widths:{}",
            r.num(0),
            strings.intern(field),
            strings.optional(cpp),
            intern_slice(&mut width_pool, widths)
        )
    });
    writeln!(
        out,
        "static WIDTHS: [u32;{}] = {width_pool:?};",
        width_pool.len()
    )
    .unwrap();
    index(
        out,
        "INSTANCE_VALUES_BY_CRC",
        values.iter().map(|r| r.num(0)),
    );
    let props = &t["instance_properties"];
    let mut used = BTreeSet::new();
    let mut bindings = Vec::new();
    let mut row_index = 0;
    let mut fields = Vec::new();
    emit_packed(out, "INSTANCE_PROPERTIES", "InstanceProperty", props, |r| {
        let instance = instance(r, strings);
        let support = r.group(3, false);
        let slots = r.nonzero(4);
        let mut handles = Vec::new();
        for pair in r.text(5).split(',') {
            let (h, c) = pair
                .split_once('=')
                .unwrap_or_else(|| panic!("{}:{}: invalid handle pair", r.path, r.line));
            let (handle, crc) = (r.number(h), r.number(c));
            r.require(
                handle < slots && handles.last().is_none_or(|&(prev, _)| prev < handle),
                "invalid instance handle",
            );
            r.require(known.contains_key(&crc), "unknown instance checksum");
            r.require(
                used.insert((r.text(0), r.text(1), r.text(2), support, slots, handle, crc)),
                "duplicate instance property",
            );
            handles.push((handle, crc));
            bindings.push((row_index, handle, known[&crc]));
        }
        row_index += 1;
        format!(
            "instance:{instance},support:{},slots:{slots},fields:{},coverage:{}",
            strings.intern(support),
            intern_slice(&mut fields, handles),
            r.coverage()
        )
    });
    index(
        out,
        "INSTANCE_PROPERTIES_BY_NAME",
        props.iter().map(|r| r.text(0)),
    );
    writeln!(
        out,
        "static INSTANCE_FIELDS: [(u32,u32);{}] = {fields:?};",
        fields.len()
    )
    .unwrap();
    writeln!(
        out,
        "static INSTANCE_BINDINGS_DATA: [PackedInstanceBinding;{}] = [",
        bindings.len()
    )
    .unwrap();
    for &(row, handle, value) in &bindings {
        writeln!(
            out,
            "PackedInstanceBinding {{ group:{row}, handle:{handle}, value:{value} }},"
        )
        .unwrap();
    }
    out.push_str("];\npub static INSTANCE_BINDINGS: &[InstanceBinding] = &crate::pool::expanded!(INSTANCE_BINDINGS_DATA);\n");
    index(
        out,
        "INSTANCE_BINDINGS_BY_KEY",
        bindings
            .into_iter()
            .map(|(row, handle, _)| (props[row].text(0), handle)),
    );
}

pub(super) fn emit(t: &Tables<'_>, out: &mut String, strings: &mut Strings) {
    methods(t, out, strings, false);
    methods(t, out, strings, true);
    instances(t, out, strings);
}
