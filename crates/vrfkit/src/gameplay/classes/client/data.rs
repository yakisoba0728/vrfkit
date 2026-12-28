//! Checked-in data is shared with the Python reader. The tables only
//! contain approved class, slot, evidence, measurement and tuning columns.

use super::{Agent, Category, Coverage, Groups, Measurement, Metric, Slot, Spec, Tuning, Unit};
use crate::wire::reflection::rows;
use std::sync::LazyLock;

fn groups(opens: &str, slots: &str) -> Groups {
    let sizes = slots
        .split(',')
        .filter(|s| *s != "-")
        .map(|pair| {
            let (size, streams) = pair.split_once('@').expect("class group size");
            let size = size.parse().expect("group slots");
            assert!(size > 12 && streams.as_bytes().iter().any(|&b| b != b'-'));
            (size, Coverage::parse_optional(streams))
        })
        .collect();
    Groups {
        opens: Coverage::parse_optional(opens),
        sizes,
    }
}

pub(super) static BODIES: LazyLock<Vec<(Agent, Groups)>> = LazyLock::new(|| {
    rows(include_str!("bodies.tsv"))
        .map(|[path, opens, slots]| {
            let agent = Agent::from_character_class(path).expect("exact character body");
            (agent, groups(opens, slots))
        })
        .collect()
});

pub(super) static SPECS: LazyLock<Vec<Spec>> = LazyLock::new(|| {
    let mut specs = Vec::<Spec>::new();
    for [
        path,
        code,
        slot,
        category,
        ability,
        blueprint,
        opens,
        refs,
        sizes,
    ] in rows(include_str!("classes.tsv"))
    {
        assert!(specs.last().is_none_or(|prev| prev.path < path));
        let agent = BODIES
            .iter()
            .find(|(a, _)| a.codename() == code)
            .expect("agent code")
            .0;
        let live = super::super::lookup(path);
        let ui_slot = match slot {
            "Ability1" => Some(Slot::Ability1),
            "Ability2" => Some(Slot::Ability2),
            "Grenade" => Some(Slot::Grenade),
            "Passive" => Some(Slot::Passive),
            "Ultimate" => Some(Slot::Ultimate),
            "-" => None,
            _ => panic!("client slot"),
        };
        let client_category = match category {
            "blind" => Some(Category::Blind),
            "ground" => Some(Category::Ground),
            "projectile" => Some(Category::Projectile),
            "smoke" => Some(Category::Smoke),
            "summon" => Some(Category::Summon),
            "trap" => Some(Category::Trap),
            "wall" => Some(Category::Wall),
            "-" => None,
            _ => panic!("client category"),
        };
        let blueprint = match blueprint {
            "1" => true,
            "0" => false,
            _ => panic!("blueprint flag"),
        };
        assert_eq!(live.is_some(), sizes != "-");
        assert!(live.is_none_or(|c| c.ability.is_some_and(|a| a.agent == agent)));
        assert_eq!(ui_slot.is_some(), ability != "-");
        specs.push(Spec {
            path,
            agent,
            live,
            ui_slot,
            client_category,
            client_ability: (ability != "-").then_some(ability),
            blueprint,
            groups: groups(opens, sizes),
            references: Coverage::parse_optional(refs),
            measurements: Vec::new(),
        });
    }
    for [path, name, unit, value, source, field] in rows(include_str!("measurements.tsv")) {
        let index = specs
            .binary_search_by(|s| s.path.cmp(path))
            .expect("measurement owner");
        let spec = &mut specs[index];
        assert!(spec.ui_slot.is_some());
        let (value, unit) = quantity(value, unit);
        let metric = match name {
            "radiusCm" => Metric::Radius,
            "innerRadiusCm" => Metric::InnerRadius,
            "widthCm" => Metric::Width,
            "thicknessCm" => Metric::Thickness,
            "lengthCm" => Metric::Length,
            "heightCm" => Metric::Height,
            "windupMs" => Metric::Windup,
            "activeDurationMs" => Metric::ActiveDuration,
            "fadeMs" => Metric::Fade,
            _ => Metric::Additional(name.strip_prefix('+').expect("supplementary property")),
        };
        if !matches!(metric, Metric::Additional(_)) {
            assert_eq!(unit == Unit::Centimetres, name.ends_with("Cm"));
            assert!(spec.measurements.iter().all(|m| m.metric != metric));
        }
        spec.measurements.push(Measurement {
            metric,
            unit,
            value,
            source_asset: if source == "." { spec.path } else { source },
            field,
        });
    }
    specs
});

fn quantity(value: &str, unit: &str) -> (f64, Unit) {
    let unit = match unit {
        "cm" => Unit::Centimetres,
        "ms" => Unit::Milliseconds,
        _ => panic!("measurement unit"),
    };
    let number: f64 = value.parse().expect("measurement value");
    assert!(number.is_finite() && number >= 0.0);
    (number, unit)
}

pub(super) static TUNING: LazyLock<Vec<Tuning>> = LazyLock::new(|| {
    let mut result = Vec::<Tuning>::new();
    for [table, key, unit, value] in rows(include_str!("tuning.tsv")) {
        let (value, unit) = quantity(value, unit);
        assert!(
            result
                .last()
                .is_none_or(|r| (r.table, r.key) < (table, key))
        );
        result.push(Tuning {
            table,
            key,
            unit,
            value,
        });
    }
    result
});
