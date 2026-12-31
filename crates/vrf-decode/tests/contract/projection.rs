#![forbid(unsafe_code)]

//! Synthetic payloads exercise the full live-schema gates used by table output.
use super::{
    calls::args,
    support::{Plan, RELEASE, registry, row},
};
use serde_json::{Value as Json, json};
use vrf_base::Cursor;
use vrf_data::{Catalog, GameplayEffectSource as Source, Route, Scope, SelectionLayout};
use vrf_decode::{
    replicated::selection_attachments,
    wire::{UNPARSED_REP_LAYOUT_TAIL_FIELD_NAME as TAIL, projection::Projection},
};
use vrf_records::{
    FieldRecord, FieldValue, Registry, UNRESOLVED_CLASS_NET_CACHE_PAYLOAD_FIELD_NAME as WHOLE,
};
use vrf_testkit::{
    BitBuf, BitWrite,
    effects::active,
    gameplay_effects as fx,
    replication::*,
    schema::{Group, Guid, Snapshot},
};

fn projection(reg: &Registry, scope: Scope) -> Projection<'_> {
    Projection::new(
        Catalog::for_branch(RELEASE, scope).unwrap(),
        reg.packet_schema(),
    )
}

fn checked(value: &FieldValue) -> Json {
    serde_json::from_str(value.as_str().unwrap()).unwrap()
}

fn component(mut row: FieldRecord) -> FieldRecord {
    row.object_net_guid = Some(68);
    row
}

fn transport(path: &str, handle: u32, name: &str, payload: &BitBuf) -> FieldRecord {
    let mut r = component(row(path, handle, name, 0, payload));
    r.compatible_checksum = None;
    r
}

fn event(command: BitBuf, trailer: u8) -> BitBuf {
    let (data, n) = command.finish();
    let mut raw = vec![];
    raw.int_packed(n).bytes(&data).u8(trailer);
    raw
}

#[test]
fn six_inputs_match_their_complete_argument_pair_and_exact_event_shape() {
    let plan = Plan::new(Route::InputCapture);
    let reg = plan.live();
    let p = projection(&reg, Scope::Main);
    let mut t = uint(0, 4);
    t.bit(true).uint(14, 4).u32(0.125f32.to_bits());
    let mut slot = uint(1, 4);
    slot.bit(true).uint(14, 7).uint(6, 3);
    let mut equip = uint(4, 4);
    equip.int_packed(132);
    let mut relinquish = uint(8, 4);
    relinquish.int_packed(20_000);
    let mut interaction = uint(10, 4);
    interaction.u8(254).bit(true);
    for (data, expected) in [
        (
            event(t, 0),
            json!({"tag":0,"bit_length":41,"kind":"timed_button","pressed":true,
                           "code":14,"button_hint":"crouch","movement_time_seconds":0.125}),
        ),
        (
            event(slot, 0),
            json!({"tag":1,"bit_length":15,"kind":"slot_button","pressed":true,
                              "slot":14,"item_index":3}),
        ),
        (
            event(uint(19, 6), 0),
            json!({"tag":3,"bit_length":6,"kind":"jump","pressed":true}),
        ),
        (
            event(equip, 1),
            json!({"tag":4,"bit_length":20,"kind":"equip","item_net_guid":132,"trailer":true}),
        ),
        (
            event(relinquish, 0),
            json!({"tag":8,"bit_length":28,"kind":"relinquish","item_net_guid":20000}),
        ),
        (
            event(interaction, 0),
            json!({"tag":10,"bit_length":13,"kind":"interaction","pressed":true,"code":254}),
        ),
    ] {
        let values = vec![(0, uint(9, 32)), (1, data)];
        let mut fields = args(&plan, &values, None);
        fields[0].value = FieldValue::I64(9);
        let (bytes, n) = layout(&values).finish();
        let call = Cursor::with_bit_len(&bytes, n.into()).unwrap();
        let value = p.input(&fields, plan.params(), call.clone()).unwrap();
        assert_eq!(checked(&value), expected);
        assert!(p.input(&fields, None, call.clone()).is_none());
        assert!(
            projection(&reg, Scope::Checkpoint)
                .input(&fields, plan.params(), call.clone())
                .is_none()
        );
        fields[1].raw_bits = Some(vec![0; (fields[1].bit_count / 8) as usize].into());
        assert!(p.input(&fields, plan.params(), call).is_none());
    }

    // The projected argument agrees with the envelope but its unused bit is set.
    let mut padded = event(uint(19, 6), 0);
    padded[15] = true;
    let values = vec![(0, uint(9, 32)), (1, padded)];
    let mut fields = args(&plan, &values, None);
    fields[0].value = FieldValue::I64(9);
    let (bytes, n) = layout(&values).finish();
    let call = Cursor::with_bit_len(&bytes, n.into()).unwrap();
    assert!(p.input(&fields, plan.params(), call).is_none());
}

#[test]
fn assets_require_four_words_one_source_and_a_matching_live_group() {
    let pistol = "/Game/Equippables/Guns/Sidearms/BasePistol/BasePistol.BasePistol_C";
    for route in [
        Route::Skin,
        Route::SkinLevel,
        Route::Charm,
        Route::CharmLevel,
        Route::Chroma,
    ] {
        let (offset, crcs) = route.asset_words().unwrap();
        let mut group = Group::new(1, pistol, 60);
        let words = [i32::MIN, -1, 0, i32::MAX];
        let mut fields = Vec::new();
        for (index, name) in ["A", "B", "C", "D"].into_iter().enumerate() {
            let handle = 25 + offset + index as u32;
            let bits = uint(words[index] as u32 as u64, 32);
            group = group.field(handle, name, crcs[index]);
            fields.push(row(pistol, handle, name, crcs[index], &bits));
        }
        let mut schema = Snapshot {
            groups: vec![group],
            ..Snapshot::default()
        };
        let reg = registry(schema.clone());
        for scope in Scope::ALL {
            let p = projection(&reg, scope);
            assert_eq!(p.asset(&fields).unwrap().0, words);
            assert!(p.asset(&fields[..3]).is_none());
            for i in 0..4 {
                let mut changed = fields.clone();
                changed[i].handle += 1;
                assert!(p.asset(&changed).is_none());
                changed[i] = fields[i].clone();
                changed[i].compatible_checksum = Some(crcs[i] ^ 1);
                assert!(p.asset(&changed).is_none());
            }
            let mut split = fields.clone();
            split[3].channel_index += 1;
            assert!(p.asset(&split).is_none());
        }
        schema.groups[0].slots += 1;
        assert!(
            projection(&registry(schema.clone()), Scope::Main)
                .asset(&fields)
                .is_none()
        );
        schema.groups[0].slots -= 1;
        for other in [
            "/Game/Equippables/Guns/Example.Example_C",
            "/Script/ShooterGame.PlayerState",
        ] {
            schema.groups[0].path = other.into();
            for r in &mut fields {
                r.group_path = other.into();
            }
            assert!(
                projection(&registry(schema.clone()), Scope::Main)
                    .asset(&fields)
                    .is_none()
            );
        }
    }
}

#[test]
fn attachment_arrays_match_their_parent_and_reject_noncanonical_references() {
    let mut plan = Plan::new(Route::SelectedV2);
    plan.snapshot.groups[0].slots = 26;
    plan.bound(68, 66, "PersonalizationComponent");
    for id in [7, 9, 11, 13, 15, 17, 77, 331, 333, 335] {
        plan.bound(id, 0, "TestAsset");
    }
    let pairs = dense(&[
        vec![(14, guid(77)), (15, guid(331))],
        vec![(14, guid(333)), (15, guid(335))],
    ]);
    let fields: Members = (3..=8)
        .map(|h| (h, guid(h * 2 + 1)))
        .chain((9..=12).map(|h| (h, uint(u64::from(h), 32))))
        .chain([(13, pairs.clone())])
        .collect();
    let parent = component(plan.field(&dense(&[fields])));
    let child = transport(
        plan.source,
        13,
        "SelectedV2[0].EquippableAttachments",
        &pairs,
    );
    let mut records = [child, parent];
    let reg = plan.live();
    for scope in Scope::ALL {
        let p = projection(&reg, scope);
        let result = p.array(&records).unwrap();
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].0, 0);
        assert_eq!(
            checked(&result[0].1),
            json!([
                {"socket_net_guid":77,"attachment_net_guid":331},
                {"socket_net_guid":333,"attachment_net_guid":335}
            ])
        );
        assert!(p.array(&records[1..]).is_none());
    }
    let old = records[0].clone();
    records[0].raw_bits = Some(
        dense(&[vec![(14, guid(7)), (15, guid(9))]])
            .finish()
            .0
            .into(),
    );
    records[0].bit_count = 80;
    assert!(projection(&reg, Scope::Main).array(&records).is_none());
    records[0] = old;
    plan.snapshot.guids.pop();
    assert!(
        projection(&plan.live(), Scope::Main)
            .array(&records)
            .is_none()
    );
    let (raw, bits) = pairs.finish();
    assert_eq!(bits, 168);
    assert!(selection_attachments(&raw, bits, SelectionLayout::WithMappings).is_err());
    assert!(selection_attachments(&raw, bits - 1, SelectionLayout::Standard).is_err());
    for socket in [guid(0), guid(8), uint(15, 16), guid(1 << 17 | 1)] {
        let (raw, bits) = dense(&[vec![(14, socket), (15, guid(77))]]).finish();
        assert!(selection_attachments(&raw, bits, SelectionLayout::Standard).is_err());
    }
}

#[test]
fn retained_and_direct_effects_agree_and_inner_payloads_need_their_envelope() {
    let mut plan = Plan::new(Route::GameplayEffects);
    for (id, name) in [
        (68, "AbilitiesAndBuffsComponent"),
        (70, "AresAbilitySystem"),
        (72, "AbilitySystemComp"),
    ] {
        plan.bound(id, 66, name);
    }
    plan.bound(301, 0, "Effect");
    plan.bound(191, 0, "Attribute");
    let reg = plan.live();
    let p = projection(&reg, Scope::Main);
    let body = fx::body(&fx::fields());
    let envelope = fx::tail(1, &body);
    let (bytes, n) = envelope.finish();
    let env = Cursor::with_bit_len(&bytes, n.into()).unwrap();
    let buffs = "AbilitiesAndBuffsComponent";
    let system = "/Script/ShooterGame.AresAbilitySystemComponent";
    let mut named = transport(
        &format!("{system}_ClassNetCache"),
        1,
        "ActiveGameplayEffects",
        &body,
    );
    named.object_net_guid = Some(70);
    let delta = checked(&p.gameplay_effect(&named, None, None).unwrap());
    assert_eq!(delta["deleted_replication_ids"], json!([55]));
    let item = &delta["changed_items"][0];
    assert_eq!(item["replication_id"], 91);
    assert_eq!(item["modified_attributes"][0]["total_magnitude"], -0.25);
    assert_eq!(item["evaluated_magnitudes"], json!([0.25, -0.5]));
    assert_eq!(item["context"]["associated_net_guid"], 20000);
    assert!(
        projection(&reg, Scope::Checkpoint)
            .gameplay_effect(&named, None, None)
            .is_none()
    );
    for (group, name) in [(buffs, "_cnc_h1"), (system, "__vrfkit_chained_cnc_h1__")] {
        let row = transport(group, 1, name, &body);
        assert!(p.gameplay_effect(&row, None, None).is_none());
        assert_eq!(
            checked(&p.gameplay_effect(&row, Some(env.clone()), None).unwrap()),
            delta
        );
        let (bad, n) = fx::tail(2, &body).finish();
        let wrong = Cursor::with_bit_len(&bad, n.into()).unwrap();
        assert!(p.gameplay_effect(&row, Some(wrong), None).is_none());
    }
    let expected = json!({"handle":1,"payload_bits":body.len(),"delta":delta});
    let whole = transport(buffs, u32::MAX, WHOLE, &envelope);
    assert_eq!(
        checked(&p.gameplay_effect(&whole, None, None).unwrap()),
        expected
    );
    let mut tail = transport(system, 0, TAIL, &envelope);
    tail.object_net_guid = Some(70);
    assert_eq!(
        checked(&p.gameplay_effect(&tail, None, None).unwrap()),
        expected
    );
    let mut trap = transport("AbilitySystemComp", u32::MAX, WHOLE, &envelope);
    trap.object_net_guid = Some(72);
    assert!(p.gameplay_effect(&trap, None, None).is_none());
    assert_eq!(
        checked(
            &p.gameplay_effect(&trap, None, Source::WallTrap.trap_class())
                .unwrap()
        ),
        expected
    );
    let mut trailing = envelope.clone();
    trailing.bit(false);
    let bad = transport(buffs, u32::MAX, WHOLE, &trailing);
    assert!(p.gameplay_effect(&bad, None, None).is_none());
    plan.snapshot.guids.pop();
    assert!(
        projection(&plan.live(), Scope::Main)
            .gameplay_effect(&whole, None, None)
            .is_none()
    );
}

#[test]
fn active_effect_values_bind_class_tags_and_nested_numeric_types() {
    let mut plan = Plan::new(Route::ActiveEffects);
    plan.bound(68, 66, "EffectManager");
    plan.bound(501, 503, "TestAsset_C");
    plan.bound(503, 0, "/Game/Synthetic/TestAsset");
    plan.snapshot.groups[0].slots = 37;
    plan.snapshot.groups.push(
        Group::new(2, "NetworkGameplayTagNodeIndex", 6)
            .field(3, "FiringState.AmmoRemaining", 0)
            .field(4, "FXC.Direction", 0)
            .field(5, "FXC.Object", 0),
    );
    let field = component(plan.field(&dense(&[active(false, false)])));
    let reg = plan.live();
    let rows = std::slice::from_ref(&field);
    let result = projection(&reg, Scope::Main).array(rows).unwrap();
    let data = checked(&result[0].1);
    let values = &data["edits"][0]["members"];
    assert_eq!(values[0]["value"], 123);
    assert_eq!(
        values[1]["value"],
        json!({"text":"DedicatedServerWorldSourceID","number":0})
    );
    let v = &values[7]["value"]["edits"][0]["members"][1]["value"];
    assert_eq!(v, &json!([0.125, -0.0, -1.5]));
    assert!(v[1].as_f64().unwrap().is_sign_negative());
    plan.snapshot.groups[1].fields.remove(&4);
    assert!(projection(&plan.live(), Scope::Main).array(rows).is_none());
}

#[test]
fn combat_and_viewer_arrays_preserve_indices_and_never_copy_subjects() {
    let report = "/Game/GameModes/Bomb/Bomb_CombatReportComponent.Bomb_CombatReportComponent_C";
    let info = "/Script/ShooterGame.OwnerExclusivePlayerInfo";
    let viewers = "AllPlayersObfuscatedPlayerInformation";
    let reg = registry(Snapshot {
        groups: vec![
            Group::new(1, report, 114)
                .field(2, "Rounds", 3363157907)
                .field(3, "RoundNum", 1435409732)
                .field(4, "Reports", 385022507)
                .field(5, "RoundNumber", 3499351576),
            Group::new(2, info, 53)
                .field(47, viewers, 1349268968)
                .field(48, "SubjectUniqueId", 436080552)
                .field(49, "bIsAfk", 2128726062)
                .field(50, "ConnectionStatus", 2394924769),
        ],
        ..Snapshot::default()
    });
    let data = array(
        6,
        &[(
            2,
            vec![(3, uint(3, 32)), (4, dense(&[vec![(5, uint(3, 32))]]))],
        )],
    );
    let field = component(row(report, 2, "Rounds", 3363157907, &data));
    let mut synthetic = vec![];
    let label = [8, 4, 4, 4, 12].map(|n| "a".repeat(n)).join("-");
    synthetic.u8(248).fstring("Riot").fstring(&label);
    let viewers_data = array(
        10,
        &[(1, vec![(48, synthetic), (49, vec![true]), (50, uint(2, 3))])],
    );
    let viewer = row(info, 47, viewers, 1349268968, &viewers_data);
    for scope in Scope::ALL {
        let p = projection(&reg, scope);
        let result = p.array(std::slice::from_ref(&field)).unwrap();
        let edit = &checked(&result[0].1)["edits"][0];
        assert_eq!(edit["index"], 2);
        assert_eq!(
            edit["members"][1]["value"]["edits"][0]["members"][0],
            json!({"handle":5,"name":"RoundNumber","value":3})
        );
        let result = p.array(std::slice::from_ref(&viewer)).unwrap();
        assert!(!result[0].1.as_str().unwrap().contains(&label));
        let edit = &checked(&result[0].1)["edits"][0];
        assert_eq!(edit["members"][0]["value"], json!({"redacted":true}));
        assert_eq!(edit["members"][1]["value"], true);
        assert_eq!(edit["members"][2]["value"], 2);
    }
    let mut wrong = viewer;
    wrong.object_net_guid = Some(68);
    assert!(projection(&reg, Scope::Main).array(&[wrong]).is_none());
    let mut wrong = field;
    wrong.bit_count -= 1;
    assert!(projection(&reg, Scope::Main).array(&[wrong]).is_none());
}

#[test]
fn locations_are_checked_against_the_exact_nested_window_before_either_write() {
    let path = "/Game/Characters/_Core/Comp_AbilityStatisticsReplicator.Comp_AbilityStatisticsReplicator_C";
    let label = "EffectLocations_43_87E1E5154C2FB9C8A2D7FABF07AB5AF2";
    let group = Group::new(1, path, 25)
        .field(2, "AbilityCastsThisRound", 576266545)
        .field(9, label, 4177120669)
        .field(10, label, 157437919);
    let reg = registry(Snapshot {
        groups: vec![group],
        guids: vec![Guid::new(68, 66, "Comp_AbilityStatisticsReplicator")],
    });
    let mut vector = vec![];
    vector.f64(-0.0).f64(-1.5).f64(3.25);
    let nested = dense(&[vec![(10, vector)]]);
    let name = format!("AbilityCastsThisRound[2].{label}");
    let child = transport(path, 9, &name, &nested);
    let payload = array(4, &[(2, vec![(9, nested.clone())])]);
    let parent = component(row(path, 2, "AbilityCastsThisRound", 576266545, &payload));
    let mut rows = [child, parent];
    let p = projection(&reg, Scope::Main);
    let edits = p.array(&rows).unwrap();
    assert_eq!((edits[0].0, edits[1].0), (0, 1));
    let value = checked(&edits[0].1);
    assert_eq!(
        checked(&edits[1].1)["edits"][0]["members"][0]["value"],
        value
    );
    assert_eq!(
        value["edits"][0]["members"][0]["value"],
        json!([-0.0, -1.5, 3.25])
    );
    let mut different = nested;
    different[36] ^= true;
    rows[0] = transport(path, 9, &name, &different);
    assert!(p.array(&rows).is_none());
    assert!(p.array(&rows[1..]).is_none());
}

#[test]
fn patch_windows_and_unnamed_properties_require_distinct_bindings() {
    let source = "/Script/DynamicVolume.GroundVolumeComponent";
    let class = "/Game/Characters/Cable/S0/Ability_4/Patch_Cable_4_NetToss.Patch_Cable_4_NetToss_C";
    let reg = registry(Snapshot {
        groups: vec![
            Group::new(1, source, 46)
                .field(1, "bIsActive", 2967469237)
                .field(2, "AttachParent", 4168371630)
                .field(9, "RelativeScale3D", 2597833350)
                .field(21, "FinalCount", 2642881703)
                .field(23, "253", 1175316786)
                .field(24, "bIsActive", 518428974),
            Group::new(2, format!("{source}_ClassNetCache"), 2).field(
                0,
                "FragmentInfo",
                2225407835,
            ),
        ],
        guids: vec![
            Guid::new(68, 66, "PatchVolume"),
            Guid::new(132, 66, "SceneRoot"),
        ],
    });
    let p = projection(&reg, Scope::Main);
    let mut delta = fx::header();
    members(&mut delta, &[(23, uint(12, 32)), (24, vec![true])]);
    let calls = calls(2, &[(0, delta)]);
    for (h, name) in [(u32::MAX, WHOLE), (0, TAIL)] {
        let row = transport("PatchVolume", h, name, &calls);
        let entries = checked(&p.patch_volume(&row, None).unwrap());
        assert_eq!(entries[0]["handle"], 0);
        assert_eq!(
            entries[0]["delta"]["changed_items"][0],
            json!({"replication_id":91,"id":12,"active":true})
        );
        assert!(
            projection(&reg, Scope::Checkpoint)
                .patch_volume(&row, None)
                .is_none()
        );
    }
    let mut vector = vec![];
    vector.f64(1.0).f64(0.0).f64(2.0);
    for (h, bits, value) in [
        (1, vec![true], FieldValue::Bool(true)),
        (2, guid(132), FieldValue::I64(132)),
        (9, vector, FieldValue::Str("[1.0,0.0,2.0]".into())),
        (21, uint(2, 32), FieldValue::I64(2)),
    ] {
        let mut row = transport("PatchVolume", h, "", &bits);
        row.field_name = None;
        assert_eq!(p.patch_volume(&row, Some(class)), Some(value));
        assert!(p.patch_volume(&row, Some("/Game/Other.Other_C")).is_none());
    }
}
