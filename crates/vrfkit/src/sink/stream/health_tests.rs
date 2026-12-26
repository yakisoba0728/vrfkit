//! Synthetic complete calls at the live RPC callback, with the original
//! bit window and the same declarations used to produce field rows.

use super::*;
use crate::sink::test_fixtures::Rig;
use crate::wire::{
    Error, Routes, Value,
    health::{self, Update},
};
use vrf_testkit::{BitWrite, BitWriter, life_change};

const BUILD: &str = "++Ares-Core+release-13.11";
const CNC: &str = "/Script/ShooterGame.DamageableComponent_ClassNetCache";
const TEST: &str = "/Game/Test/Subject";
const HEAL: Function = (6, "MulticastNotifyHeal", 791426194, 11);
const DECAY: Function = (7, "MulticastNotifyOverhealDecay", 1072798296, 11);
const SECTION: Function = (8, "MulticastSectionLifeChange", 1280092974, 12);
type Function = (u32, &'static str, u32, u32);
type Member = (u32, &'static str, u32);
const SHARED: &[Member] = &[
    (1, "LifeChangeBySection", 163390906),
    (2, "ChangedComponent", 432306714),
    (3, "LifeResult", 1180204994),
    (4, "DeltaLife", 3211876783),
    (5, "bAliveAfterChange", 2136162893),
    (7, "EventInstigator", 3087885251),
    (8, "EventInstigatorPawn", 3901949544),
];

fn register(rig: &mut Rig, id: u32, name: &str, owner: Option<u32>) {
    rig.cache
        .set_net_guid_path(id, name, owner.map(NetworkGuid))
        .unwrap();
}

fn fixture(branch: &str, function: Function, members: &[Member], class: &str) -> Rig {
    let mut rig = Rig::default();
    rig.records.set_wire_capture(Routes::ALL, branch);
    let (slot, name, crc, size) = function;
    rig.declare_group(1, CNC, if slot == 3 { 6 } else { 9 }, [(slot, name, crc)]);
    rig.declare_group(
        2,
        format!("/Script/ShooterGame.DamageableComponent:{name}"),
        size,
        members.iter().copied(),
    );
    register(&mut rig, 102, "DamageHandlerComponent", Some(8));
    register(&mut rig, 104, "HealthDamageSection", Some(8));
    let path = class.rsplit('/').next().unwrap();
    register(&mut rig, 501, &format!("Default__{path}_C"), Some(503));
    register(&mut rig, 503, class, None);
    set_channel_archetype(&mut rig.state, 9, NetworkGuid(8), NetworkGuid(501));
    rig
}

fn emit(
    rig: &mut Rig,
    branch: &str,
    slot: u32,
    bits: &BitWriter,
    placed: bool,
) -> Result<health::Call, Error> {
    read(rig.sink(), branch, slot, bits, placed)
}

fn read(
    mut sink: ExportSink<'_>,
    branch: &str,
    slot: u32,
    bits: &BitWriter,
    placed: bool,
) -> Result<health::Call, Error> {
    sink.enable_measured_array_routes(branch);
    sink.set_current_group_path(CNC.into());
    sink.current_channel = 9;
    sink.current_actor_guid = if placed { 11 } else { 8 };
    sink.current_object_guid = Some(if placed { 13 } else { 102 });
    let (bytes, width) = bits.finish();
    sink.on_rpc(
        slot,
        width,
        BitReader::with_bit_len(&bytes, width.into()).unwrap(),
    );
    sink.records.finish_wire_block(sink.cache);
    let wire = sink.records.wire.as_ref().unwrap();
    let [obs] = wire.rows.as_slice() else {
        panic!("{:?}", wire.rows)
    };
    let fields = &sink.records.fields;
    assert_eq!(obs.fields, 0..fields.len());
    let stats = wire.counts.get(obs.route);
    assert_eq!(stats.observed, 1);
    assert_eq!(
        stats.decoded + stats.unmeasured + stats.declaration_refusals + stats.wire_errors,
        1
    );
    if let Err(e) = &obs.value {
        assert_eq!(
            (stats.consumed_bits, stats.elements, stats.leaves),
            (0, 0, 0)
        );
        return Err(e.clone());
    }
    let Ok(Value::Health(call)) = &obs.value else {
        panic!()
    };
    assert_eq!(call.rpc_bits, width);
    let direct = fields.iter().filter(|r| r.compatible_checksum.is_some());
    assert_eq!(u64::from(call.parameter_count), stats.leaves);
    assert_eq!(u64::from(call.parameter_bits), stats.consumed_bits);
    assert_eq!(
        direct.clone().map(|f| f.bit_count).sum::<u32>(),
        call.parameter_bits
    );
    assert_eq!(direct.count(), stats.leaves as usize);
    assert_eq!(stats.elements, 1);
    Ok(call.clone())
}

fn param(w: &mut BitWriter, h: u32, body: &[bool]) {
    w.int_packed(h + 1)
        .int_packed(body.len() as u32)
        .extend_bits(body);
}

fn sections(h: u32, component: u32, delta: f32, n: u32) -> BitWriter {
    let mut items = BitWriter::new();
    items.int_packed(n);
    for i in 0..n {
        life_change(&mut items, h, i, component + i * 2, 0.75, delta, true);
    }
    items.int_packed(0);
    items
}

fn healing(function: Function, branch: &str, class: &str) -> Rig {
    let mut fields = SHARED.to_vec();
    if function == DECAY {
        fields.extend([
            (0, "DecayApplied", 1863096949),
            (9, "DecayCauser", 3648603088),
        ]);
    } else {
        fields.extend([(0, "HealTaken", 1894010429), (9, "HealCauser", 546618027)]);
    }
    fixture(branch, function, &fields, class)
}

fn change(amount: f32, delta: f32, component: u32, end: u32) -> BitWriter {
    let mut w = vec![false];
    param(&mut w, 0, BitWriter::new().f32(amount));
    param(&mut w, 1, &sections(1, component, delta, 1));
    for h in 7..end {
        param(
            &mut w,
            h,
            BitWriter::new().int_packed(if h == 8 { 8 } else { 0 }),
        );
    }
    w.int_packed(0);
    w
}

#[test]
fn signed_deltas_and_explicit_null_are_independent_of_the_parent_amount() {
    let mut rig = healing(DECAY, BUILD, TEST);
    let bits = change(2., -2., 104, 10);
    let call = emit(&mut rig, BUILD, 7, &bits, false).unwrap();
    assert_eq!(rig.records.fields.len(), 9);
    assert_eq!(call.parameter_count, 5);
    let Update::OverhealDecay(v) = call.update else {
        panic!()
    };
    assert_eq!(
        (v.decay_applied, v.change.delta_life, v.decay_causer),
        (2., -2., 0)
    );
    assert_eq!(v.change.component_net_guid, 104);

    let mut rig = healing(HEAL, BUILD, TEST);
    let call = emit(&mut rig, BUILD, 6, &change(-0., 0., 104, 10), false).unwrap();
    let Update::Heal(v) = call.update else {
        panic!()
    };
    assert_eq!(v.heal_taken.to_bits(), (-0f32).to_bits());
    assert_eq!(v.change.delta_life.to_bits(), 0);
    assert_eq!(
        (v.heal_causer, v.event_instigator, v.event_instigator_pawn),
        (Some(0), Some(0), Some(8))
    );
}

#[test]
fn original_envelope_and_exact_direct_fields_are_both_required() {
    let bits = change(1., 1., 104, 10);
    let mut bad = Vec::new();
    let mut prefix = bits.clone();
    prefix[0] = true;
    bad.push(prefix);
    let mut extended = bits.clone();
    extended.bit(false);
    bad.push(extended);
    let mut overlong = bits.clone();
    overlong[1] = true;
    overlong.splice(9..9, [false; 8]);
    bad.push(overlong);
    bad.push(bits[..bits.len() - 8].to_vec());
    let mut duplicate = bits.clone();
    duplicate.splice(1..1, bits[1..49].iter().copied());
    bad.push(duplicate);
    bad.push(change(1., f32::NAN, 104, 10));
    bad.push(change(f32::INFINITY, 1., 104, 10));
    bad.push(change(1., 1., 104, 9));
    bad.push(change(1., 1., 104, 8));
    for (i, b) in bad.iter().enumerate() {
        let mut rig = healing(HEAL, BUILD, TEST);
        assert!(emit(&mut rig, BUILD, 6, b, false).is_err(), "case {i}");
        assert!(!rig.records.fields.is_empty());
    }
}

#[test]
fn reject_an_unmeasured_branch_or_checkpoint_and_changed_declarations() {
    let bits = change(1., 1., 104, 10);
    let early = "++Ares-Core+release-11.06";
    let f = (3, HEAL.1, HEAL.2, HEAL.3);
    let mut rig = healing(f, early, TEST);
    assert!(emit(&mut rig, early, 3, &bits, false).is_ok());
    let mut rig = healing(HEAL, BUILD, TEST);
    let mut sink = rig.sink();
    sink.enable_checkpoint_block_context(vrf_export::CheckpointIdentity::new(1, "test"), 0, 0);
    assert_eq!(read(sink, BUILD, 6, &bits, false), Err(Error::Unmeasured));
    for branch in ["++Ares-Core+release-13.00", "++Ares-Core+release-13.12"] {
        assert_eq!(
            emit(&mut healing(HEAL, branch, TEST), branch, 6, &bits, false),
            Err(Error::Unmeasured)
        );
    }
    let mut fields = SHARED.to_vec();
    fields.extend([(0, "HealTaken", 1894010429), (9, "HealCauser", 546618027)]);
    for i in 0..fields.len() {
        let mut altered = fields.clone();
        altered[i].2 ^= 1;
        let mut rig = fixture(BUILD, HEAL, &altered, TEST);
        assert!(
            emit(&mut rig, BUILD, 6, &bits, false).is_err(),
            "slot {}",
            fields[i].0
        );
    }
}

#[test]
fn shorter_heals_need_the_exact_character_section_and_build() {
    let phoenix = "/Game/Characters/Phoenix/Phoenix_PC";
    let grenadier = "/Game/Characters/Grenadier/Grenadier_PC";
    for (class, end) in [(phoenix, 9), (grenadier, 7)] {
        let bits = change(0.75, 0.75, 104, end);
        let call = emit(&mut healing(HEAL, BUILD, class), BUILD, 6, &bits, false).unwrap();
        let Update::Heal(h) = call.update else {
            panic!()
        };
        assert_eq!(h.heal_causer, None);
        assert_eq!(h.event_instigator_pawn, (end == 9).then_some(8));
        let branch = "++Ares-Core+release-12.08";
        assert!(emit(&mut healing(HEAL, branch, class), branch, 6, &bits, false).is_err());
        for b in [
            change(0.75, 0., 104, end),
            change(0.75, 0.75, 0, end),
            change(2., 2., 104, end),
            change(0.75, 0.75, 104, 16 - end),
        ] {
            assert!(emit(&mut healing(HEAL, BUILD, class), BUILD, 6, &b, false).is_err());
        }
    }
}

#[test]
fn placed_actor_requires_the_whole_static_chain() {
    let registry = [
        (11, "WindowShieldA3", Some(17)),
        (13, "DamageHandlerComponent", Some(11)),
        (15, "ChildRegionDamageSection", Some(11)),
        (17, "PersistentLevel", Some(19)),
        (19, "Juliett_Gameplay", Some(21)),
        (21, "/Game/Maps/Juliett/Juliett_Gameplay", None),
    ];
    for missing in [0, 11, 13, 15, 17, 19, 21] {
        let mut rig = healing(HEAL, BUILD, TEST);
        for (id, name, owner) in registry {
            if id != missing {
                register(&mut rig, id, name, owner);
            }
        }
        let result = emit(&mut rig, BUILD, 6, &change(1., 1., 15, 7), true);
        assert_eq!(result.is_ok(), missing == 0, "omitted {missing} {result:?}");
    }
}

#[test]
fn independent_section_updates_are_multi_section_and_keep_the_original_order() {
    let fields = [
        (0, "LifeChangeEvents", 785272984),
        (1, "ChangedComponent", 1916404200),
        (2, "LifeResult", 2548634715),
        (3, "DeltaLife", 1295195562),
        (4, "bAliveAfterChange", 68895389),
        (6, "bAliveOnServer", 4168057455),
        (7, "Character", 3546095736),
        (8, "NetTimestamp", 80663166),
        (9, "RespawnNumber", 3939115845),
        (10, "LifeChangeEventIndex", 4106646596),
    ];
    let branch = "++Ares-Core+release-12.11";
    for n in [1, 2, 3, 4, 5] {
        let mut rig = fixture(branch, SECTION, &fields, TEST);
        let mut bits = vec![false];
        param(&mut bits, 0, &sections(0, 104, -0.5, n));
        param(&mut bits, 6, &[true]);
        param(&mut bits, 7, BitWriter::new().int_packed(8));
        param(&mut bits, 8, BitWriter::new().f32(42.5));
        param(&mut bits, 9, BitWriter::new().i32(-1));
        param(&mut bits, 10, BitWriter::new().i32(20));
        bits.int_packed(0);
        let call = emit(&mut rig, branch, 8, &bits, false);
        if !(2..=4).contains(&n) {
            assert!(call.is_err());
            continue;
        }
        let Update::SectionLifeChange(v) = call.unwrap().update else {
            panic!()
        };
        assert_eq!(v.changes.len(), n as usize);
        assert_eq!(v.changes.last().unwrap().component_net_guid, 102 + 2 * n);
        assert_eq!(
            (v.character, v.respawn_number, v.life_change_event_index),
            (8, -1, 20)
        );
    }
}

// The Point fixture exercises both kinds of array, the late icon and
// credit slots, quantized positions, ordinary normals and a numbered bone.
const POINT: Function = (1, "MulticastNotifyDamage_Point", 457657198, 48);
const LATE_POINT: &[Member] = &[
    (0, "DamageTaken", 373546733),
    (1, "DamageDealt", 2411199848),
    (2, "bDamageKilledTarget", 1627280815),
    (3, "bAliveAfterDamage", 3523006155),
    (4, "EventInstigator", 3181839897),
    (5, "DamageCauser", 3250755477),
    (6, "DamageOrigin", 3533997598),
    (7, "EquippableUsed", 3290343956),
    (8, "DamageIconOverride", 3769672885),
    (9, "DamageType", 4169273793),
    (10, "LifeChangeEvents", 314962236),
    (11, "ChangedComponent", 1435614478),
    (12, "LifeResult", 3234979),
    (13, "DeltaLife", 3709621854),
    (14, "bAliveAfterChange", 3155865075),
    (16, "EventInstigatorPawn", 2473927862),
    (17, "DamagerPlayerState", 2682914242),
    (18, "KillCreditPlayerState", 2211868506),
    (19, "RegionalDamage", 4009348978),
    (20, "Character", 3039481810),
    (21, "NetTimestamp", 2428555334),
    (22, "RespawnNumber", 3039845814),
    (23, "LifeChangeEventIndex", 3084601965),
    (24, "VictimRespawnNumber", 3358662469),
    (25, "bEquippableUsedZoomed", 1364725577),
    (26, "bEquippableUsedInFocusMode", 2201769827),
    (27, "DamagedComponent", 187630108),
    (28, "DamagedBone", 2979173670),
    (29, "bIsWallPenetration", 269137466),
    (30, "FalloffMultiplier", 4122399917),
    (31, "DamageDirection", 1928409662),
    (32, "DamageImpactLocation", 1759610743),
    (33, "DamageImpactNormal", 3521208826),
    (34, "DamageImpactBoneRelativeLocation", 602636452),
    (35, "AssistsList", 785905880),
    (36, "AssistType", 3629164937),
    (37, "Assister", 2565130596),
    (38, "AssistingEquippableClass", 3029460868),
    (39, "AssistTag", 2025165489),
    (41, "KillsForKiller", 2119060437),
    (42, "KillsForVictim", 2146627669),
    (43, "DeathAnimMontage", 106995534),
    (44, "DeathMontageEffectOverride", 1712763745),
    (45, "DeathMontageEffectOverrideContext", 2397897524),
    (46, "DeathMontageEffectOverrideIsQueued", 2973509700),
];

fn point(class: &str, members: &[Member]) -> Rig {
    let mut rig = fixture(BUILD, POINT, members, class);
    rig.declare_group(
        3,
        "NetworkGameplayTagNodeIndex",
        10,
        [(7, "Assist.Example", 0)],
    );
    register(&mut rig, 81, "Example_C", Some(83));
    register(&mut rig, 83, "/Game/Test/Example", None);
    rig
}

fn point_bits(replace: Option<(u32, BitWriter)>) -> BitWriter {
    let mut bits = vec![false];
    for &(slot, ..) in LATE_POINT {
        if let Some((h, data)) = &replace {
            if slot == *h {
                if !data.is_empty() {
                    param(&mut bits, slot, data);
                }
                continue;
            }
        }
        let mut value = BitWriter::new();
        match slot {
            0 => value.f32(0.),
            1 | 21 | 30 => value.f32(3.5),
            2 | 3 | 25 | 26 | 29 | 46 => value.bit(slot == 3),
            6 | 32 | 34 => value.bits(66, 7).bits(1, 2).bits(3, 2).bits(0, 2),
            10 => value.extend_bits(&sections(10, 0, -3.5, 1)),
            11..=14 | 36..=39 => continue,
            20 => value.int_packed(8),
            22..=24 | 41 | 42 => value.i32(-1),
            28 => value.bit(false).fstring("hand").i32(2),
            31 | 33 => value.u16(65535).u16(32768).u16(32768),
            35 => {
                value.int_packed(1).int_packed(1);
                param(&mut value, 36, BitWriter::new().bits(5, 5));
                for (h, id) in [(37, 60), (38, 81), (39, 7)] {
                    param(&mut value, h, BitWriter::new().int_packed(id));
                }
                value.int_packed(0).int_packed(0)
            }
            _ => value.int_packed(0),
        };
        param(&mut bits, slot, &value);
    }
    bits.int_packed(0);
    bits
}

#[test]
fn point_hit_keeps_its_numbered_bone_both_reference_roles_and_every_list() {
    let call = emit(
        &mut point(TEST, LATE_POINT),
        BUILD,
        1,
        &point_bits(None),
        false,
    )
    .unwrap();
    let Update::Damage(d) = call.update else {
        panic!()
    };
    assert_eq!(d.damage_origin.y, -0.01);
    assert_eq!(d.kill_credit_player_state, Some(0));
    assert_eq!(d.damage_icon_override, Some(0));
    assert_eq!(d.life_changes.unwrap()[0].component_net_guid, 0);
    let hit = d.point.unwrap();
    assert_eq!(hit.damaged_bone.as_deref(), Some("hand_1"));
    assert_eq!((hit.impact_location.x, hit.impact_location.y), (1., -1.));
    assert_eq!(hit.direction.x, 1.);
    let assist = &d.assists.as_ref().unwrap()[0];
    assert_eq!(assist.values.player_state_net_guid, 60);
    assert_eq!(
        assist.values.equippable,
        Some(health::Equippable::Class(81))
    );
    assert_eq!(
        assist.equippable_package.as_deref(),
        Some("/Game/Test/Example")
    );
    assert_eq!(assist.tag_name.as_deref(), Some("Assist.Example"));
}

#[test]
fn only_the_verified_post_death_actor_can_omit_a_damage_array() {
    let bits = point_bits(Some((10, vec![])));
    assert!(emit(&mut point(TEST, LATE_POINT), BUILD, 1, &bits, false).is_err());
    let mut rig = point("/Game/Characters/Smonk/Smonk_PostDeath_PC", LATE_POINT);
    let call = emit(&mut rig, BUILD, 1, &bits, false).unwrap();
    let Update::Damage(d) = call.update else {
        panic!()
    };
    assert_eq!(d.life_changes, None);
    assert_eq!(d.damage_dealt, 3.5);
}

#[test]
fn reject_incompatible_assist_roles_bad_normals_icons_bones_and_trailers() {
    let mut bad = LATE_POINT.to_vec();
    *bad.iter_mut().find(|x| x.0 == 38).unwrap() = (38, "AssistingEquippable", 1085356819);
    assert!(emit(&mut point(TEST, &bad), BUILD, 1, &point_bits(None), false).is_err());
    let mut negative = BitWriter::new();
    negative.bit(false).fstring("hand").i32(-1);
    let mut extended = sections(10, 104, 3., 1);
    extended.bit(false);
    for (h, data) in [
        (6, vec![false; 13]),
        (8, vec![true; 8]),
        (10, extended),
        (28, negative),
        (28, vec![true; 9]),
        (31, vec![true; 48]),
        (31, vec![false; 48]),
        (33, vec![false; 48]),
        (35, vec![false; 16]),
        (46, vec![]),
    ] {
        let mut rig = point(TEST, LATE_POINT);
        let bits = point_bits(Some((h, data)));
        assert!(emit(&mut rig, BUILD, 1, &bits, false).is_err(), "slot {h}");
    }
}

#[test]
fn a_missing_or_replaced_function_name_still_reports_the_reserved_health_slot() {
    for present in [false, true] {
        let mut rig = Rig::default();
        rig.records.set_wire_capture(Routes::ALL, BUILD);
        rig.declare_group(1, CNC, 9, present.then_some((6, "Changed", HEAL.2)));
        let result = emit(&mut rig, BUILD, 6, &change(1., 1., 104, 10), false);
        assert_eq!(result, Err(Error::Declaration));
        let wire = rig.records.wire.as_ref().unwrap();
        assert_eq!(wire.counts.get(Route::Heal).declaration_refusals, 1);
    }
}
