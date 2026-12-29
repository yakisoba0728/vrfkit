#[path = "tests/analytics.rs"]
mod analytics_tests;
#[path = "tests/casts.rs"]
mod cast_tests;
#[path = "tests/points.rs"]
mod point_tests;
#[path = "tests/properties.rs"]
mod properties_tests;
#[path = "tests/rounds.rs"]
mod round_tests;
pub(super) use properties_tests::payload;

use super::*;
use crate::gameplay::tests::{group_sized, set_field};
use crate::wire::tests::field;
use crate::{FieldRecord, FieldValue, PacketSchema};
use std::collections::BTreeSet;
use vrf_schema::NetGuidCache;
use vrf_testkit::{BitWrite, BitWriter};

fn decoder(version: &str) -> Decoder {
    Decoder::for_branch(&format!("++Ares-Core+release-{version}")).unwrap()
}

fn source(
    binding: &Binding,
    raw: &[u8],
    members: &[(u32, &str, u32)],
) -> (NetGuidCache, FieldRecord) {
    let mut cache = NetGuidCache::new();
    let (name, index) = if let Some(arg) = binding.argument {
        let (function, name) = binding.name.split_once('.').unwrap();
        group_sized(
            &mut cache,
            1,
            binding.receiver,
            binding.slots,
            [(binding.handle, function, arg.function_checksum)],
        );
        group_sized(
            &mut cache,
            2,
            arg.group,
            arg.slots,
            [(arg.handle, name, binding.compatible_checksum)],
        );
        (name, 2)
    } else {
        group_sized(
            &mut cache,
            1,
            binding.receiver,
            binding.slots,
            [(binding.handle, binding.name, binding.compatible_checksum)],
        );
        (binding.name, 1)
    };
    assert!(!name.is_empty());
    for &(relative, label, crc) in members {
        set_field(
            &mut cache,
            index,
            binding.field_handle() + relative,
            label,
            crc,
        );
    }
    let mut row = field(
        binding.receiver,
        binding.handle,
        binding.name,
        binding.compatible_checksum,
        raw,
    );
    if !binding.component {
        row.object_net_guid = None;
    }
    (cache, row)
}

fn one(h: u32, bytes: &[u8]) -> Vec<u8> {
    BitWriter::new()
        .int_packed(4)
        .int_packed(3)
        .int_packed(h + 1)
        .int_packed(bytes.len() as u32 * 8)
        .bytes(bytes)
        .int_packed(0)
        .int_packed(0)
        .finish()
        .0
}

fn binding(v: &str, scope: Scope, crc: u32) -> &'static Binding {
    decoder(v).array_bindings(crc, scope).next().unwrap()
}

#[test]
fn effect_parameters_retain_sparse_tags_and_explicit_zero_values() {
    let d = decoder("13.11");
    for (root, tag, data, label, width) in [
        (1776347100, 2145146086, 3654548506, "Float", 4),
        (303434240, 359220249, 364538706, "59", 24),
        (2603685570, 1012937640, 2873024973, "100", 1),
    ] {
        let b = binding("13.11", Scope::Main, root);
        let h = b.field_handle();
        let raw = one(h + 2, &vec![0; width]);
        let (cache, row) = source(b, &raw, &[(1, "58", tag), (2, label, data)]);
        let a = d
            .array(PacketSchema(&cache), &row, Scope::Main)
            .unwrap()
            .unwrap();
        let (index, name, zero) = match root {
            1776347100 => {
                let m = a.effect_floats().unwrap().next().unwrap();
                (m.index, m.tag_index, m.value == Some(0.0))
            }
            303434240 => {
                let m = a.effect_vectors().unwrap().next().unwrap();
                (
                    m.index,
                    m.tag_index,
                    m.value.unwrap().to_array() == [0.0; 3],
                )
            }
            _ => {
                let m = a.effect_objects().unwrap().next().unwrap();
                (m.index, m.tag_index, m.value == Some(0))
            }
        };
        assert_eq!((index, name, zero), (2, None, true));
        assert!(a.spotted_characters().is_none());
        let (cache, row) = source(b, &raw, &[(1, "58", tag), (2, label, data ^ 1)]);
        assert!(
            d.array(PacketSchema(&cache), &row, Scope::Main)
                .unwrap()
                .is_err()
        );
    }
    let b = binding("13.11", Scope::Main, 3592556648);
    let (cache, row) = source(b, &[0, 0], &[]);
    let empty = d
        .array(PacketSchema(&cache), &row, Scope::Main)
        .unwrap()
        .unwrap();
    assert_eq!(empty.spotted_characters().unwrap().len(), 0);
    assert!(empty.effect_vectors().is_none());
}

#[test]
fn every_registered_source_resolves_against_its_own_declarations() {
    assert!(Decoder::for_branch("13.11").is_none());
    assert!(Decoder::for_branch("++Ares-Core+release-13.03").is_none());
    let mut roots = BTreeSet::new();
    let mut paths = BTreeSet::new();
    let mut declarations = 0;
    for [crc, name, _, receiver, _, h, slots, _, _, ph, plen, mask] in table::rows(arrays::ROOTS) {
        let crc = table::number(crc);
        roots.insert(crc);
        let i = mask.bytes().position(|x| x != b'-').unwrap();
        let scope = if mask.as_bytes()[i] == b'C' {
            Scope::Checkpoint
        } else {
            Scope::Main
        };
        let d = decoder(table::VERSIONS[i]);
        let b = d
            .array_bindings(crc, scope)
            .find(|b| {
                b.receiver == receiver
                    && b.name == name
                    && b.handle == table::number(h)
                    && b.slots == table::number(slots)
                    && b.argument.is_none_or(|arg| {
                        arg.handle == table::number(ph) && arg.slots == table::number(plen)
                    })
            })
            .unwrap();
        let (cache, mut row) = source(b, &[0, 0], &[]);
        let update = d.array(PacketSchema(&cache), &row, scope).unwrap().unwrap();
        assert_eq!(update.binding, b);
        assert_eq!(update.delta.capacity, 0);
        assert!(update.delta.edits.is_empty());
        if update.path().is_some() {
            paths.insert(crc);
        }
        row.object_net_guid = Some(row.actor_net_guid);
        assert_eq!(
            d.array(PacketSchema(&cache), &row, scope),
            Some(Err(Error::Scope))
        );
        declarations += 1;
    }
    assert_eq!((roots.len(), paths.len(), declarations), (91, 7, 764));
}

#[test]
fn all_edges_have_unique_identities_and_repeated_recipes_reproduce() {
    let mut edges = BTreeSet::new();
    let mut nested = BTreeSet::new();
    let mut crc_set = BTreeSet::new();
    let mut repeated = BTreeSet::new();
    for [
        root,
        parent,
        rel,
        child,
        name,
        spelling,
        kind,
        cpp,
        width,
        mask,
    ] in table::rows(arrays::MEMBERS)
    {
        let (root, parent, child) = (
            table::number(root),
            table::number(parent),
            table::number(child),
        );
        assert!(edges.insert((root, parent, table::number(rel), child)));
        crc_set.insert(child);
        assert_eq!(name.ends_with('*'), spelling != "-");
        let _ = table::Coverage::parse(mask);
        let _ = table::layout(kind);
        if kind == "array" {
            nested.insert(child);
        }
        if cpp != "-" {
            assert_eq!(rel, "1");
            let expected = if width == "-" {
                vrf_schema::property_checksum(name, cpp, parent)
            } else {
                vrf_schema::enum_checksum(name, cpp, parent, width.parse().unwrap())
            };
            if spelling == "-" {
                assert_eq!(expected, Some(child), "{name}");
            } else {
                // Only the complete live name can reproduce a generated member.
                assert_eq!((cpp, width), ("FVector", "-"));
                assert_ne!(expected, Some(child));
                assert!(matches!(child, 157437919 | 3691946994));
            }
            repeated.insert(child);
        }
    }
    assert_eq!(
        (edges.len(), crc_set.len(), nested.len(), repeated.len()),
        (471, 447, 18, 48)
    );
    for [_, coverage] in table::rows(arrays::RESIZES) {
        assert!(coverage.bytes().all(|s| matches!(s, b'M' | b'-')));
    }
}

#[test]
fn the_same_rule_bytes_use_different_group_lengths_and_keep_nonboolean_codes() {
    let early = binding("11.06", Scope::Main, 2281685007);
    let current = binding("china-13.11", Scope::Checkpoint, 2281685007);
    assert_eq!((early.slots, current.slots), (51, 82));
    let raw = one(6, &[13]);
    let (mut cache, mut row) = source(early, &raw, &[(1, early.name, 3120757323)]);
    let d = decoder("11.06");
    let u = d
        .array(PacketSchema(&cache), &row, Scope::Main)
        .unwrap()
        .unwrap();
    assert_eq!(
        u.match_rules().unwrap().collect::<Vec<_>>(),
        [(2, Rule::GameRule(13))]
    );
    assert!(u.points().is_none());
    assert_eq!(
        decoder("13.11").array(PacketSchema(&cache), &row, Scope::Main),
        Some(Err(Error::Scope))
    );
    row.value = FieldValue::I64(13);
    assert_eq!(
        d.array(PacketSchema(&cache), &row, Scope::Main),
        Some(Err(Error::Projection))
    );
    row.value = FieldValue::None;
    set_field(&mut cache, 1, 6, early.name, 3120757322);
    assert_eq!(
        d.array(PacketSchema(&cache), &row, Scope::Main),
        Some(Err(Error::Declaration))
    );
    set_field(&mut cache, 1, 6, "GameRuleBoolValue", 3120757323);
    assert_eq!(
        d.array(PacketSchema(&cache), &row, Scope::Main),
        Some(Err(Error::Declaration))
    );
}

#[test]
fn inherited_point_argument_checks_both_groups_and_the_function_handle() {
    let b = binding("13.11", Scope::Main, 4144369403);
    let arg = b.argument.unwrap();
    assert_eq!((b.handle, arg.handle), (2, 0));
    let raw = one(1, &[0; 24]);
    let (mut cache, mut row) = source(b, &raw, &[(1, "InitialPoints", 3821313957)]);
    let d = decoder("13.11");
    let u = d
        .array(PacketSchema(&cache), &row, Scope::Main)
        .unwrap()
        .unwrap();
    assert_eq!(u.path(), Some(Path::Initial));
    let p = u.points().unwrap().next().unwrap();
    assert_eq!((p.index, p.coordinates.unwrap().to_array()), (2, [0.; 3]));
    assert_eq!(
        d.array(PacketSchema(&cache), &row, Scope::Checkpoint),
        Some(Err(Error::Scope))
    );
    row.handle = arg.handle;
    assert!(
        d.array(PacketSchema(&cache), &row, Scope::Main)
            .unwrap()
            .is_err()
    );
    row.handle = b.handle;
    set_field(
        &mut cache,
        1,
        b.handle,
        "MulticastInitializeFromPoints",
        arg.function_checksum ^ 1,
    );
    assert_eq!(
        d.array(PacketSchema(&cache), &row, Scope::Main),
        Some(Err(Error::Scope))
    );
    set_field(
        &mut cache,
        1,
        b.handle,
        "MulticastInitializeFromPoints",
        arg.function_checksum,
    );
    group_sized(
        &mut cache,
        3,
        "/Script/Test.Other:MulticastInitializeFromPoints",
        4,
        [(0, "InitialPoints", b.compatible_checksum)],
    );
    assert_eq!(
        d.array(PacketSchema(&cache), &row, Scope::Main),
        Some(Err(Error::Declaration))
    );
}

#[test]
fn empty_omitted_and_null_are_distinct_by_build_and_stream() {
    let b = binding("11.06", Scope::Main, 301884067);
    let d = decoder("11.06");
    let (cache, row) = source(b, &[2, 0, 0], &[]);
    let u = d
        .array(PacketSchema(&cache), &row, Scope::Main)
        .unwrap()
        .unwrap();
    assert!(u.delta.resize_only());
    assert_eq!(u.references().count(), 0);
    assert!(
        d.array(PacketSchema(&cache), &row, Scope::Checkpoint)
            .unwrap()
            .is_err()
    );
    let (cache, row) = source(
        b,
        &one(b.handle + 1, &[0]),
        &[(1, "PlayerArray", 2556172603)],
    );
    let u = d
        .array(PacketSchema(&cache), &row, Scope::Main)
        .unwrap()
        .unwrap();
    assert_eq!(u.references().next().map(|(i, _, n)| (i, n)), Some((2, 0)));
}

#[test]
fn reject_a_plausible_generated_label_with_the_wrong_suffix() {
    let b = binding("13.11", Scope::Main, 3189510968);
    let label = format!("TimeSlowGoal_3_{}", "0".repeat(32));
    let (cache, row) = source(
        b,
        &one(b.handle + 1, &1_f32.to_le_bytes()),
        &[(1, &label, 3168352887)],
    );
    assert_eq!(
        decoder("13.11").array(PacketSchema(&cache), &row, Scope::Main),
        Some(Err(Error::Declaration))
    );
}

#[test]
fn sparse_round_writes_do_not_turn_omissions_into_zeroes() {
    let b = binding("13.11", Scope::Checkpoint, 2783881932);
    let (cache, row) = source(
        b,
        &one(b.handle + 4, &0_i32.to_le_bytes()),
        &[(4, "EndOfRoundMoney", 37311277)],
    );
    let u = decoder("13.11")
        .array(PacketSchema(&cache), &row, Scope::Checkpoint)
        .unwrap()
        .unwrap();
    let value = u.round_balances().unwrap().next().unwrap();
    assert_eq!(
        (value.index, value.round, value.start_money, value.end_money),
        (2, None, None, Some(0))
    );
    assert!(u.slow_time().is_none());
    assert!(u.level_statuses().is_none());
    assert!(u.projectile_path().is_none());
    assert!(u.levitations().is_none());
}

const PARTICLES: [u32; 5] = [2128990497, 641767524, 1307891182, 3082188509, 1006746728];

#[test]
fn particle_declarations_bind_five_distinct_structs_and_refuse_suffix_drift() {
    use crate::wire::enums;
    let d = decoder("13.11");
    let codes = enums::Decoder::for_branch("++Ares-Core+release-13.11").unwrap();
    let mut seeds = BTreeSet::new();
    for root in PARTICLES {
        let b = binding("13.11", Scope::Main, root);
        let sig = enums::particle_time_dilation(root).unwrap();
        assert!(sig.nested && sig.generated && seeds.insert(sig.parent));
        let (cache, row) = source(b, &[0, 0], &[]);
        let schema = PacketSchema(&cache);
        assert_eq!(
            codes.decode(schema, &row, Scope::Main),
            Some(Ok(enums::Update::Array(vec![])))
        );
        let update = d.array(schema, &row, Scope::Main).unwrap().unwrap();
        assert_eq!(update.particles().unwrap().count(), 0);
        let earlier = enums::Decoder::for_branch("++Ares-Core+release-13.00").unwrap();
        assert_eq!(
            earlier.decode(schema, &row, Scope::Main),
            Some(Err(enums::Error::Scope))
        );
        let variant = enums::particle_variant(root).unwrap();
        assert_eq!((variant.parent, variant.width), (sig.parent, 3));
        assert!(variant.nested && variant.generated);
        for (h, desc) in [(26, variant), (27, sig)] {
            let bad = format!("{}_{}", desc.property, "01".repeat(16));
            let (cache, row) = source(
                b,
                &one(b.handle + h, &[0]),
                &[(h, &bad, desc.compatible_checksum)],
            );
            assert_eq!(
                d.array(PacketSchema(&cache), &row, Scope::Main),
                Some(Err(Error::Declaration))
            );
            assert_eq!(
                codes.decode(PacketSchema(&cache), &row, Scope::Main),
                Some(Err(enums::Error::Declaration))
            );
        }
        for (h, cpp) in [
            (1, "TSoftObjectPtr<UParticleSystem>"),
            (3, "FString"),
            (9, "int32"),
            (25, "float"),
        ] {
            let name = "Synthetic";
            let crc = vrf_schema::property_checksum(name, cpp, sig.parent).unwrap();
            assert!(particles::verifies(root, h, name, crc));
            assert!(!particles::verifies(root, h, name, crc ^ 1));
            assert!(!particles::verifies(root, h, "Changed", crc));
        }
    }
    assert!(enums::particle_time_dilation(0).is_none());
    assert!(enums::particle_variant(0).is_none());
}

#[test]
fn standalone_variant_code_has_its_own_actor_scope_and_observed_values() {
    use crate::wire::enums;
    let crc = 1744653283;
    let b = decoder("13.11")
        .scalar_bindings(crc, Scope::Main)
        .next()
        .unwrap();
    let (cache, mut row) = source(b, &[0], &[]);
    row.bit_count = 3;
    let current = enums::Decoder::for_branch("++Ares-Core+release-13.11").unwrap();
    let china = enums::Decoder::for_branch("++Ares-Core+release-china-13.11").unwrap();
    let schema = PacketSchema(&cache);
    let enums::Update::Direct(code) = current.decode(schema, &row, Scope::Main).unwrap().unwrap()
    else {
        panic!()
    };
    assert!(!code.observed());
    let begin = enums::particle_variant(PARTICLES[0]).unwrap();
    assert_eq!(code.signature.cpp_type, begin.cpp_type);
    assert!(begin.observed(0));
    assert!(begin.observed(1));
    assert!(!enums::particle_variant(PARTICLES[1]).unwrap().observed(1));
    assert_eq!(
        china.decode(schema, &row, Scope::Main),
        Some(Err(enums::Error::Scope))
    );
    row.bit_count = 4;
    assert_eq!(
        current.decode(schema, &row, Scope::Main),
        Some(Err(enums::Error::Value))
    );
}

#[test]
fn particle_offsets_keep_an_empty_slot_negative_priority_and_unseen_code() {
    let b = binding("13.11", Scope::Main, PARTICLES[0]);
    let sig = crate::wire::enums::particle_time_dilation(PARTICLES[0]).unwrap();
    let member = |rel, crc, bits, value| Member {
        field: Field {
            handle: b.handle + rel,
            compatible_checksum: crc,
        },
        bit_offset: 0,
        bit_count: bits,
        value: MemberValue::Scalar(value),
    };
    let edit = Edit {
        index: 2,
        members: vec![
            member(3, 1082532516, 32, Value::String(String::new())),
            member(9, 3660196024, 32, Value::I32(-1)),
            member(26, 1865242507, 3, Value::Code(0)),
            member(27, sig.compatible_checksum, 2, Value::Code(1)),
        ],
    };
    let update = ArrayUpdate {
        binding: b,
        delta: Delta {
            capacity: 4,
            edits: vec![edit],
        },
    };
    let item = update.particles().unwrap().next().unwrap();
    assert_eq!(item.index, 2);
    assert_eq!(item.attachment_slot, Some(""));
    assert_eq!(item.sort_priority, Some(-1));
    assert_eq!(item.first_person, None);
    assert_eq!(item.variant.unwrap().value, 0);
    assert!(item.variant.unwrap().observed());
    assert_eq!(item.time_dilation.unwrap().value, 1);
    assert!(!item.time_dilation.unwrap().observed());
}

#[test]
fn slot_modifiers_change_from_references_to_inline_codes_then_move_one_slot() {
    use crate::wire::enums;
    let root = vrf_schema::property_checksum("SlotModifiers", "TArray", 0).unwrap();
    let seed = vrf_schema::property_checksum("SlotModifiers", "FSlotModifier", root).unwrap();
    assert_eq!((root, seed), (94312920, 3445281665));
    for (version, slot, size) in [("12.03", 25, 32), ("12.04", 25, 33), ("13.09", 26, 34)] {
        let branch = format!("++Ares-Core+release-{version}");
        let codes = enums::Decoder::for_branch(&branch).unwrap();
        for scope in [Scope::Main, Scope::Checkpoint] {
            let b = binding(version, scope, root);
            assert_eq!((b.handle, b.slots), (slot, size));
            let (cache, row) = if size == 32 {
                source(b, &one(slot + 1, &[12]), &[(1, "SlotModifiers", 92768346)])
            } else {
                source(
                    b,
                    &one(slot + 2, &[0]),
                    &[(2, "AddedCompatibility", 615017706)],
                )
            };
            let schema = PacketSchema(&cache);
            let delta = decoder(version)
                .array(schema, &row, scope)
                .unwrap()
                .unwrap();
            let item = delta.slot_modifiers().unwrap().next().unwrap();
            assert_eq!(item.index, 2);
            assert_eq!(item.target_slot, None);
            if size == 32 {
                assert_eq!(item.component, Some(6));
                assert_eq!(item.added_compatibility, None);
                assert_eq!(codes.decode(schema, &row, scope), None);
            } else {
                assert_eq!(item.component, None);
                assert_eq!(item.added_compatibility, Some(0));
                let update = codes.decode(schema, &row, scope).unwrap().unwrap();
                let code = update.codes().next().unwrap();
                assert_eq!((code.signature.parent, code.value), (seed, 0));
                let (cache, row) =
                    source(b, &one(slot + 1, &[16]), &[(1, "TargetSlot", 117149320)]);
                let update = codes
                    .decode(PacketSchema(&cache), &row, scope)
                    .unwrap()
                    .unwrap();
                assert_eq!(update.codes().next().unwrap().value, 16);
            }
            let (cache, row) = source(
                b,
                &one(slot + 2, &[0]),
                &[(2, "AddedCompatibility", 916064802)],
            );
            assert!(
                decoder(version)
                    .array(PacketSchema(&cache), &row, scope)
                    .unwrap()
                    .is_err()
            );
        }
    }
}

#[test]
fn compatibility_code_on_the_old_component_requires_its_original_bound() {
    use crate::wire::enums::{Decoder as EnumDecoder, Error as EnumError};
    let early = EnumDecoder::for_branch("++Ares-Core+release-12.03").unwrap();
    let late = EnumDecoder::for_branch("++Ares-Core+release-12.04").unwrap();
    let b = decoder("12.03")
        .scalar_bindings(916064802, Scope::Main)
        .next()
        .unwrap();
    let (cache, row) = source(b, &[1], &[]);
    let schema = PacketSchema(&cache);
    for stream in [Scope::Main, Scope::Checkpoint] {
        let update = early.decode(schema, &row, stream).unwrap().unwrap();
        assert_eq!(update.codes().next().unwrap().value, 1);
        assert_eq!(
            late.decode(schema, &row, stream),
            Some(Err(EnumError::Scope))
        );
    }
}
