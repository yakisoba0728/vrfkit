#![forbid(unsafe_code)]

//! Main-stream state machines, paired evidence and unresolved RPC envelopes.
use super::support::*;
use vrf_engine::{ReplayEvent, ReplayRecords};
use vrf_game::{
    abilities::phases::{Censor, Field, Fuel, History, Issue, Role, Value, programs::TimerValue},
    review::{Builder, Selection},
};
use vrf_records::{FieldRecord, FieldValue, UNRESOLVED_CLASS_NET_CACHE_PAYLOAD_FIELD_NAME as RAW};
use vrf_testkit::{
    BitBuf, BitWrite,
    replication::{layout, uint},
    schema::{Group, Guid, Snapshot},
};

const SCREEN: &str = "/Game/Characters/Pandemic/S0/Ability_E/GameObject_Pandemic_E_SmokeScreenManager.GameObject_Pandemic_E_SmokeScreenManager_C";
const ITEM: &str = "/Game/Characters/Pandemic/S0/Ability_E/Ability_Pandemic_E_SmokeScreen.Ability_Pandemic_E_SmokeScreen_C";
const ACTIVE: &str =
    "/Game/Characters/States/ActivatableActorComponent.ActivatableActorComponent_C";
const MACHINE: &str = "/Script/ShooterGame.EquippableStateMachineComponent";
const FUEL: &str = "/Game/Characters/Components/Comp_AbilityFuelSystem.Comp_AbilityFuelSystem_C";
const SPRINTER: &str = "/Game/Characters/Sprinter/Sprinter_PC.Sprinter_PC_C";
const TIMER: &str = "/Script/ShooterGame.SyncedTimerComponent";
const MAGE: &str = "/Game/Characters/Mage/S0/Ability_E/GameObject_Mage_E_WorldSmoke.GameObject_Mage_E_WorldSmoke_C";
const WUSHU: &str = "/Game/Characters/Wushu/S0/Ability_4/GameObject_Wushu_4_SmokeZone.GameObject_Wushu_4_SmokeZone_C";
const TRAP: &str = "/Script/ShooterGame.TrapComponent";
const NOX: &str =
    "/Game/Characters/Nox/S0/Ability_Q/GameObject_Nox_WallTrap.GameObject_Nox_WallTrap_C";
const ROLES: [&str; 5] = [
    "ExpandTimer",
    "ActiveTimer",
    "EndTelegraph",
    "ContractTimer",
    "DestroyTimer",
];

fn run(class: &str, snapshot: &Snapshot, packets: Vec<Vec<FieldRecord>>) -> History {
    let registry = schema(snapshot);
    let mut b = Builder::new(Selection {
        phases: true,
        ..Selection::default()
    });
    let routes = b.requirements().routes();
    let mut replay = summary(routes);
    b.observe(&ReplayEvent::Metadata(&replay.metadata)).unwrap();
    let mut actors = vec![open(2, class), open(4, ITEM)];
    for mut fields in packets {
        for f in &mut fields {
            f.packet_id = replay.packets;
        }
        b.observe(&ReplayEvent::Records(ReplayRecords {
            schema: registry.packet_schema(),
            fields: &fields,
            actors: &actors,
            wire_routes: routes,
            wire_values: Some(&[]),
            ..Default::default()
        }))
        .unwrap();
        count(&mut replay, &fields, &actors, &[]);
        actors.clear();
    }
    let h = b.finish(&replay).unwrap().phases.unwrap();
    assert!(h.effects.is_ok() && h.blinds.is_ok());
    h
}
fn bits(mut f: FieldRecord, obj: Option<u32>, raw: BitBuf) -> FieldRecord {
    let (bytes, width) = raw.finish();
    f.object_net_guid = obj;
    f.bit_count = width;
    f.raw_bits = Some(bytes.into());
    f
}

fn screen(outer: u32, packets: Vec<Vec<FieldRecord>>) -> History {
    let snapshot = Snapshot {
        guids: vec![
            Guid::new(6, outer, "ActivatableActorComponent"),
            Guid::new(8, 4, "EquippableStateMachine"),
            Guid::new(10, 4, "TimedState_DelayBeforeFuelDrain"),
            Guid::new(12, 4, "DeactivateCooldown"),
        ],
        groups: vec![
            Group::new(1, SCREEN, 23)
                .field(11, "Owner", 1_022_089_157)
                .field(22, "WallActivated", 1_405_358_241),
            Group::new(2, ACTIVE, 3).field(2, "IsActivated", 1_939_830_999),
            Group::new(3, MACHINE, 3).field(2, "CurrentState", 4_056_670_932),
        ],
    };
    run(SCREEN, &snapshot, packets)
}
fn owner() -> FieldRecord {
    reference(field(2, SCREEN, 11, "Owner", 1_022_089_157), 4)
}
fn edge(on: bool, time: u32) -> Vec<FieldRecord> {
    let mut primary = reference(
        field(4, MACHINE, 2, "CurrentState", 4_056_670_932),
        if on { 10 } else { 12 },
    );
    primary.object_net_guid = Some(8);
    let mut rows = vec![
        bits(
            field(2, SCREEN, 22, "WallActivated", 1_405_358_241),
            None,
            vec![on],
        ),
        bits(
            field(2, ACTIVE, 2, "IsActivated", 1_939_830_999),
            Some(6),
            vec![on],
        ),
        primary,
    ];
    for row in &mut rows {
        row.time_ms = time;
    }
    rows
}

#[test]
fn prior_owner_and_later_corroboration_have_distinct_boundaries() {
    let mut start = edge(true, 500);
    start.insert(0, owner());
    let h = screen(2, vec![start.clone(), edge(false, 523)]);
    let span = h.intervals(Role::Screen).next().unwrap();
    assert_eq!(span.first.known_at().field_row_ordinal, 3);
    assert_eq!(span.duration_ms(), Some(23));
    assert_eq!(h.observed(2, 3).count(), 1);
    assert_eq!(h.observed(2, 4).count(), 0);
    assert_eq!(h.active_at(2, 499).count(), 0);
    assert_eq!(h.active_at(2, 522).next(), Some(span));
    assert_eq!(h.active_at(2, 523).count(), 0);
    assert!(h.active_at(4, 505).next().is_none());
    start[..3].rotate_left(1);
    let h = screen(2, vec![start]);
    assert!(h.transitions[0].primary.is_none());

    let h = screen(2, vec![edge(true, 500), edge(false, 500)]);
    assert_eq!(h.spans[0].duration_ms(), Some(0));
    assert_eq!(h.observed(2, 1).count(), 1);
    assert_eq!(h.active_at(2, 500).count(), 0);
}

#[test]
fn conflicting_pairs_invalidate_intervals_without_fabricating_an_end() {
    let mut pair = edge(true, 500);
    pair.truncate(2);
    for fault in 0..5 {
        let mut inputs = pair.clone();
        let mut outer = 2;
        let mut tail = Vec::new();
        match fault {
            0 => inputs.push(inputs[1].clone()),
            1 => outer = 4,
            2 => inputs[1].raw_bits = Some(vec![0].into()),
            3 => inputs.reverse(),
            _ => tail = inputs.split_off(1),
        }
        let h = screen(outer, vec![inputs, tail]);
        assert!(h.spans.is_empty());
        assert!(h.refused.iter().any(|r| r.issue == Issue::ScreenPair));
    }
    let h = screen(2, vec![pair, vec![edge(false, 550).remove(0)]]);
    assert_eq!(h.spans[0].censored, Some(Censor::Invalidated));
    assert!(h.spans[0].end.is_none());
    assert!(h.active_at(2, 510).next().is_none());
    assert_eq!(
        h.reading_at(2, None, Field::WallActivated, 2)
            .unwrap()
            .value,
        Value::Flag(false)
    );
}

#[test]
fn fuel_and_drain_flags_advance_independently() {
    let s = Snapshot {
        guids: vec![Guid::new(6, 2, "Comp_AbilityFuelSystem")],
        groups: vec![
            Group::new(1, FUEL, 4)
                .field(2, "CurrentFuel", 2_364_527_316)
                .field(3, "IsFuelDraining", 2_158_500_965),
        ],
    };
    let fuel = |n: f64| {
        bits(
            field(2, FUEL, 2, "CurrentFuel", 2_364_527_316),
            Some(6),
            uint(n.to_bits(), 64),
        )
    };
    let drain = |raw| {
        bits(
            field(2, FUEL, 3, "IsFuelDraining", 2_158_500_965),
            Some(6),
            raw,
        )
    };
    let h = run(
        SPRINTER,
        &s,
        vec![vec![
            fuel(5.),
            fuel(0.),
            drain(vec![false]),
            fuel(f64::NAN),
            fuel(2.),
            drain(vec![false, true]),
            drain(vec![true]),
        ]],
    );
    let at = |row| h.fuel_at(2, 6, row);
    assert_eq!(at(1).amount.unwrap().1, 0.);
    assert!(at(1).draining.is_none());
    assert!(!at(2).draining.unwrap().1);
    assert!(at(3).amount.is_none());
    assert_eq!(at(3).draining, at(2).draining);
    assert_eq!(at(5).amount.unwrap().1, 2.);
    assert!(at(5).draining.is_none() && at(6).draining.unwrap().1);
    assert_eq!(h.fuel_at(4, 6, 4), Fuel::default());
}

fn timers() -> Snapshot {
    let mut guids: Vec<_> = ROLES
        .iter()
        .enumerate()
        .map(|(i, &role)| Guid::new(6 + 2 * i as u32, 2, role))
        .collect();
    guids.push(Guid::new(16, 2, "TrapComp"));
    Snapshot {
        guids,
        groups: vec![
            Group::cache(1, TIMER, 3)
                .field(0, "MulticastSetNetExpireTime", 3_142_790_753)
                .field(1, "MulticastSetTimerDuration", 223_095_281)
                .field(2, "MulticastStopTimer", 3_257_744_030),
            Group::new(2, format!("{TIMER}:MulticastSetNetExpireTime"), 1).field(
                0,
                "NewNetExpireTime",
                1_476_346_269,
            ),
            Group::new(3, format!("{TIMER}:MulticastSetTimerDuration"), 1).field(
                0,
                "NewDuration",
                4_069_010_149,
            ),
            Group::new(4, TRAP, 4).field(2, "AuthCurrentState", 419_838_340),
            Group::cache(5, TRAP, 1).field(0, "MulticastTransitionToState", 1_108_685_700),
            Group::new(6, format!("{TRAP}:MulticastTransitionToState"), 2).field(
                0,
                "NewState",
                1_194_457_553,
            ),
        ],
    }
}
fn shell(label: &str, id: u32, handle: u32, payload: Option<BitBuf>) -> FieldRecord {
    let raw = if handle == 2 {
        Vec::new()
    } else {
        layout(&payload.into_iter().map(|v| (0, v)).collect::<Vec<_>>())
    };
    let mut buf = BitBuf::new();
    buf.serialized_int(handle, if id == 16 { 2 } else { 3 })
        .sized(&raw);
    let mut f = bits(field(2, label, u32::MAX, RAW, 0), Some(id), buf);
    f.compatible_checksum = None;
    f
}
fn timer(i: usize, h: u32, n: Option<f32>) -> FieldRecord {
    shell(
        ROLES[i],
        6 + 2 * i as u32,
        h,
        n.map(vrf_testkit::replication::float),
    )
}
fn sequence() -> Vec<Vec<FieldRecord>> {
    (0..5)
        .flat_map(|i| {
            [
                vec![timer(i, 1, Some(i as f32 + 0.5))],
                vec![timer(i, 0, Some(4. + i as f32))],
            ]
        })
        .collect()
}

#[test]
fn opening_timer_plan_keeps_omissions_and_later_stops() {
    let mut p = sequence();
    let mut stop = timer(3, 2, None);
    stop.time_ms = 1100;
    p.push(vec![stop]);
    let s = timers();
    let h = run(MAGE, &s, p.clone()).programs;
    let plan = h.smoke(2).unwrap();
    assert_eq!(plan.contract.expiry.value, TimerValue::Expiry(7.));
    assert_eq!(
        plan.contract.next_command.as_ref().unwrap().value,
        TimerValue::Stop
    );
    p[0][0] = timer(0, 1, None);
    let h = run(WUSHU, &s, p.clone()).programs;
    assert_eq!(
        h.smoke(2).unwrap().expand.duration.as_ref().unwrap().value,
        TimerValue::OmittedDuration
    );
    assert!(run(MAGE, &s, p.clone()).programs.smokes.is_empty());
    p[3][0].bit_count -= 1;
    assert!(run(WUSHU, &s, p).programs.smokes.is_empty());
    for n in [-1., 0., f32::INFINITY] {
        let h = run(MAGE, &s, vec![vec![timer(0, 1, Some(n))]]);
        assert!(h.programs.timers.is_empty());
    }
}

#[test]
fn trap_echo_is_unique_ordered_and_same_tick() {
    let call = shell("TrapComp", 16, 0, Some(uint(3, 3)));
    let mut echo = bits(field(2, "TrapComp", 2, "", 0), Some(16), uint(3, 3));
    echo.field_name = None;
    echo.compatible_checksum = None;
    let s = timers();
    for case in 0..6 {
        let mut packets = vec![vec![call.clone()], vec![echo.clone()]];
        match case {
            1 => packets.reverse(),
            2 => packets.push(vec![echo.clone()]),
            3 => packets[1][0].time_ms += 1,
            4 => packets[1][0].raw_bits = Some(vec![4].into()),
            5 => packets[1][0].value = FieldValue::I64(3),
            _ => {}
        }
        let h = run(NOX, &s, packets).programs;
        assert_eq!(h.confirmed_traps().count(), usize::from(case == 0));
        if case == 0 {
            assert_eq!(h.traps[0].counterpart, Some(h.traps[1].at));
            assert_eq!(h.traps[1].counterpart, Some(h.traps[0].at));
        }
    }
}
