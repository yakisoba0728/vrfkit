use super::{Row, Strings, Tables, emit_packed, emit_rows, index};
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn scalar(r: &Row<'_>, kind: &str) -> String {
    let ty = match kind {
        "flag" => "Flag",
        "i32" => "I32",
        "u32" => "U32",
        "i64" => "I64",
        "u64" => "U64",
        "f32" => "F32",
        "f64" => "F64",
        "word" => "Word",
        "ref" => "NetGuid",
        "packed" => "Packed",
        "name" => "Name",
        "attribute_path" => "AttributePath",
        "string" => "String",
        "tagged" => "TaggedString",
        "subject" => "Subject",
        "unique_subject" => "UniqueSubject",
        "text" => "Text",
        "vector" => "Vector",
        "quant1" => "Quantized(1)",
        "quant10" => "Quantized(10)",
        "quant100" => "Quantized(100)",
        "triple" => "Triple",
        "rotation" => "Rotation",
        "normal" => "Normal",
        _ => {
            let Some(s) = kind.strip_prefix("code") else {
                panic!("{}:{}: unknown scalar kind", r.path, r.line);
            };
            let width = r.number(s);
            r.require((1..=8).contains(&width), "code width outside 1..=8");
            return format!("Kind::Code({width})");
        }
    };
    format!("Kind::{ty}")
}

pub(super) fn layout(r: &Row<'_>, kind: &str) -> String {
    match kind {
        "array" => "Layout::Array(Resize::RequireEdits)".into(),
        "empty" => "Layout::Empty".into(),
        "opaque" => "Layout::Opaque".into(),
        "point" => "Layout::FalliblePoint".into(),
        _ => format!("Layout::Scalar({})", scalar(r, kind)),
    }
}

fn field<'a>(r: &Row<'a>) -> (&'a str, u32) {
    if r.text(8) == "-" {
        (r.text(3), r.num(5))
    } else {
        (r.text(8), r.num(9))
    }
}

fn bindings(t: &Tables<'_>, out: &mut String, strings: &mut Strings) {
    let spellings: BTreeSet<_> = t["spellings"].iter().map(|r| r.nonzero(0)).collect();
    for stem in ["analytics", "arrays", "properties"] {
        let name = stem.to_ascii_uppercase();
        let rows = &t[stem];
        let mut slots = BTreeMap::new();
        emit_packed(out, &name, "Binding", rows, |r| {
            let crc = r.nonzero(0);
            let label = r.required(1);
            let encoding = r.required(2);
            let receiver = r.group(3, false);
            let component = r.component(4);
            let (handle, count) = r.slot(5, 6);
            let parameter = r.text(8) != "-";
            r.require(
                receiver.ends_with("_ClassNetCache") == parameter,
                "invalid binding receiver",
            );
            r.require(
                parameter == label.contains('.'),
                "qualified argument label required",
            );
            r.require(
                (stem == "arrays") == (encoding == "array"),
                "wrong binding layout",
            );
            r.require(
                stem != "analytics" || encoding.starts_with("code"),
                "invalid numeric projection",
            );
            r.require(
                !label.ends_with('*') || (parameter && spellings.contains(&crc)),
                "missing spelling fingerprint",
            );
            let argument = if parameter {
                let (function, param) = label.split_once('.').unwrap();
                let path = r.group(8, true);
                r.require(
                    !param.trim().is_empty()
                        && !function.trim().is_empty()
                        && path.rsplit_once(':').is_some_and(|(_, f)| f == function),
                    "wrong parameter group",
                );
                let (h, n) = r.slot(9, 10);
                format!(
                    "Some(PackedArgument {{ function_checksum:{},group:{},handle:{h},slots:{n} }})",
                    r.nonzero(7),
                    strings.intern(path)
                )
            } else {
                r.require(
                    r.cells[7..11].iter().all(|s| *s == "-"),
                    "partial parameter descriptor",
                );
                "None".into()
            };
            let slot = slots
                .entry((receiver, handle, count, r.text(8), r.text(9), r.text(10)))
                .or_insert(0);
            r.require(
                *slot & r.mask == 0,
                "conflicting bindings in the same stream",
            );
            *slot |= r.mask;
            let layout = if stem == "arrays" {
                layout(r, encoding)
            } else {
                format!("Layout::Scalar({})", scalar(r, encoding))
            };
            format!(
                "compatible_checksum:{crc}, name:{}, layout:{layout}, receiver:{}, component:{component}, handle:{handle}, slots:{count}, argument:{argument}, coverage:{}",
                strings.intern(label),
                strings.intern(receiver),
                r.coverage()
            )
        });
        index(
            out,
            &format!("{name}_BY_CRC"),
            rows.iter().map(|r| r.num(0)),
        );
        index(
            out,
            &format!("{name}_BY_RECEIVER"),
            rows.iter().map(|r| (r.num(0), r.text(3))),
        );
        index(
            out,
            &format!("{name}_BY_FIELD"),
            rows.iter().map(|r| (r.num(0), field(r))),
        );
    }
}

fn members(t: &Tables<'_>, out: &mut String, strings: &mut Strings) {
    let rows = &t["members"];
    let roots: BTreeSet<_> = t["arrays"].iter().map(|r| r.num(0)).collect();
    let children: BTreeSet<_> = rows
        .iter()
        .filter(|r| r.text(6) == "array")
        .map(|r| (r.num(0), r.num(3)))
        .collect();
    emit_packed(out, "MEMBERS", "Member", rows, |r| {
        let (root, parent, relative, crc) =
            (r.nonzero(0), r.nonzero(1), r.nonzero(2), r.nonzero(3));
        r.require(
            roots.contains(&root) && (root == parent || children.contains(&(root, parent))),
            "unknown array root or parent",
        );
        let name = r.required(4);
        let fp = r.optional(5);
        r.require(
            name.ends_with('*') == fp.is_some(),
            "invalid member spelling fingerprint",
        );
        let repeated = (r.text(7) != "-").then(|| r.required(7));
        let width = r.optional(8);
        r.require(
            repeated.is_none() || relative == 1,
            "wrong relative handle for repeated field",
        );
        if let Some(w) = width {
            r.require(
                w <= 8 && repeated.is_some() && r.text(6) == format!("code{w}"),
                "inconsistent enum width",
            );
        }
        let repeated = strings.optional(repeated);
        format!(
            "root:{root},parent:{parent},relative_handle:{relative},compatible_checksum:{crc},name:{},spelling_crc:{fp:?},layout:{},repeated_type:{repeated},enum_width:{width:?},coverage:{}",
            strings.intern(name),
            layout(r, r.text(6)),
            r.coverage()
        )
    });
    index(
        out,
        "MEMBERS_BY_KEY",
        rows.iter()
            .map(|r| (r.num(3), r.num(0), r.num(1), r.num(2))),
    );
    emit_rows(out, "RESIZES", "ResizeRule", &t["resizes"], |r| {
        let crc = r.nonzero(0);
        r.require(
            roots.contains(&crc) || children.iter().any(|&(_, c)| c == crc),
            "resize without array",
        );
        format!("compatible_checksum:{crc},coverage:{}", r.coverage())
    });
    index(out, "RESIZES_BY_CRC", t["resizes"].iter().map(|r| r.num(0)));
    emit_rows(out, "SPELLINGS", "Spelling", &t["spellings"], |r| {
        format!(
            "compatible_checksum:{},spelling_crc:{}",
            r.nonzero(0),
            r.nonzero(1)
        )
    });
    index(
        out,
        "SPELLINGS_BY_CRC",
        t["spellings"].iter().map(|r| r.num(0)),
    );
}

fn ground(t: &Tables<'_>, out: &mut String, strings: &mut Strings) {
    let mut sizes = BTreeSet::new();
    let mut slots = BTreeMap::new();
    emit_packed(
        out,
        "GROUND_SOURCES",
        "GroundSource",
        &t["ground_sources"],
        |r| {
            let path = r.required(0);
            let (h, n) = (r.num(1), r.nonzero(2));
            r.require(
                matches!(
                    path,
                    "PatchVolume" | "/Script/DynamicVolume.GroundVolumeComponent"
                ) && matches!(h, 0 | u32::MAX),
                "unsupported ground source",
            );
            let slot = slots.entry((path, h)).or_insert(0);
            r.require(*slot & r.mask == 0, "conflicting ground group sizes");
            *slot |= r.mask;
            sizes.insert(n);
            format!(
                "receiver:{},handle:{h},slots:{n},coverage:{}",
                strings.intern(path),
                r.coverage()
            )
        },
    );
    index(
        out,
        "SOURCES_BY_KEY",
        t["ground_sources"].iter().map(|r| (r.text(0), r.num(1))),
    );
    emit_packed(out, "GROUND", "Ground", &t["ground"], |r| {
        let (h, n) = r.slot(1, 0);
        r.require(sizes.contains(&n), "ground member without source");
        let member = r.required(4);
        r.require(
            matches!(
                member,
                "Id" | "Active"
                    | "Status"
                    | "Segments"
                    | "Begin"
                    | "End"
                    | "Points"
                    | "Point"
                    | "Ceilings"
                    | "PointCeiling"
                    | "Distances"
                    | "PointDistance"
                    | "Junctions"
                    | "X"
                    | "Y"
                    | "TravelDistance"
                    | "Ceiling"
                    | "Floor"
            ),
            "invalid fragment member",
        );
        format!(
            "slots:{n},handle:{h},name:{},compatible_checksum:{},kind:GroundKind::{member},coverage:{}",
            strings.intern(r.required(2)),
            r.nonzero(3),
            r.coverage()
        )
    });
    index(
        out,
        "GROUND_BY_KEY",
        t["ground"].iter().map(|r| (r.num(0), r.num(1))),
    );
}

fn reward_key(r: &Row<'_>) -> [u32; 5] {
    [1, 2, 3, 4, 5].map(|i| r.num(i))
}

pub(super) fn emit(t: &Tables<'_>, strings: &mut Strings) -> String {
    let mut out = String::new();
    bindings(t, &mut out, strings);
    members(t, &mut out, strings);
    ground(t, &mut out, strings);
    emit_packed(&mut out, "LABELS", "Label", &t["labels"], |r| {
        format!(
            "compatible_checksum:{},raw:{},observed_behavior:{},coverage:{}",
            r.nonzero(0),
            r.num(1),
            strings.intern(r.required(2)),
            r.coverage()
        )
    });
    index(
        &mut out,
        "LABELS_BY_KEY",
        t["labels"].iter().map(|r| (r.num(0), r.num(1))),
    );
    emit_packed(
        &mut out,
        "REWARD_SHAPES",
        "RewardShape",
        &t["reward_shapes"],
        |r| {
            let key = reward_key(r);
            r.require(
                key[0] <= 3 && key[1] <= 1,
                "invalid reward source or strategy",
            );
            format!(
                "name:{},key:{key:?},coverage:{}",
                strings.intern(r.required(0)),
                r.coverage()
            )
        },
    );
    index(
        &mut out,
        "REWARDS_BY_KEY",
        t["reward_shapes"]
            .iter()
            .map(|r| (r.text(0), reward_key(r))),
    );
    out
}
