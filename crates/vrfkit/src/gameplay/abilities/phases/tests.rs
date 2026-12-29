mod schedules;

use super::*;
use crate::{
    ActorRecord, FieldRecord, FieldValue,
    gameplay::{
        actors::Actors,
        tests::{declaration, group, open, packed, packet},
    },
};
use capture::{SCREEN, SCREEN_ITEM};
use vrf_schema::{NetGuidCache, NetworkGuid};

const ACTIVE: &str =
    "/Game/Characters/States/ActivatableActorComponent.ActivatableActorComponent_C";
const MACHINE: &str = "/Script/ShooterGame.EquippableStateMachineComponent";
const PC: &str = "/Game/Characters/Sprinter/Sprinter_PC.Sprinter_PC_C";
const FUEL: &str = "/Game/Characters/Components/Comp_AbilityFuelSystem.Comp_AbilityFuelSystem_C";
const CONCUSS: &str = "/Game/Characters/Components/Comp_Actor_Concussable.Comp_Actor_Concussable_C";

fn empty() -> History {
    History {
        blinds: Ok(blinds::History::default()),
        effects: Ok(effects::History::default()),
        loops: vec![],
        programs: programs::History::default(),
        readings: vec![],
        blind_links: vec![],
        references: vec![],
        trail_windows: vec![],
        levitations: vec![],
        transitions: vec![],
        spans: vec![],
        refused: vec![],
    }
}
fn row(
    actor: u32,
    obj: Option<u32>,
    group: &str,
    desc: (u32, &str, u32),
    bytes: Vec<u8>,
    bits: u32,
) -> FieldRecord {
    FieldRecord {
        time_ms: 100,
        packet_id: 10,
        object_net_guid: obj,
        group_path: group.into(),
        handle: desc.0,
        field_name: Some(desc.1.into()),
        compatible_checksum: Some(desc.2),
        bit_count: bits,
        raw_bits: Some(bytes.into()),
        value: FieldValue::None,
        ..declaration(10, actor, 0)
    }
}
fn register(c: &mut NetGuidCache, id: u32, outer: u32, label: &str) {
    c.set_net_guid_path(id, label, Some(NetworkGuid(outer)))
        .unwrap();
}
fn query(c: &NetGuidCache, opened: &[ActorRecord], rows: &[FieldRecord], version: &str) -> History {
    let mut actors = Actors::default();
    for actor in opened {
        actors.observe(actor, |_| true);
    }
    let mut capture = capture::Collector::default();
    capture.observe(&actors, packet(c, opened, rows), 0, version);
    let mut h = empty();
    capture.finish(&actors, &mut h);
    h
}
fn screen(rows: &[FieldRecord], outer: u32) -> History {
    let mut cache = NetGuidCache::new();
    group(
        &mut cache,
        1,
        SCREEN,
        &[(11, "Owner", 1022089157), (22, "WallActivated", 1405358241)],
    );
    group(&mut cache, 2, ACTIVE, &[(2, "IsActivated", 1939830999)]);
    group(&mut cache, 3, MACHINE, &[(2, "CurrentState", 4056670932)]);
    register(&mut cache, 6, outer, "ActivatableActorComponent");
    register(&mut cache, 8, 4, "EquippableStateMachine");
    register(&mut cache, 10, 4, "TimedState_DelayBeforeFuelDrain");
    register(&mut cache, 12, 4, "DeactivateCooldown");
    register(&mut cache, 14, 4, "EquippableStateMachine_PickUpOnCooldown");
    query(
        &cache,
        &[open(2, SCREEN), open(4, SCREEN_ITEM)],
        rows,
        "13.11",
    )
}

fn screen_rows(on: bool) -> [FieldRecord; 3] {
    let mut fields = [
        row(
            2,
            None,
            SCREEN,
            (22, "WallActivated", 1405358241),
            vec![u8::from(on)],
            1,
        ),
        row(
            2,
            Some(6),
            ACTIVE,
            (2, "IsActivated", 1939830999),
            vec![u8::from(on)],
            1,
        ),
        row(
            4,
            Some(8),
            MACHINE,
            (2, "CurrentState", 4056670932),
            packed(if on { 10 } else { 12 }),
            8,
        ),
    ];
    if !on {
        for r in &mut fields {
            r.packet_id += 1;
            r.time_ms += 30;
        }
    }
    fields
}

#[test]
fn screen_confirmation_may_be_later_but_owner_must_precede_the_pair() {
    let owner = row(2, None, SCREEN, (11, "Owner", 1022089157), packed(4), 8);
    let mut fields = vec![owner.clone()];
    fields.extend(screen_rows(true));
    fields.extend(screen_rows(false));
    let h = screen(&fields, 2);
    let span = h.intervals(Role::Screen).next().unwrap();
    assert_eq!(span.first.known_at().field_row_ordinal, 3);
    assert_eq!(span.duration_ms(), Some(30));
    assert_eq!(h.observed(2, 3).count(), 1);
    assert_eq!(h.observed(2, 4).count(), 0);
    assert_eq!(h.active_at(2, 99).count(), 0);
    assert_eq!(h.active_at(2, 100).next(), Some(span));
    assert_eq!(h.active_at(2, 129).next(), Some(span));
    assert_eq!(h.active_at(2, 130).count(), 0);
    assert_eq!(h.active_at(4, 100).count(), 0);
    assert!(!span.same_loop());
    let [a, b, mut state] = screen_rows(true);
    let late = screen(&[a.clone(), b.clone(), owner.clone(), state.clone()], 2);
    assert!(late.transitions[0].primary.is_none());
    state.object_net_guid = Some(14);
    let secondary = screen(&[owner, a, b, state], 2);
    assert!(secondary.transitions[0].primary.is_none());
}

#[test]
fn duplicate_wrong_order_outer_packet_and_polarity_do_not_pair() {
    let [a, b, _] = screen_rows(true);
    let mut delayed = b.clone();
    delayed.packet_id += 1;
    let mut inverse = b.clone();
    inverse.raw_bits = Some(vec![0].into());
    for h in [
        screen(&[a.clone(), b.clone(), b.clone()], 2),
        screen(&[a.clone(), b.clone()], 4),
        screen(&[a.clone(), inverse], 2),
        screen(&[a.clone(), delayed], 2),
        screen(&[b, a], 2),
    ] {
        assert!(h.spans.is_empty());
        assert!(h.refused.iter().any(|r| r.issue == Issue::ScreenPair));
    }
}

#[test]
fn an_unpaired_false_invalidates_an_open_span_without_an_end() {
    let [a, b, _] = screen_rows(true);
    let h = screen(&[a, b, screen_rows(false)[0].clone()], 2);
    let span = &h.spans[0];
    assert_eq!(span.censored, Some(Censor::Invalidated));
    assert!(span.end.is_none());
    assert_eq!(h.active_at(2, 100).count(), 0);
    let off = h.reading_at(2, None, Field::WallActivated, 2).unwrap();
    assert_eq!(off.value, Value::Flag(false));
}

#[test]
fn ordering_of_same_millisecond_edges_needs_the_physical_row() {
    let [mut off, mut confirm, _] = screen_rows(false);
    off.time_ms = 100;
    confirm.time_ms = 100;
    let [on, initial, _] = screen_rows(true);
    let h = screen(&[on, initial, off, confirm], 2);
    assert_eq!(h.spans[0].duration_ms(), Some(0));
    assert_eq!(h.observed(2, 1).count(), 1);
    assert_eq!(h.active_at(2, 100).count(), 0);
}

#[test]
fn repeated_true_is_an_observation_and_is_armed_does_not_close_burrowed() {
    for (build, h) in [("11.10", 60), ("12.00", 62), ("13.11", 61)] {
        let mut s = NetGuidCache::new();
        let a = (h, "IsBurrowed", 2671071791);
        let b = (h + 1, "IsArmed", 3166326863);
        group(&mut s, 1, loops::BOT, &[a, b]);
        let trigger = row(2, None, loops::BOT, b, vec![1], 1);
        let on = row(2, None, loops::BOT, a, vec![1], 1);
        let r = query(
            &s,
            &[open(2, loops::BOT)],
            &[on.clone(), on.clone(), trigger],
            build,
        );
        assert_eq!(r.transitions.len(), 2);
        assert_eq!(r.spans.len(), 1);
        assert_eq!(r.spans[0].censored, Some(Censor::StreamEnd));
        let wrong = query(
            &s,
            &[open(2, loops::BOT)],
            &[on],
            if h == 61 { "12.00" } else { "13.11" },
        );
        assert!(wrong.spans.is_empty());
        assert_eq!(wrong.refused.len(), 1);
    }
}

#[test]
fn decreasing_fuel_or_zero_does_not_imply_a_drain_flag() {
    let mut c = NetGuidCache::new();
    let amount = (2, "CurrentFuel", 2364527316);
    let flag = (3, "IsFuelDraining", 2158500965);
    group(&mut c, 1, FUEL, &[amount, flag]);
    register(&mut c, 6, 2, "Comp_AbilityFuelSystem");
    let level = |value: f64| row(2, Some(6), FUEL, amount, value.to_le_bytes().to_vec(), 64);
    let rows = [
        level(12.),
        level(0.),
        row(2, Some(6), FUEL, flag, vec![0], 1),
        level(f64::INFINITY),
        level(7.),
        row(2, Some(6), FUEL, flag, vec![0], 2),
        row(2, Some(6), FUEL, flag, vec![1], 1),
    ];
    let h = query(&c, &[open(2, PC)], &rows, "13.11");
    assert_eq!(h.fuel_at(2, 6, 1).amount.unwrap().1, 0.);
    assert!(h.fuel_at(2, 6, 1).draining.is_none());
    assert!(!h.fuel_at(2, 6, 2).draining.unwrap().1);
    assert!(h.fuel_at(2, 6, 3).amount.is_none());
    assert_eq!(h.fuel_at(2, 6, 3).draining, h.fuel_at(2, 6, 2).draining);
    assert_eq!(h.fuel_at(2, 6, 5).amount.unwrap().1, 7.);
    assert!(h.fuel_at(2, 6, 5).draining.is_none());
    assert!(h.fuel_at(2, 6, 6).draining.unwrap().1);
    assert_eq!(h.fuel_at(4, 6, 6), Fuel::default());
    assert_eq!(h.fuel_at(2, 8, 2), Fuel::default());
}

#[test]
fn concussion_is_signed_and_a_wrongly_projected_double_fails() {
    let mut c = NetGuidCache::new();
    let level = (4, "ConcussLevel", 1438182650);
    group(&mut c, 1, CONCUSS, &[level]);
    register(&mut c, 8, 2, "Comp_Actor_Concussable");
    let signal = row(
        2,
        Some(8),
        CONCUSS,
        level,
        (-0.25f64).to_le_bytes().to_vec(),
        64,
    );
    let mut bad = signal.clone();
    bad.value = FieldValue::F64(0.25);
    let h = query(&c, &[open(2, PC)], &[signal, bad], "13.11");
    assert_eq!(h.readings[0].value, Value::Scalar(-0.25));
    assert_eq!(
        h.reading_at(2, Some(8), Field::ConcussLevel, 0),
        Some(&h.readings[0])
    );
    assert!(h.reading_at(2, Some(8), Field::ConcussLevel, 1).is_none());
    assert_eq!(h.refused.len(), 1);
    assert!(h.spans.is_empty());
}

const TRAILS: &str = "/Game/Characters/BountyHunter/S0/Global/Trails/Comp_GameState_BountyHunter_TrailManager.Comp_GameState_BountyHunter_TrailManager_C";
const PATH: &str = "/Game/Characters/BountyHunter/S0/Global/Trails/Path_BountyHunter_Trail.Path_BountyHunter_Trail_C";
const PROXY: &str = "/Game/Characters/Paprika/S0/Ability_X/GameObject_Paprika_X_ForceProxyManager.GameObject_Paprika_X_ForceProxyManager_C";

#[test]
fn trails_positive_no_edit_sparse_and_clear_have_separate_meanings() {
    let mut c = NetGuidCache::new();
    let key = (2, "Trails", 452421793);
    group(&mut c, 1, TRAILS, &[key, (3, "Trails", 2532514693)]);
    let edit = |raw: &[u8]| row(2, Some(6), TRAILS, key, raw.to_vec(), raw.len() as u32 * 8);
    let rows = [
        edit(&[4, 4, 8, 16, 8, 0, 0]), // 2 slots, write path 4 at index 1
        edit(&[4, 0, 0]),              // positive no-edit, exactly one spare zero
        edit(&[0, 0]),                 // clear
        edit(&[0, 0, 0]),
        edit(&[4, 0, 2]),
        edit(&[4, 0, 0, 0]),
        edit(&[4, 4, 8, 16, 8, 0, 0, 0]),
        edit(&[4, 4, 8, 16, 9, 0, 0]),
        edit(&[4, 4, 8, 16, 10, 0, 0]),
        edit(&[4, 4, 0, 0]),
    ];
    let h = query(
        &c,
        &[open(2, crate::groups::BOMB_GAME_STATE), open(4, PATH)],
        &rows,
        "13.11",
    );
    assert_eq!(h.refused.len(), 7);
    let [edit, no_edit, clear] = h.trail_windows.as_slice() else {
        panic!()
    };
    assert_eq!(edit.size, 2);
    assert_eq!(edit.writes[0].index, 1);
    assert_eq!(edit.writes[0].path.as_ref().unwrap().actor, 4);
    assert!(no_edit.writes.is_empty() && clear.writes.is_empty());
    assert_eq!((no_edit.size, clear.size), (2, 0));
}

#[test]
fn trail_components_cannot_give_credit_to_a_future_write() {
    let mut c = NetGuidCache::new();
    let key = (2, "Trails", 452421793);
    let bind = "/Game/Characters/BountyHunter/S0/Ability_4/State_ActorTrailTargeting_BountyHunter.State_ActorTrailTargeting_BountyHunter_C";
    let track = "/Game/Characters/BountyHunter/S0/Ability_4/Ability_BountyHunter_4_WolfHoundBendable.Ability_BountyHunter_4_WolfHoundBendable_C";
    let target = (2, "TrailManager", 1902105441);
    group(&mut c, 1, TRAILS, &[key, (3, "Trails", 2532514693)]);
    group(&mut c, 2, bind, &[target]);
    register(&mut c, 8, 4, "State_ActorTrailTargeting_BountyHunter");
    let link = |id| row(4, Some(8), bind, target, packed(id), 8);
    let rows = [
        link(6),
        row(2, Some(6), TRAILS, key, vec![0, 0], 16),
        link(6),
        link(0),
        link(12),
        link(7),
    ];
    let h = query(
        &c,
        &[open(2, crate::groups::BOMB_GAME_STATE), open(4, track)],
        &rows,
        "13.11",
    );
    assert_eq!(h.refused.len(), 1);
    assert!(matches!(
        h.references[0].target,
        Target::TrailWrite { prior: false, .. }
    ));
    assert!(matches!(
        h.references[1].target,
        Target::TrailWrite { prior: true, .. }
    ));
    assert_eq!(h.references[2].target, Target::Null);
    assert_eq!(h.references[3].target, Target::Unknown);
}

#[test]
fn proxy_manager_is_bound_only_to_its_live_class_on_an_observed_build() {
    let mut c = NetGuidCache::new();
    let key = (2, "ProxyManager", 570240597);
    group(&mut c, 1, targets::USER, &[key]);
    register(&mut c, 6, 2, "Comp_ForceProxyManagerUser");
    let mut later = open(10, PROXY);
    later.packet_id = 11;
    later.time_ms = 101;
    let actors = [
        open(2, targets::FULL_BEND),
        open(4, PROXY),
        open(8, PC),
        later,
    ];
    let rows = [4, 8, 10, 0, 2, 6, 7].map(|n| row(2, Some(6), targets::USER, key, packed(n), 8));
    for build in ["13.09", "13.10", "13.11", "china-13.11"] {
        let h = query(&c, &actors, &rows, build);
        assert_eq!(h.refused.len(), 3);
        assert!(matches!(h.references[0].target, Target::Live(_)));
        assert_eq!(h.references[1].target, Target::Unknown);
        assert!(matches!(h.references[2].target, Target::Later(_)));
        assert_eq!(h.references[3].target, Target::Null);
    }
    assert_eq!(query(&c, &actors, &rows, "13.08").refused.len(), 7);
}
