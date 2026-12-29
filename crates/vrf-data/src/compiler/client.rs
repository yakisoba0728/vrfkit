use super::{Row, Strings, Tables, emit_packed, export, intern_slice, mask, package};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

mod live;

fn groups(r: &Row<'_>, opens: usize, sizes: usize, pool: &mut Vec<(u32, u64)>) -> String {
    let opened = r.streams(r.text(opens), true);
    let mut sizes_out = Vec::new();
    let mut seen = BTreeSet::new();
    let mut occupied = 0;
    if r.text(sizes) != "-" {
        for entry in r.text(sizes).split(',') {
            let (size, coverage) = entry
                .split_once('@')
                .unwrap_or_else(|| panic!("{}:{}: slot count needs coverage", r.path, r.line));
            let size = r.number(size);
            let bits = r.streams(coverage, false);
            r.require(
                size > 12 && seen.insert(size),
                "invalid or duplicate group size",
            );
            r.require(bits & occupied == 0, "multiple sizes in a stream");
            occupied |= bits;
            sizes_out.push((size, bits));
        }
    }
    r.require(
        opened & !occupied == 0,
        "open without a class group in this stream",
    );
    format!(
        "PackedGroups {{ opens:{}, sizes:{} }}",
        mask(opened),
        intern_slice(pool, sizes_out)
    )
}

fn quantity(r: &Row<'_>) -> String {
    let unit = match r.text(2) {
        "ms" => "Milliseconds",
        "cm" => "Centimetres",
        _ => panic!("{}:{}: unknown measurement unit", r.path, r.line),
    };
    let text = r.text(3);
    let (whole, fraction) = text.split_once('.').unwrap_or((text, "0"));
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    r.require(
        digits(whole) && (whole == "0" || !whole.starts_with('0')) && digits(fraction),
        "expected unsigned decimal",
    );
    let Ok(value) = text.parse::<f64>() else {
        panic!("{}:{}: expected decimal value", r.path, r.line);
    };
    r.require(value.is_finite() && value >= 0.0, "invalid quantity");
    format!("unit:Unit::{unit},value:{value:?}")
}

fn metric(r: &Row<'_>, strings: &mut Strings) -> String {
    let label = r.text(1);
    let kind = match label {
        "radiusCm" => "Radius",
        "innerRadiusCm" => "InnerRadius",
        "widthCm" => "Width",
        "lengthCm" => "Length",
        "thicknessCm" => "Thickness",
        "heightCm" => "Height",
        "windupMs" => "Windup",
        "activeDurationMs" => "ActiveDuration",
        "fadeMs" => "Fade",
        _ => {
            let name = label
                .strip_prefix('+')
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| panic!("{}:{}: unknown measurement", r.path, r.line));
            return format!("PackedMetric::Additional({})", strings.intern(name));
        }
    };
    r.require(
        label.ends_with("Cm") == (r.text(2) == "cm"),
        "wrong metric unit",
    );
    format!("PackedMetric::{kind}")
}

fn directory<'a>(r: &Row<'a>) -> &'a str {
    let path = r.required(0);
    // Package and generated export may differ in capitalization. Both
    // spellings are retained verbatim in the public index.
    r.require(
        path.starts_with("/Game/Characters/")
            && export(path)
            && path
                .rsplit_once('/')
                .and_then(|(_, leaf)| leaf.split_once('.'))
                .is_some_and(|(file, class)| {
                    class
                        .strip_suffix("_C")
                        .is_some_and(|stem| stem.eq_ignore_ascii_case(file))
                }),
        "invalid character path",
    );
    path.split('/').nth(3).unwrap()
}

pub(super) fn emit(t: &Tables<'_>, strings: &mut Strings) -> String {
    let mut out = String::new();
    let mut sizes = Vec::new();
    let mut agents = BTreeMap::new();
    let bodies = &t["bodies"];
    let classes = &t["classes"];
    let measures = &t["measurements"];
    for (rows, fields) in [(bodies, 1), (classes, 1), (measures, 1), (&t["tuning"], 2)] {
        for pair in rows.windows(2) {
            pair[1].require(
                pair[0].cells[..fields] <= pair[1].cells[..fields],
                "client index out of order",
            );
        }
    }

    out.push_str("#[derive(Clone,Copy,Debug,Eq,Hash,Ord,PartialEq,PartialOrd)]\n#[repr(u8)]\npub enum Agent {\n");
    for r in bodies {
        let dir = directory(r);
        r.require(
            dir.bytes().all(|b| b.is_ascii_alphanumeric())
                && dir.starts_with(|c: char| c.is_ascii_uppercase()),
            "invalid agent directory",
        );
        r.require(
            r.text(0) == format!("/Game/Characters/{dir}/{dir}_PC.{dir}_PC_C"),
            "invalid body",
        );
        let code = if dir == "AggroBot" { "Aggrobot" } else { dir };
        r.require(agents.insert(dir, code).is_none(), "duplicate agent");
        writeln!(out, "{code},").unwrap();
    }
    out.push_str("}\n");
    emit_packed(&mut out, "BODIES", "Body", bodies, |r| {
        let code = agents[directory(r)];
        r.require(r.text(2) != "-", "body without slots");
        format!(
            "path:{}, agent:Agent::{code}, codename:{}, groups:{}",
            strings.intern(r.text(0)),
            strings.intern(code),
            groups(r, 1, 2, &mut sizes)
        )
    });

    let mut primary = BTreeSet::new();
    emit_packed(&mut out, "MEASUREMENTS", "Measurement", measures, |r| {
        let path = r.required(0);
        let owner = classes
            .binary_search_by_key(&path, |c| c.text(0))
            .ok()
            .map(|i| &classes[i]);
        r.require(
            owner.is_some_and(|s| s.text(2) != "-"),
            "unlinked measurement",
        );
        let source = match r.required(4) {
            "." => path,
            asset => asset,
        };
        r.require(
            source.starts_with("/Game/") && (package(source) || export(source)),
            "invalid source asset path",
        );
        if !r.text(1).starts_with('+') {
            r.require(
                primary.insert((path, r.text(1))),
                "duplicate primary measurement",
            );
        }
        format!(
            "path:{},metric:{},{},source_asset:{},field:{}",
            strings.intern(path),
            metric(r, strings),
            quantity(r),
            strings.intern(source),
            strings.intern(r.required(5))
        )
    });
    let mut actors = BTreeMap::new();
    for &(path, slot, role) in live::LIVE {
        assert!(
            actors.insert(path, (slot, role)).is_none(),
            "duplicate actor {path}"
        );
    }
    emit_packed(&mut out, "CLASSES", "Spec", classes, |r| {
        let path = r.text(0);
        let code = r.required(1);
        r.require(
            agents.get(directory(r)).copied() == Some(code),
            "wrong character directory",
        );
        let slot = match r.text(2) {
            "-" => "None".to_owned(),
            s @ ("Ability1" | "Ability2" | "Grenade" | "Passive" | "Ultimate") => {
                format!("Some(Slot::{s})")
            }
            _ => panic!("{}:{}: invalid slot", r.path, r.line),
        };
        let category = match r.text(3) {
            "-" => "None".to_owned(),
            s @ ("blind" | "ground" | "projectile" | "smoke" | "summon" | "trap" | "wall") => {
                format!("Some(Category::{}{})", s[..1].to_ascii_uppercase(), &s[1..])
            }
            _ => panic!("{}:{}: invalid class category", r.path, r.line),
        };
        let ability = (r.text(4) != "-").then(|| r.required(4));
        r.require(
            ability.is_some() == (r.text(2) != "-"),
            "incomplete UI association",
        );
        r.require(ability.is_some() || r.text(8) != "-", "unlinked class");
        r.require(matches!(r.text(5), "0" | "1"), "invalid blueprint flag");
        let link = actors.remove(path);
        r.require(
            link.is_some() == (r.text(8) != "-"),
            "group and actor disagree",
        );
        let live = match link {
            Some((slot, role)) => {
                format!("Some(Live {{agent:Agent::{code},slot:Slot::{slot},role:Role::{role}}})")
            }
            None => "None".to_owned(),
        };
        let first = measures.partition_point(|m| m.text(0) < path);
        let end = measures.partition_point(|m| m.text(0) <= path);
        format!(
            "path:{},agent:Agent::{code},live:{live},ui_slot:{slot},client_category:{category},client_ability:{},blueprint:{},groups:{},references:{},first:{first},end:{end}",
            strings.intern(path),
            strings.optional(ability),
            r.text(5) == "1",
            groups(r, 6, 8, &mut sizes),
            mask(r.streams(r.text(7), true))
        )
    });
    assert!(
        actors.is_empty(),
        "replay actor missing from client snapshot"
    );
    emit_packed(&mut out, "TUNING", "Tuning", &t["tuning"], |r| {
        let table = r.required(0);
        r.require(
            table.starts_with("/Game/") && package(table),
            "invalid tuning table",
        );
        format!(
            "table:{},key:{},{}",
            strings.intern(table),
            strings.intern(r.required(1)),
            quantity(r)
        )
    });
    writeln!(out, "static SIZES: [(u32, BuildMask);{}] = [", sizes.len()).unwrap();
    for (size, bits) in sizes {
        writeln!(out, "({size},{}),", mask(bits)).unwrap();
    }
    out.push_str("];\n");
    out
}
