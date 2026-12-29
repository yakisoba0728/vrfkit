#![forbid(unsafe_code)]

//! A slow, independent model rebuilds lookup results from storage after
//! every edit. It exercises interactions between alias retirement, sparse
//! updates, renumbering, ambiguity and rejected crossed identities.

use crate::field;
use std::collections::{BTreeMap, BTreeSet};
use vrf_records::{NetFieldExportGroup as Group, Registry, SchemaError, SchemaLimits};

const SPELLINGS: &[&str] = &[
    "A",
    "Default__A",
    "Default__Default__A",
    "B",
    "Default__B",
    "A.B",
    "C.B",
    "/T/A.B",
    "/_Core/T/A.B",
    "/T/_Core/A.B",
    "Default__/T/A.B",
    "/T/A.D",
    "/Game/Characters/X.T",
    "/Game/Characters/_Core/X.T",
    "/Game/_Core/Characters/X.T",
    "/Game/Other/X.T",
    "G.\u{2603}",
    "X.",
    "",
    "Default__",
];

fn spellings(path: &str) -> Vec<String> {
    let mut out = vec![path.to_owned()];
    if let Some(bare) = path.strip_prefix("Default__") {
        out.push(bare.to_owned());
    } else if !path.contains(['/', ':', '.']) {
        out.push(format!("Default__{path}"));
    }
    if path.contains("/_Core/") {
        out.push(path.replacen("/_Core/", "/", 1));
    } else if let Some(tail) = path.strip_prefix("/Game/Characters/") {
        out.push(format!("/Game/Characters/_Core/{tail}"));
    }
    out
}

fn rebuild(groups: &[Group]) -> BTreeMap<String, usize> {
    let mut index = BTreeMap::new();
    for (pos, entry) in groups.iter().enumerate() {
        for spelling in spellings(&entry.path) {
            index.insert(spelling, pos);
        }
    }
    // Literal keys take precedence over later aliases.
    for (pos, entry) in groups.iter().enumerate() {
        index.insert(entry.path.clone(), pos);
    }
    index
}

fn charged(entry: &Group) -> usize {
    let aliases: usize = spellings(&entry.path).iter().map(String::len).sum();
    let leaf = entry
        .path
        .rsplit_once('.')
        .map_or(0, |(_, tail)| tail.len());
    entry.path.len()
        + aliases
        + leaf
        + entry
            .fields
            .iter()
            .flatten()
            .map(|f| f.name.len())
            .sum::<usize>()
}

#[test]
fn incremental_indexes_match_a_full_rebuild_through_mixed_edits() {
    let queries: BTreeSet<_> = SPELLINGS.iter().flat_map(|s| spellings(s)).collect();
    let mut registry =
        Registry::with_limits(SchemaLimits::default().with_max_lookup_rebuilds(10_000));
    let mut model: Vec<Group> = Vec::new();
    let mut index = BTreeMap::new();
    let mut state = 0x1234_5678u32;
    let mut draw = |bound| {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        state % bound
    };
    let mut generation = 0;
    let mut replacements = 0;
    let mut refusals = 0;
    for step in 0..4096 {
        let path = SPELLINGS[draw(SPELLINGS.len() as u32) as usize];
        let number = draw(12);
        let slots = draw(9);
        let mut input = Group::new(path.to_owned(), number, slots);
        let prefilled = draw(2) == 0;
        if prefilled && slots != 0 {
            let handle = draw(slots);
            let name = format!("F{}", draw(9));
            assert!(input.set_field(field(handle, &name, draw(4))));
        }

        let previous = model.clone();
        let by_number = model.iter().position(|g| g.path_name_index == number);
        let by_path = index.get(path).copied();
        let actual = if prefilled {
            registry.add_export_group(input.clone())
        } else {
            registry.declare_export_group(path.into(), number, slots)
        };
        match (by_path, by_number) {
            (Some(path_pos), Some(index_pos)) if path_pos != index_pos => {
                assert!(matches!(
                    actual,
                    Err(SchemaError::CrossedExportGroupIdentity { .. })
                ));
                refusals += 1;
            }
            (None, None) => {
                assert_eq!(actual, Ok(model.len()));
                model.push(input);
            }
            (None, Some(pos)) => {
                assert_eq!(actual, Ok(pos));
                model[pos] = input;
                replacements += 1;
            }
            (Some(pos), _) => {
                assert_eq!(actual, Ok(pos));
                // Overlay the old group's fields only at incoming holes.
                let old = &model[pos];
                input
                    .fields
                    .resize(old.fields.len().max(input.fields.len()), None);
                for (slot, old_value) in old.fields.iter().enumerate() {
                    if input.fields[slot].is_none() {
                        input.fields[slot].clone_from(old_value);
                    }
                }
                model[pos] = input;
            }
        }
        generation += u64::from(model != previous);
        index = rebuild(&model);
        assert_eq!(registry.groups(), model, "step {step}");
        assert_eq!(registry.schema_generation(), generation);
        assert_eq!(registry.replaced_export_groups(), replacements);
        assert_eq!(
            registry.field_slot_count(),
            model.iter().map(|g| g.fields.len()).sum::<usize>()
        );
        assert_eq!(
            registry.retained_string_bytes(),
            model.iter().map(charged).sum::<usize>()
        );
        for key in &queries {
            assert_eq!(
                registry.group_index_by_path(key),
                index.get(key).copied(),
                "key {key}, step {step}"
            );
        }
        for i in 0..12 {
            let expected = model.iter().find(|g| g.path_name_index == i);
            assert_eq!(registry.get_group_by_index(i), expected);
        }
        for leaf in ["B", "D", "T", "\u{2603}"] {
            let matching = model
                .iter()
                .filter(|g| g.path.ends_with(&format!(".{leaf}")))
                .collect::<Vec<_>>();
            let answer = match matching.as_slice() {
                [single] => Some(*single),
                _ => None,
            };
            assert_eq!(registry.unique_leaf_match(leaf), answer);
        }
    }
    assert!(refusals > 100 && replacements > 100 && generation > 100);
}
