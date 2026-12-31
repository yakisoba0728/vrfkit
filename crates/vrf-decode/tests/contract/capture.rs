#![forbid(unsafe_code)]

use super::support::{Plan, RELEASE, registry, row};
use vrf_decode::{
    BuildId, Capture, Error, GameplayEffectSource, Route, Routes, Scope, Value, WireInput,
    wire::AssetId,
};
use vrf_records::{FieldValue, PacketSchema};
use vrf_testkit::{
    BitBuf, BitWrite,
    effects::active,
    gameplay_effects as fx,
    replication::*,
    schema::{Group, Guid, Name, Snapshot},
};

#[test]
fn public_refusal_messages_distinguish_wire_and_component_evidence() {
    use vrf_decode::aliases::Error as Alias;
    for (error, message) in [
        (Error::Unmeasured, "route not measured on this branch"),
        (
            Error::Declaration,
            "group, handle, checksum or live member declaration mismatch",
        ),
        (Error::Asset, "missing, split or malformed asset words"),
        (Error::Code, "unmeasured numeric code, width or raw field"),
        (Error::Health, "invalid damage or health RPC framing"),
    ] {
        assert_eq!(error.to_string(), message);
    }
    for (error, message) in [
        (Alias::Scope, "unmeasured component version or stream"),
        (
            Alias::Component,
            "wrong registered component, outer or reference",
        ),
        (
            Alias::Declaration,
            "missing or conflicting local declaration",
        ),
        (Alias::Value, "invalid component value window"),
        (
            Alias::Unobserved,
            "component value outside the measured set",
        ),
    ] {
        assert_eq!(error.to_string(), message);
    }
}

#[test]
fn disabled_empty_and_unknown_branch_capture() {
    let unknown = PacketSchema::empty();
    let mut capture = Capture::new(None, Scope::Main, Routes::NONE);
    let candidate = row("Example", 1, "RoundResults", 0, &vec![]);
    let fields = std::slice::from_ref(&candidate);
    capture.observe(WireInput::Block(fields), unknown).unwrap();
    assert!(capture.captured().is_none());
    assert_eq!(capture.counts().iter().count(), Route::ALL.len());
    assert_eq!(capture.counts().get(Route::RoundResults).observed, 0);
    let mut capture = Capture::for_branch("unknown", Routes::GAMEPLAY);
    assert_eq!(capture.captured(), Some(&[][..]));
    capture.observe(WireInput::Block(fields), unknown).unwrap();
    capture.observe(WireInput::Block(fields), unknown).unwrap();
    assert_eq!(capture.values().len(), 1);
    assert_eq!(capture.values()[0].value, Err(Error::Unmeasured));
    assert_eq!(capture.values()[0].source(fields), Some(fields));
    assert_eq!(capture.values()[0].source(&[]), None);
    capture.set_checkpoint();
    capture.clear_packet();
    assert_eq!(capture.scope(), Scope::Main);
    assert_eq!(capture.captured(), Some(&[][..]));
    assert_eq!(capture.into_counts().get(Route::RoundResults).unmeasured, 1);
    let build = BuildId::for_branch(RELEASE).unwrap();
    let mut snapshot = Capture::new(build, Scope::Checkpoint, Routes::all());
    snapshot.clear_packet();
    assert_eq!(snapshot.scope(), Scope::Checkpoint);
}

#[test]
fn asset_words_coalesce_only_inside_their_physical_source() {
    let gun = "/Game/Equippables/Guns/Example.Example_C";
    let words = [
        ("A", 2532819111),
        ("B", 2485766016),
        ("C", 2510043805),
        ("D", 2442512846),
    ];
    let mut group = Group::new(1, gun, 29);
    let mut fields = Vec::new();
    for (slot, (label, crc)) in (25..).zip(words) {
        group = group.field(slot, label, crc);
        fields.push(row(
            gun,
            slot,
            label,
            crc,
            &uint(u64::from(slot.wrapping_sub(26)), 32),
        ));
    }
    let reg = registry(Snapshot {
        groups: vec![group],
        guids: vec![],
    });
    let mut split = fields.clone();
    for r in &mut split[1..] {
        r.channel_index += 1
    }
    fields.extend(split);
    let mut cap = Capture::for_branch(RELEASE, Routes::all());
    cap.block(&reg, &fields[..4]);
    cap.block(&reg, &fields);
    let observed = cap.values();
    assert_eq!(observed[0].value, Ok(Value::Asset(AssetId([-1, 0, 1, 2]))));
    assert_eq!(observed[0].fields, 0..4);
    assert_eq!(observed[1].fields, 4..5);
    assert_eq!(observed[2].fields, 5..8);
    assert!(observed[1..].iter().all(|r| r.value == Err(Error::Asset)));
    let counts = cap.counts().get(Route::Skin);
    assert_eq!(
        (
            counts.observed,
            counts.decoded,
            counts.wire_errors,
            counts.consumed_bits,
            counts.leaves
        ),
        (3, 1, 2, 128, 4)
    );
}

#[test]
fn selected_properties_keep_ties_failures_and_current_registry_generations() {
    let plan = Plan::new(Route::TrackedRewards);
    let table = plan.live();
    let one = plan.field(&dense(&[vec![(30, uint(1, 32)), (32, uint(0, 3))]]));
    let mut wrong = one.clone();
    wrong.compatible_checksum = None;
    let mut invalid = one.clone();
    invalid.raw_bits = None;
    let ordinary = row("sample", 0, "Ignored", 0, &vec![true]);
    let fields = [ordinary, one.clone(), wrong, invalid, one];
    let mut cap = Capture::for_branch(RELEASE, Routes::GAMEPLAY);
    cap.observe(WireInput::Block(&fields[..3]), &table).unwrap();
    cap.observe(WireInput::Block(&fields), &table).unwrap();
    let rows = cap.values();
    assert_eq!(
        rows.iter().map(|r| r.fields.clone()).collect::<Vec<_>>(),
        [1..2, 2..3, 3..4, 4..5]
    );
    assert_eq!(rows[1].value, Err(Error::Declaration));
    assert!(matches!(rows[2].value, Err(Error::Array(_))));
    assert_eq!(rows[0].value, rows[3].value);
    let total = cap.counts().get(Route::TrackedRewards);
    assert_eq!(
        (
            total.observed,
            total.decoded,
            total.declaration_refusals,
            total.wire_errors,
            total.elements,
            total.leaves
        ),
        (4, 2, 1, 1, 2, 4)
    );
    let mut schema = plan.snapshot;
    schema.groups[0].fields.get_mut(&31).unwrap().checksum += 1;
    cap.clear_packet();
    cap.block(&registry(schema), &fields[..2]);
    assert_eq!(cap.values()[0].value, Err(Error::Declaration));
}

fn name(text: &str) -> BitBuf {
    let mut bits = vec![];
    Name::text(text).write_bits(&mut bits);
    bits
}

#[test]
fn eliminated_team_requires_the_watched_slots_only_when_present() {
    let mut plan = Plan::new(Route::RoundResults);
    let team = |text, n| {
        vec![
            (86, name(text)),
            (87, uint(n, 32)),
            (88, uint(n, 3)),
            (89, uint(1, 3)),
        ]
    };
    let mut round = vec![
        (82, uint(0, 3)),
        (83, name("Red")),
        (84, uint(1, 3)),
        (85, dense(&[team("Red", 1), team("Blue", 2)])),
        (91, uint(0, 4)),
    ];
    let first = plan.field(&array(3, &[(2, round.clone())]));
    round.push((92, dense(&[vec![(93, guid(44))]])));
    let second = plan.field(&array(3, &[(2, round)]));
    let fields = [first, second];
    plan.bound(44, 66, "RedTeam");
    let mut cap = Capture::for_branch(RELEASE, Routes::GAMEPLAY);
    cap.block(&plan.live(), &fields);
    assert_eq!(
        cap.values()[0].value.as_ref().unwrap().dimensions(),
        (1, 12)
    );
    assert_eq!(
        cap.values()[1].value.as_ref().unwrap().dimensions(),
        (1, 13)
    );
    plan.snapshot.groups[0].fields.remove(&93);
    cap.clear_packet();
    cap.block(&plan.live(), &fields);
    assert!(cap.values()[0].value.is_ok());
    assert_eq!(cap.values()[1].value, Err(Error::Declaration));
}

#[test]
fn branch_specific_component_code_domains_and_projection() {
    let mut plan = Plan::new(Route::ZoomTransition);
    plan.bound(68, 66, "ZoomMultiplier");
    let mut f = plan.field(&uint(0, 2));
    f.object_net_guid = Some(68);
    let live = plan.live();
    let mut cap = Capture::for_branch(RELEASE, Routes::all());
    cap.block(&live, std::slice::from_ref(&f));
    assert_eq!(cap.values()[0].value, Ok(Value::ZoomCode(0)));
    cap.clear_packet();
    cap.set_checkpoint();
    cap.block(&live, std::slice::from_ref(&f));
    assert_eq!(cap.values()[0].value, Err(Error::Code));
    f.value = FieldValue::I64(2);
    cap.clear_packet();
    cap.block(&live, &[f]);
    assert_eq!(cap.values()[0].value, Err(Error::Code));
}

#[test]
fn component_effect_class_tag_and_member_checks_are_independent() {
    let mut plan = Plan::new(Route::ActiveEffects);
    plan.bound(68, 66, "EffectManager");
    plan.bound(501, 503, "TestAsset_C");
    plan.bound(503, 0, "/Game/Synthetic/TestAsset");
    plan.snapshot.groups.push(
        Group::new(2, "NetworkGameplayTagNodeIndex", 6)
            .field(3, "FiringState.AmmoRemaining", 0)
            .field(4, "FXC.Direction", 0)
            .field(5, "FXC.Object", 0),
    );
    let mut f = plan.field(&dense(&[active(false, false)]));
    f.object_net_guid = Some(68);
    let mut cap = Capture::for_branch(RELEASE, Routes::all());
    cap.block(&plan.live(), std::slice::from_ref(&f));
    assert_eq!(
        cap.values()[0].value.as_ref().unwrap().dimensions(),
        (1, 15)
    );
    let mut bad = plan.snapshot.clone();
    bad.groups[1].fields.get_mut(&4).unwrap().checksum = 1;
    cap.clear_packet();
    cap.block(&registry(bad), std::slice::from_ref(&f));
    assert_eq!(cap.values()[0].value, Err(Error::Declaration));
    plan.snapshot.groups[0].fields.remove(&15);
    cap.clear_packet();
    cap.block(&plan.live(), &[f]);
    assert_eq!(cap.values()[0].value, Err(Error::Declaration));
}

#[test]
fn gameplay_effect_owner_and_envelope_guard_the_retained_original() {
    let mut plan = Plan::new(Route::GameplayEffects);
    plan.snapshot.guids = vec![
        Guid::new(68, 66, "AbilitiesAndBuffsComponent"),
        Guid::new(301, 0, "Effect"),
        Guid::new(191, 0, "Attribute"),
    ];
    let reg = plan.live();
    let body = fx::body(&fx::fields());
    let envelope = fx::tail(1, &body);
    let mut original = row(
        "AbilitiesAndBuffsComponent",
        u32::MAX,
        "__vrfkit_unresolved_class_net_cache_payload__",
        0,
        &envelope,
    );
    original.compatible_checksum = None;
    original.object_net_guid = Some(68);
    let mut cap = Capture::for_branch(RELEASE, Routes::all());
    cap.gameplay_effect(
        &reg,
        &[original],
        GameplayEffectSource::AbilitiesAndBuffs,
        None,
        None,
    );
    let expected = cap.values()[0].value.clone();
    assert_eq!(expected.as_ref().unwrap().dimensions(), (2, 16));
    let mut chained = row("AbilitiesAndBuffsComponent", 1, "_cnc_h1", 0, &body);
    chained.compatible_checksum = None;
    chained.object_net_guid = Some(68);
    let (bytes, n) = envelope.finish();
    let env = vrf_base::Cursor::with_bit_len(&bytes, n.into()).unwrap();
    cap.clear_packet();
    cap.observe(
        WireInput::GameplayEffect {
            fields: std::slice::from_ref(&chained),
            source: GameplayEffectSource::AbilitiesAndBuffs,
            envelope: Some(env.clone()),
            trap_class: None,
        },
        &reg,
    )
    .unwrap();
    assert_eq!(cap.values()[0].value, expected);
    chained.raw_bits.as_mut().unwrap()[1] ^= 1;
    cap.clear_packet();
    cap.gameplay_effect(
        &reg,
        &[chained],
        GameplayEffectSource::AbilitiesAndBuffs,
        Some(env),
        None,
    );
    assert_eq!(cap.values()[0].value, Err(Error::Declaration));
}
