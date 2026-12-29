//! Plans reference shared sequences of rules, requirements and reserved slots.
//! Expand contiguous public slices only when the corresponding pool is needed.

use super::{Admission, BuildMask, DeclarationKind, Group, GroupRule, Requirement};
use crate::pool::{SliceRef, StrRef};
use std::sync::OnceLock;

struct PackedAdmission {
    profile: StrRef,
    groups: SliceRef,
    required: SliceRef,
    watch: SliceRef,
}

struct PackedRule {
    path: StrRef,
    slots: Option<u32>,
    holes: SliceRef,
}

enum PackedGroup {
    Exact(StrRef),
    Gun,
    Voice,
    CharacterExceptMage,
}

struct PackedField {
    alternative: u8,
    group: PackedGroup,
    name: StrRef,
    handle: u32,
    crc: u32,
    kind: DeclarationKind,
    spelling: Option<(StrRef, u32)>,
}

include!(concat!(env!("OUT_DIR"), "/routes.rs"));

fn rules(range: SliceRef) -> &'static [GroupRule] {
    static CACHE: OnceLock<[GroupRule; RULES.len()]> = OnceLock::new();
    if range.0 == range.1 {
        return &[];
    }
    range.get(CACHE.get_or_init(|| {
        std::array::from_fn(|i| {
            let rule = &RULES[i];
            GroupRule {
                path: rule.path.get(),
                slots: rule.slots,
                holes: rule.holes.get(HOLES),
            }
        })
    }))
}

fn fields(SliceRef(first, end): SliceRef) -> &'static [Requirement] {
    // Bound the stack used by first access. Overlap each window enough
    // to fit even the longest run starting at the last slot of a step.
    const STEP: usize = 64;
    const WIDTH: usize = STEP + LONGEST_RUN - 1;
    const COUNT: usize = (FIELDS.len() - WIDTH).div_ceil(STEP) + 1;
    static CACHE: [OnceLock<[Requirement; WIDTH]>; COUNT] = [const { OnceLock::new() }; COUNT];
    if first == end {
        return &[];
    }
    let first = usize::from(first);
    let page = (first / STEP).min(COUNT - 1);
    let base = (page * STEP).min(FIELDS.len() - WIDTH);
    let rows = CACHE[page].get_or_init(|| {
        std::array::from_fn(|i| {
            let field = &FIELDS[base + i];
            Requirement {
                alternative: field.alternative,
                group: match field.group {
                    PackedGroup::Exact(path) => Group::Exact(path.get()),
                    PackedGroup::Gun => Group::Gun,
                    PackedGroup::Voice => Group::Voice,
                    PackedGroup::CharacterExceptMage => Group::CharacterExceptMage,
                },
                name: field.name.get(),
                handle: field.handle,
                crc: field.crc,
                kind: field.kind,
                spelling: field.spelling.map(|(ty, crc)| (ty.get(), crc)),
            }
        })
    });
    &rows[first - base..usize::from(end) - base]
}

pub(super) fn admission(route: usize, column: usize) -> &'static Admission {
    static CACHE: [OnceLock<Admission>; PROFILES.len()] =
        [const { OnceLock::new() }; PROFILES.len()];
    let index = usize::from(PLANS[route][column]);
    CACHE[index].get_or_init(|| {
        let profile = &PROFILES[index];
        Admission {
            enabled: index != 0,
            profile: profile.profile.get(),
            groups: rules(profile.groups),
            required: fields(profile.required),
            watch: fields(profile.watch),
        }
    })
}
