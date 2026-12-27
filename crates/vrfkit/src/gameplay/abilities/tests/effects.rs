use super::{healing::ITEM, *};
use contexts::{
    Reason,
    View::{All, Final},
};
use vrf_decode::gameplay_effects::{EffectContext, Window, decode};
use vrf_testkit::gameplay_effects::{body, fields};

const CAUSER: u32 = 202;

fn setup() -> Fixture {
    let mut f = Fixture::bound();
    f.single(ITEM);
    let class = "/Game/Test.Causer_C";
    f.actors.push(ActorRecord {
        time_ms: 900,
        spawn_x: Some(0.3), // 0.25 rounds away from zero.
        spawn_y: Some(-13.5),
        spawn_z: Some(4.),
        ..actor(CAUSER, class)
    });
    f.cache.set_net_guid_path(301, "Definition", None).unwrap();
    f.summary.net_guids.push(crate::NetGuidRecord {
        net_guid: 301,
        path: "Definition".into(),
        outer_net_guid: None,
    });
    f
}

fn context() -> EffectContext {
    EffectContext {
        source_net_guid: Some(2),
        causer_net_guid: Some(CAUSER),
        associated_net_guid: Some(ITEM),
        extra_word: Some(0),
    }
}

fn add_effect(f: &mut Fixture, at: u32, ctx: EffectContext) -> u64 {
    let (raw, bits) = body(&fields()).finish();
    let mut delta = decode(&raw, bits, Window::Body).unwrap();
    let mut x = delta.changed_items.pop().unwrap();
    x.context = ctx;
    x.definition_net_guid = 301;
    delta.changed_items = vec![x];
    delta.header.num_changed = 1;
    let row = FieldRecord {
        time_ms: at,
        object_net_guid: Some(204),
        group_path: "AbilitiesAndBuffsComponent".into(),
        field_name: Some("_cnc_h1".into()),
        value: FieldValue::None,
        compatible_checksum: None,
        handle: 1,
        ..declaration(0, 12, 204)
    };
    let value = Value::GameplayEffects {
        source: wire::GameplayEffectSource::AbilitiesAndBuffs,
        delta: Box::new(delta),
    };
    f.observation(Route::GameplayEffects, row, value)
}

fn collect(mut f: Fixture) -> std::result::Result<contexts::History, contexts::Error> {
    let mut builder = contexts::Builder::default();
    if let Err(e) = f.feed(|event| builder.observe(event)) {
        assert_eq!(builder.finish(&f.summary), Err(e));
        return Err(e);
    }
    builder.finish(&f.summary)
}

#[test]
fn group_by_all_references_and_word_without_using_the_word_as_a_cast_index() {
    let mut f = setup();
    f.add(array(1, [(0, cast(0.))]));
    let mut ctx = context();
    let first = add_effect(&mut f, 1010, ctx);
    ctx.extra_word = None;
    add_effect(&mut f, 1011, ctx);
    ctx.extra_word = Some(u32::MAX);
    add_effect(&mut f, 1012, ctx);
    let last = add_effect(&mut f, 1013, context());
    for who in [None, Some(0), Some(3), Some(2), Some(CAUSER)] {
        ctx.associated_net_guid = who;
        add_effect(&mut f, 1014, ctx);
    }
    let h = collect(f).unwrap();
    assert_eq!(h.effects().coverage.changed_items, 9);
    assert_eq!(h.coverage.excluded_changes, 5);
    assert_eq!(h.coverage.candidate_changes, 4);
    assert_eq!(h.coverage.final_positions.previously_observed, 3);
    assert_eq!(h.groups().len(), 3);
    let [a, b] = &h.groups()[0].changes[..] else {
        panic!()
    };
    assert_eq!((a.row_ordinal, b.row_ordinal), (first, last));
    for (g, word) in h.groups().iter().zip([Some(0), None, Some(u32::MAX)]) {
        assert_eq!(g.key.extra_word, word);
        let link = g.direct.result(Final).unwrap();
        assert_eq!(link.cast, 0);
        assert_eq!(link.inventory.item_net_guid, ITEM);
        let (active, point) = g.direct.unique_active_position(Final).unwrap();
        assert_eq!(active, link);
        assert_eq!((point.cast, point.location), (0, 0));
        assert_eq!(g.opening.unwrap().actor_row_ordinal, 3);
        let row = &h.abilities().frames()[0].values.locations[0];
        assert_eq!(
            g.direct.candidates(Final).next().unwrap().observations[0].row_ordinal,
            row.ordinal
        );
    }
}

#[test]
fn the_same_quantized_location_can_identify_one_cast_without_selecting_a_position() {
    for second_cast in [false, true] {
        let mut f = setup();
        let mut a = cast(0.);
        a[6].1 = array(2, [(0, vec![(10, point())]), (1, vec![(10, point())])]);
        if second_cast {
            f.add(array(2, [(0, a), (1, cast(2.))]));
        } else {
            f.add(array(1, [(0, a)]));
        }
        add_effect(&mut f, 1001, context());
        let h = collect(f).unwrap();
        let group = &h.groups()[0];
        assert_eq!(
            group.direct.candidates(Final).count(),
            if second_cast { 3 } else { 2 }
        );
        assert_eq!(h.coverage.final_positions.unique_position, 0);
        assert!(group.direct.unique_active_position(Final).is_none());
        if second_cast {
            assert_eq!(group.direct.result(Final), Err(Reason::MultipleCasts));
            assert_eq!(h.unresolved(Final, Reason::MultipleCasts), 1);
        } else {
            assert!(group.direct.result(Final).unwrap().observed_before());
            assert_eq!(h.coverage.final_positions.repeated_position, 1);
        }
    }
}

#[test]
fn same_time_joins_report_later_actor_and_cast_writes_separately() {
    for later_actor in [false, true] {
        let mut f = setup();
        f.actors[3].time_ms = 1000;
        if later_actor {
            f.actors[3].packet_id = 1;
            f.add(array(1, [(0, cast(0.))]));
        }
        add_effect(&mut f, 1000, context());
        if !later_actor {
            f.add(array(1, [(0, cast(0.))]));
        }
        let h = collect(f).unwrap();
        let link = h.groups()[0].direct.result(Final).unwrap();
        assert_eq!(link.active_by_packet, !later_actor);
        assert_eq!(
            h.groups()[0].direct.unique_active_position(Final).is_some(),
            !later_actor
        );
        assert_eq!(link.cast_preceding, later_actor);
        assert_eq!(link.location_preceding, later_actor);
        assert!(!link.observed_before());
    }
}

#[test]
fn keep_conflicting_evidence_and_reject_inexact_spawns() {
    for (variant, why) in [
        (0, Reason::UnresolvedActor),
        (1, Reason::OutsideActorInterval),
        (2, Reason::UnmatchedLocation),
        (3, Reason::UnmatchedLocation),
        (4, Reason::UnmatchedLocation),
        (5, Reason::RoundDisagreement),
        (6, Reason::OwnerUnverified),
        (7, Reason::InventoryUnverified),
    ] {
        let mut f = setup();
        f.add(array(1, [(0, cast(0.))]));
        match variant {
            0 => {
                f.actors.pop();
            }
            1 => f.actors[3].time_ms = 1002,
            2 => f.actors[3].spawn_x = Some(f32::from_bits(0.3f32.to_bits() + 1)),
            3 => f.actors[3].spawn_z = None,
            4 => f.actors[3].spawn_y = Some(f32::NAN),
            5 => f.events.push(round(1001, 1)),
            6 => f.fields.push(field(ITEM, ABILITY, OWNER, 0)),
            _ => f.single(0),
        }
        add_effect(&mut f, 1001, context());
        let h = collect(f).unwrap();
        assert_eq!(h.groups()[0].direct.result(Final), Err(why));
        assert_eq!(h.unresolved(Final, why), 1);
        assert_eq!(h.coverage.final_positions.previously_observed, 0);
    }
}

#[test]
fn invalid_windows_cannot_be_dropped_from_an_effect_comparison() {
    let mut f = setup();
    add_effect(&mut f, 1001, context());
    f.calls[0].value = Err(wire::Error::Declaration);
    assert_eq!(collect(f), Err(contexts::Error::Incomplete));
}

#[test]
fn a_rewrite_does_not_erase_when_the_point_was_first_observed() {
    let mut f = setup();
    f.add(array(1, [(0, cast(0.))]));
    f.add(target(1.)); // Carries the original location without writing it.
    let effect = add_effect(&mut f, 1000, context());
    f.add(one(9, one(10, point())));
    let h = collect(f).unwrap();
    let g = &h.groups()[0];
    assert!(!g.direct.result(Final).unwrap().observed_before());
    assert!(g.direct.result(All).unwrap().observed_before());
    let c = g.direct.candidates(All).next().unwrap();
    assert!(c.retained);
    let [first, last] = c.observations.as_slice() else {
        panic!()
    };
    assert_eq!((first.frame, last.frame), (0, 2));
    assert!(first.row_ordinal < effect && effect < last.row_ordinal);
}

#[test]
fn removed_positions_remain_evidence_even_when_a_different_cast_survives() {
    for another in [false, true] {
        let mut f = setup();
        let mut casts = vec![(0, cast(0.))];
        if another {
            casts.push((1, cast(1.)));
        }
        let size = casts.len() as u32;
        f.add(array(size, casts));
        add_effect(&mut f, 1000, context());
        f.add(array(size, [(0, vec![(9, array(0, []))])]));
        let h = collect(f).unwrap();
        let g = &h.groups()[0];
        assert_eq!(g.direct.candidates(All).count(), size as usize);
        assert_eq!(g.direct.candidates(Final).count(), size as usize - 1);
        assert!(!g.direct.candidates(All).next().unwrap().retained);
        if another {
            assert_eq!(g.direct.result(All), Err(Reason::MultipleCasts));
            assert_eq!(g.direct.result(Final).unwrap().cast, 1);
            assert_eq!(h.unresolved(All, Reason::MultipleCasts), 1);
        } else {
            assert_eq!(g.direct.result(Final), Err(Reason::UnmatchedLocation));
            assert!(g.direct.result(All).unwrap().observed_before());
            assert_eq!(h.coverage.all_positions.unique_position, 1);
        }
    }
}

#[test]
fn an_earlier_row_does_not_prove_a_later_cast_reported_it_in_time() {
    for open in [21_000, 21_001] {
        let mut f = setup();
        f.actors[3].time_ms = open;
        f.add(array(1, [(0, cast(0.))]));
        let change = add_effect(&mut f, open, context());
        let start = f.fields.len();
        f.add(one(7, amount(2.)));
        for field in &mut f.fields[start..] {
            field.time_ms = 22_000;
        }
        let h = collect(f).unwrap();
        let g = &h.groups()[0];
        assert_eq!(h.abilities().casts().len(), 2);
        for view in [Final, All] {
            if open == 21_000 {
                assert_eq!(g.direct.result(view), Err(Reason::MultipleCasts));
            } else {
                let link = g.direct.result(view).unwrap();
                assert_eq!(link.cast, 1);
                assert!(!link.cast_preceding);
                assert!(!link.location_preceding);
                let candidate = g.direct.candidates(view).next().unwrap();
                assert_eq!(candidate.observations[0].frame, 1);
                assert!(candidate.observations[0].row_ordinal < change);
            }
        }
    }
}

const PAWN: u32 = 24;
const FORM: &str = "/Game/Characters/Rift/S0/Ability_X/WorldTargeting/Rift_TargetingForm_PC.Rift_TargetingForm_PC_C";

fn controlled() -> Fixture {
    let mut f = setup();
    let character = sources::original(FORM).unwrap();
    group(&mut f.cache, 8, character, &[PLAYER, OWNER]);
    group(&mut f.cache, 9, FORM, &[PLAYER, OWNER, INSTIGATOR]);
    f.actors[0] = actor(2, character);
    f.actors.push(actor(PAWN, FORM));
    for row in &mut f.fields {
        if row.group_path.as_ref() == HERO {
            row.group_path = character.into();
        }
    }
    f.cache
        .set_net_guid_path(26, COMPONENT, Some(NetworkGuid(PAWN)))
        .unwrap();
    f.cache
        .set_net_guid_path(28, "InventoryComponent", Some(NetworkGuid(PAWN)))
        .unwrap();
    f.fields.extend([
        field(PAWN, FORM, PLAYER, 12),
        field(PAWN, FORM, OWNER, 6),
        field(PAWN, FORM, INSTIGATOR, 2),
        field(ITEM, ABILITY, OWNER, PAWN),
        FieldRecord {
            object_net_guid: Some(28),
            ..field(PAWN, ARES_INVENTORY, SLOT, 30)
        },
        FieldRecord {
            object_net_guid: Some(30),
            ..field(PAWN, SINGLE, (0, "Contents", 914122246), ITEM)
        },
    ]);
    f
}

#[test]
fn the_body_and_controlled_form_can_report_the_same_point_without_sharing_cast_ids() {
    for body in [false, true] {
        let mut f = controlled();
        if body {
            f.add(array(1, [(0, cast(0.))]));
        }
        f.add_on(PAWN, 26, array(1, [(0, cast(1.))]));
        add_effect(&mut f, 1001, context());
        let h = collect(f).unwrap();
        let g = &h.groups()[0];
        let c = g.controlled_owner().unwrap();
        assert_eq!(c.inventory.slot_net_guid, 30);
        assert_eq!(c.possession.pawn_net_guid, PAWN);
        assert_eq!(c.body.player_state_net_guid, 12);
        assert_eq!(c.source.reporter_net_guid, 2);
        assert_eq!(c.form.reporter_net_guid, PAWN);
        assert_eq!(h.coverage.controlled_owners, 1);
        for counts in [h.coverage.final_positions, h.coverage.all_positions] {
            assert_eq!(counts.unique_position, 0);
            assert_eq!(counts.reported_by_form, 1);
            assert_eq!(counts.reported_by_both, u64::from(body));
            assert_eq!(counts.reported_by_source, u64::from(body));
        }
        for view in [Final, All] {
            assert_eq!(c.form.result(view).unwrap().cast, usize::from(body));
            if body {
                assert_eq!(g.direct.result(view), Err(Reason::OwnerUnverified));
                assert_eq!(c.source.result(view).unwrap().cast, 0);
            } else {
                assert_eq!(g.direct.result(view), Err(Reason::UnmatchedLocation));
                assert_eq!(c.source.result(view), Err(Reason::UnmatchedLocation));
            }
        }
    }
}

#[test]
fn each_controlled_owner_reference_and_item_must_precede_the_first_effect() {
    for later in [false, true] {
        for index in 0..6 {
            let mut f = controlled();
            let i = f.fields.len() - 6 + index;
            let missing = f.fields.remove(i);
            f.add(array(1, [(0, cast(0.))]));
            add_effect(&mut f, 1001, context());
            if later {
                f.fields.push(missing);
                add_effect(&mut f, 1002, context());
            }
            let h = collect(f).unwrap();
            let g = &h.groups()[0];
            assert!(g.controlled_owner().is_none(), "{index}");
            // Omitting the second Owner write leaves only the original
            // character's earlier assignment and its separate inventory.
            assert_eq!(g.direct.result(All).is_ok(), index == 3);
        }
    }
}

#[test]
fn an_incompatible_slot_or_later_possession_conflict_refuses_the_report() {
    for moved in [false, true] {
        let mut f = controlled();
        let mut fake = cast(1.);
        if moved {
            fake[1] = (4, unpack(&[5]));
        }
        f.add_on(PAWN, 26, array(1, [(0, fake)]));
        add_effect(&mut f, 1000, context());
        if !moved {
            f.fields.push(field(PAWN, FORM, OWNER, 36));
            f.add_on(PAWN, 26, target(2.));
        }
        let h = collect(f).unwrap();
        let c = h.groups()[0].controlled_owner().unwrap();
        let reason = if moved {
            Reason::InventoryUnverified
        } else {
            Reason::PossessionDisagreement
        };
        for view in [Final, All] {
            assert_eq!(c.form.result(view), Err(reason));
        }
    }
}
