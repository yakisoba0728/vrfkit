#![forbid(unsafe_code)]

use super::support::{Plan, RELEASE, row};
use vrf_base::Cursor;
use vrf_decode::{
    ArmorUpdate, Capture, Error, Route, Routes, Scope, Value, WireInput, health, wire::VoiceRequest,
};
use vrf_records::{FieldRecord, FieldValue as F};
use vrf_testkit::{
    BitBuf, BitWrite,
    effects::{effect_stop, melee_hit},
    replication::*,
    schema::Name,
};

pub(super) fn invoke(
    plan: &Plan,
    fields: &[FieldRecord],
    bits: &BitBuf,
    class: Option<&str>,
) -> Result<Value, Error> {
    let mut cap = Capture::new(plan.build, Scope::Main, Routes::only(&[plan.route]));
    let reg = plan.live();
    let mut window = vec![true, false, true];
    window.extend(bits);
    let (raw, n) = window.finish();
    let mut payload = Cursor::with_bit_len(&raw, n.into()).unwrap();
    payload.skip_bits(3).unwrap();
    let call = cap
        .capture_call(
            plan.source,
            plan.root.handle,
            Some(plan.root.name),
            &payload,
        )
        .unwrap()
        .with_actor_class(class.map(Into::into));
    assert_eq!(call.route(), plan.route);
    cap.observe(
        WireInput::Call {
            fields,
            start: 0,
            parameters: plan.params(),
            call,
        },
        &reg,
    )
    .unwrap();
    cap.block(&reg, fields);
    assert_eq!(cap.values().len(), 1);
    let obs = &cap.values()[0];
    assert_eq!(obs.fields, 0..fields.len());
    if let Ok(Value::Health(c)) = &obs.value {
        assert_eq!(
            cap.counts().get(plan.route).consumed_bits,
            u64::from(c.parameter_bits)
        );
        assert_eq!(c.rpc_bits, n - 3);
    }
    obs.value.clone()
}

pub(super) fn args(plan: &Plan, values: &Members, obj: Option<u32>) -> Vec<FieldRecord> {
    values
        .iter()
        .map(|(h, b)| {
            let mut r = plan.arg(*h, b);
            r.object_net_guid = obj;
            r
        })
        .collect()
}

#[test]
fn armor_clears_and_default_omissions_are_not_equivalent() {
    let mut clear = Plan::new(Route::ArmorClearOwner);
    clear.bound(444, 66, "AttachedDamageSection");
    let mut marker = clear.field(&vec![]);
    marker.object_net_guid = Some(444);
    marker.raw_bits = None;
    marker.compatible_checksum = None;
    assert_eq!(
        invoke(&clear, std::slice::from_ref(&marker), &vec![], None),
        Ok(Value::Armor(ArmorUpdate::ClearOwner))
    );
    assert_eq!(
        invoke(&clear, &[marker], &layout(&[]), None),
        Err(Error::Health)
    );
    let mut life = Plan::new(Route::ArmorSetLife);
    life.bound(444, 66, "AttachedDamageSection");
    let values = vec![(1, vec![true])];
    let fields = args(&life, &values, Some(444));
    life.snapshot.groups[1].fields.remove(&0);
    assert_eq!(
        invoke(&life, &fields, &layout(&values), None),
        Ok(Value::Armor(ArmorUpdate::SetLife {
            life: None,
            alive: true
        }))
    );
    let mut owner = Plan::new(Route::ArmorSetOwner);
    owner.bound(444, 66, "AttachedDamageSection");
    owner.bound(600, 70, "DamageHandlerComponent");
    let values = vec![(0, guid(600))];
    let fields = args(&owner, &values, Some(444));
    assert_eq!(
        invoke(&owner, &fields, &layout(&values), None),
        Ok(Value::Armor(ArmorUpdate::SetOwner {
            damage_handler_net_guid: 600,
            actor_net_guid: 70
        }))
    );
    assert_eq!(
        invoke(&owner, &fields, &layout(&[(0, guid(602))]), None),
        Err(Error::Health)
    );
}

#[test]
fn resurrect_preserves_an_omitted_caster_kill_count() {
    let plan = Plan::new(Route::Resurrect);
    let values = vec![(0, guid(70)), (1, guid(72)), (3, uint(4, 32))];
    let mut fields = args(&plan, &values, None);
    for (r, n) in fields.iter_mut().zip([70, 72, 4]) {
        r.value = F::I64(n)
    }
    let class = plan.source.strip_suffix("_ClassNetCache");
    let Value::Resurrect(update) = invoke(&plan, &fields, &layout(&values), class).unwrap() else {
        panic!()
    };
    assert_eq!(
        (
            update.caster_kills,
            update.target_kills,
            update.parameter_count()
        ),
        (None, Some(4), 3)
    );
    assert_eq!(
        invoke(&plan, &fields, &layout(&values), None),
        Err(Error::Declaration)
    );
    fields[2].packet_id += 1;
    assert_eq!(
        invoke(&plan, &fields, &layout(&values), class),
        Err(Error::Declaration)
    );
}

#[test]
fn controller_input_retains_its_player_projection() {
    let plan = Plan::new(Route::InputCapture);
    let mut event = uint(1, 4);
    event.bit(true).uint(14, 7).uint(6, 3);
    let mut data = vec![];
    data.u8(30).bytes(&event.finish().0).u8(0);
    let values = vec![(0, uint(9, 32)), (1, data)];
    let mut fields = args(&plan, &values, None);
    fields[0].value = F::I64(9);
    assert!(matches!(
        invoke(&plan, &fields, &layout(&values), None),
        Ok(Value::InputCapture(_))
    ));
    fields[0].value = F::I64(0);
    assert!(matches!(
        invoke(&plan, &fields, &layout(&values), None),
        Err(Error::Input(_))
    ));
}

#[test]
fn effect_stop_matches_optional_type_and_clock_to_the_wire() {
    let mut plan = Plan::new(Route::EffectStop);
    plan.bound(400, 66, "EffectManager");
    let mut source = vec![];
    Name::text("DedicatedServerWorldSourceID").write_bits(&mut source);
    let values = vec![
        (0, uint(123, 64)),
        (1, source),
        (2, vec![false]),
        (3, vec![true]),
        (5, uint(1, 2)),
        (6, float(-1.)),
    ];
    let mut fields = args(&plan, &values, Some(400));
    for (row, value) in fields.iter_mut().zip([
        F::I64(123),
        F::Str("DedicatedServerWorldSourceID".into()),
        F::Bool(false),
        F::Bool(true),
        F::None,
        F::F64(-1.),
    ]) {
        row.value = value;
    }
    let payload = effect_stop(false, false, Some(1), Some(-1.));
    assert_eq!(
        invoke(&plan, &fields, &payload, None).unwrap().dimensions(),
        (1, 6)
    );
    fields[4].value = F::I64(1);
    assert!(invoke(&plan, &fields, &payload, None).is_ok());
    fields[4].value = F::I64(2);
    assert!(invoke(&plan, &fields, &payload, None).is_err());
    fields[4].value = F::I64(1);
    fields[5].value = F::F64(1.);
    assert!(matches!(
        invoke(&plan, &fields, &payload, None),
        Err(Error::ContinuousEffect(_))
    ));
}

#[test]
fn melee_call_requires_a_material_and_component_owner() {
    let mut plan = Plan::new(Route::MeleeImpact);
    plan.bound(550, 66, "MeleeAttackState1");
    plan.bound(301, 303, "M_Test");
    plan.bound(303, 0, "/Game/Environment/PhysicalMaterials/M_Test");
    plan.bound(502, 500, "Box");
    let values = vec![(0, melee_hit(0x79, None)), (1, vec![true])];
    let mut fields = args(&plan, &values, Some(550));
    fields[1].value = F::Bool(true);
    assert_eq!(
        invoke(&plan, &fields, &layout(&values), None)
            .unwrap()
            .dimensions(),
        (1, 2)
    );
    plan.snapshot.guids.last_mut().unwrap().outer = 66;
    assert_eq!(
        invoke(&plan, &fields, &layout(&values), None),
        Err(Error::Declaration)
    );
}

#[test]
fn voice_arguments_are_individual_observations_with_checkpoint_refusals() {
    let mut plan = Plan::new(Route::VoicePriority);
    plan.bound(68, 66, "TestVOComponent");
    let live = plan.live();
    let mut field = plan.arg(1, &uint(4, 3));
    field.object_net_guid = Some(68);
    let mut fields = vec![row("other", 0, "unrelated", 0, &vec![]), field];
    let mut cap = Capture::for_branch(RELEASE, Routes::all());
    let group = plan.params().unwrap();
    cap.observe(
        WireInput::Rpc {
            fields: &fields,
            group,
            handle: 1,
        },
        &live,
    )
    .unwrap();
    assert_eq!(cap.values()[0].fields, 1..2);
    assert_eq!(
        cap.values()[0].value,
        Ok(Value::VoicePriority {
            request: VoiceRequest::ToTeam,
            code: 4
        })
    );
    cap.clear_packet();
    cap.set_checkpoint();
    cap.rpc(&live, &fields, group, 1);
    assert_eq!(cap.values()[0].value, Err(Error::Unmeasured));
    cap.clear_packet();
    fields[1].value = F::I64(3);
    cap.rpc(&live, &fields, group, 1);
    assert_eq!(cap.values()[0].value, Err(Error::Code));
}

#[test]
fn expanded_health_children_match_exactly_and_are_not_counted_twice() {
    let mut plan = Plan::new(Route::Heal);
    plan.bound(68, 66, "DamageHandlerComponent");
    let children = vec![
        (2, guid(1000)),
        (3, float(67.)),
        (4, float(10.)),
        (5, vec![true]),
    ];
    let values = vec![
        (0, float(10.)),
        (1, dense(std::slice::from_ref(&children))),
        (7, guid(8)),
        (8, guid(14)),
        (9, guid(16)),
    ];
    let mut fields = args(&plan, &values, Some(68));
    let labels = [
        "ChangedComponent",
        "LifeResult",
        "DeltaLife",
        "bAliveAfterChange",
    ];
    for (i, ((_, bits), label)) in children.iter().zip(labels).enumerate() {
        let mut child = plan.arg(1, bits);
        child.compatible_checksum = None;
        child.object_net_guid = Some(68);
        child.field_name =
            Some(format!("{}.LifeChangeBySection[0].{label}", plan.root.name).into());
        fields.insert(1 + i, child);
    }
    let payload = layout(&values);
    let Value::Health(c) = invoke(&plan, &fields, &payload, Some("Actor")).unwrap() else {
        panic!()
    };
    assert_eq!(c.parameter_count, 5);
    assert_eq!(
        c.parameter_bits,
        values.iter().map(|(_, b)| b.len() as u32).sum::<u32>()
    );
    assert_eq!(c.update.changes()[0].life_result, 67.);
    assert!(matches!(c.update, health::Update::Heal(_)));
    fields[1].raw_bits.as_mut().unwrap()[0] ^= 2;
    assert_eq!(
        invoke(&plan, &fields, &payload, Some("Actor")),
        Err(Error::Health)
    );
    fields.remove(1);
    assert_eq!(
        invoke(&plan, &fields, &payload, Some("Actor")),
        Err(Error::Declaration)
    );
}

fn damage_arguments(
    plan: &Plan,
    with_life: bool,
    with_assists: bool,
) -> (Members, Vec<FieldRecord>) {
    use vrf_data::DeclarationKind;
    let mut params = plan
        .declarations
        .iter()
        .copied()
        .filter(|f| f.kind == DeclarationKind::Parameter)
        .collect::<Vec<_>>();
    params.sort_by_key(|r| r.handle);
    let mut values = Members::new();
    let mut rows = Vec::new();
    for p in params {
        let h = p.handle;
        let bits = match p.name {
            "DamageTaken" => float(if with_life { 25. } else { 0. }),
            "DamageDealt" => float(25.),
            "bDamageKilledTarget"
            | "bEquippableUsedZoomed"
            | "bIsWallPenetration"
            | "DeathMontageEffectOverrideIsQueued" => vec![false],
            "bAliveAfterDamage" | "bEquippableUsedInFocusMode" => vec![true],
            "DamageIconOverride" => uint(0, 8),
            "RegionalDamage" => uint(5, 8),
            "DamageOrigin" | "DamageImpactLocation" | "DamageImpactBoneRelativeLocation" => {
                let mut vector = Vec::new();
                vector.vector_with_width([225, 50, -90], 9, true);
                vector
            }
            "DamageDirection" | "DamageImpactNormal" => {
                [uint(65535, 16), uint(32768, 16), uint(32768, 16)].concat()
            }
            "DamagedBone" => {
                let mut name = vec![];
                Name::Text("bone".into(), 3).write_bits(&mut name);
                name
            }
            "FalloffMultiplier" => float(0.75),
            "NetTimestamp" => float(1.25),
            "Character" => guid(66),
            "EventInstigator" | "EventInstigatorPawn" => guid(72),
            "DamagerPlayerState" | "KillCreditPlayerState" => guid(84),
            "DamagedComponent"
            | "DamageCauser"
            | "EquippableUsed"
            | "DamageType"
            | "DeathAnimMontage"
            | "DeathMontageEffectOverride"
            | "DeathMontageEffectOverrideContext" => guid(0),
            "RespawnNumber"
            | "LifeChangeEventIndex"
            | "VictimRespawnNumber"
            | "KillsForKiller"
            | "KillsForVictim" => uint(3, 32),
            "LifeChangeEvents" if !with_life => continue,
            "LifeChangeEvents" => {
                let children = vec![
                    (h + 1, guid(300)),
                    (h + 2, float(75.)),
                    (h + 3, float(-25.)),
                    (h + 4, vec![true]),
                ];
                for ((_, wire), label) in children.iter().zip([
                    "ChangedComponent",
                    "LifeResult",
                    "DeltaLife",
                    "bAliveAfterChange",
                ]) {
                    let mut field = plan.arg(h, wire);
                    field.field_name =
                        Some(format!("{}.LifeChangeEvents[0].{label}", plan.root.name).into());
                    field.compatible_checksum = None;
                    field.object_net_guid = Some(68);
                    rows.push(field);
                }
                dense(&[children])
            }
            "AssistsList" if !with_assists => continue,
            "AssistsList" => {
                let mut members = vec![(h + 1, uint(5, 5)), (h + 2, guid(86))];
                if let Some(d) = plan.declarations.iter().find(|d| d.handle == h + 3) {
                    let id = if d.name == "AssistingEquippable" {
                        304
                    } else {
                        501
                    };
                    members.push((h + 3, guid(id)));
                }
                if plan.declarations.iter().any(|d| d.name == "AssistTag") {
                    members.push((h + 4, guid(3)));
                }
                dense(&[members])
            }
            unexpected => panic!("unhandled damage parameter {unexpected}"),
        };
        let mut row = plan.arg(h, &bits);
        row.object_net_guid = Some(68);
        rows.push(row);
        values.push((h, bits));
    }
    (values, rows)
}

fn damage_plan(version: &str, route: Route) -> Plan {
    let mut plan = Plan::for_version(version, route);
    plan.bound(68, 66, "DamageHandlerComponent");
    plan.bound(501, 503, "Ability_C");
    plan.bound(503, 0, "/Game/Test/Ability");
    plan.snapshot.groups.push(
        vrf_testkit::schema::Group::new(3, "NetworkGameplayTagNodeIndex", 4).field(
            3,
            "Assist.Flash",
            0,
        ),
    );
    plan
}

#[test]
fn all_measured_damage_layouts_preserve_offsets_and_optional_assists() {
    use vrf_decode::BuildId;
    let mut profiles = std::collections::BTreeSet::new();
    for version in BuildId::ALL {
        for route in [Route::DamageBase, Route::DamagePoint] {
            let selected = route.admission(version, Scope::Main);
            if !selected.enabled {
                continue;
            }
            profiles.insert((route as u8, selected.profile));
            let plan = damage_plan(version.version(), route);
            let assists = route == Route::DamagePoint
                || !matches!(version.version(), "11.09" | "12.05" | "13.08" | "13.09");
            let (values, rows) = damage_arguments(&plan, true, assists);
            let answer = invoke(&plan, &rows, &layout(&values), Some("Actor"));
            let Value::Health(c) = answer.unwrap_or_else(|e| panic!("{version:?} {route:?} {e:?}"))
            else {
                panic!()
            };
            assert_eq!(usize::from(c.parameter_count), values.len());
            assert_eq!(
                c.parameter_bits,
                values.iter().map(|(_, v)| v.len() as u32).sum::<u32>()
            );
            let health::Update::Damage(hit) = c.update else {
                panic!()
            };
            assert_eq!(hit.kills_for_victim, 3);
            assert_eq!(hit.damage_origin.to_array(), [2.25, 0.5, -0.9]);
            assert_eq!(hit.life_changes.as_ref().unwrap()[0].delta_life, -25.);
            assert_eq!(
                hit.damage_icon_override,
                (version.version() >= "13.10").then_some(0)
            );
            assert_eq!(
                hit.kill_credit_player_state,
                (version.version() >= "13.01").then_some(84)
            );
            assert_eq!(hit.point.is_some(), route == Route::DamagePoint);
            if let Some(point) = &hit.point {
                assert_eq!(point.damaged_bone.as_deref(), Some("bone_2"));
                assert_eq!(point.impact_location.to_array(), [225., 50., -90.]);
                assert_eq!(point.direction.to_array(), [1., 0., 0.]);
            }
            assert_eq!(hit.assists.is_some(), assists);
            if let Some(assist) = hit.assists.as_ref().and_then(|a| a.first()) {
                assert_eq!(assist.values.assist_type, 5);
                let tag = (version.version() >= "12.08").then_some("Assist.Flash");
                assert_eq!(assist.tag_name.as_deref(), tag);
                let class = (version.version() >= "12.04").then_some("Ability_C");
                assert_eq!(assist.equippable_class.as_deref(), class);
            }
        }
    }
    assert_eq!(profiles.len(), 12);
}

#[test]
fn absent_life_requires_the_specific_actor_and_zero_damage() {
    let plan = damage_plan("13.11", Route::DamageBase);
    let (mut values, mut rows) = damage_arguments(&plan, false, false);
    let class = "/Game/Characters/Smonk/Smonk_PostDeath_PC.Smonk_PostDeath_PC_C";
    assert_eq!(
        invoke(&plan, &rows, &layout(&values), Some("Actor")),
        Err(Error::Declaration)
    );
    let Value::Health(c) = invoke(&plan, &rows, &layout(&values), Some(class)).unwrap() else {
        panic!()
    };
    assert!(c.update.changes().is_empty());
    let health::Update::Damage(hit) = c.update else {
        panic!()
    };
    assert!(hit.life_changes.is_none() && hit.assists.is_none());
    values[0].1 = float(1.);
    rows[0].raw_bits = Some(1_f32.to_le_bytes().as_slice().into());
    assert_eq!(
        invoke(&plan, &rows, &layout(&values), Some(class)),
        Err(Error::Declaration)
    );
}
