use super::*;
use crate::gameplay::tests::group_sized;
use programs::TimerValue;
use vrf_testkit::{BitWrite, BitWriter};

const TIMER: &str = "/Script/ShooterGame.SyncedTimerComponent";
const TRAP: &str = "/Script/ShooterGame.TrapComponent";
const MAGE: &str = "/Game/Characters/Mage/S0/Ability_E/GameObject_Mage_E_WorldSmoke.GameObject_Mage_E_WorldSmoke_C";
const WUSHU: &str = "/Game/Characters/Wushu/S0/Ability_4/GameObject_Wushu_4_SmokeZone.GameObject_Wushu_4_SmokeZone_C";
const NOX: &str =
    "/Game/Characters/Nox/S0/Ability_Q/GameObject_Nox_WallTrap.GameObject_Nox_WallTrap_C";
const FLASH: &str = "/Game/Characters/Nox/S0/Ability_E/GameObject_Nox_StealthingTrap_Flash_2.GameObject_Nox_StealthingTrap_Flash_2_C";
const PINE: &str =
    "/Game/Characters/Pine/S0/Ability_Q/GameObject_Pine_Q_SeizeTrap.GameObject_Pine_Q_SeizeTrap_C";
const BARBED: &str =
    "/Game/Characters/Nox/S0/Ability_4/GameObject_Nox_BarbedWire.GameObject_Nox_BarbedWire_C";
const ROLES: [&str; 5] = [
    "ExpandTimer",
    "ActiveTimer",
    "EndTelegraph",
    "ContractTimer",
    "DestroyTimer",
];

fn setup(timers: u32, outer: u32) -> NetGuidCache {
    let mut c = NetGuidCache::new();
    group_sized(
        &mut c,
        1,
        format!("{TIMER}_ClassNetCache"),
        timers,
        [
            (0, "MulticastSetNetExpireTime", 3142790753),
            (1, "MulticastSetTimerDuration", 223095281),
            (2, "MulticastStopTimer", 3257744030),
        ],
    );
    group_sized(
        &mut c,
        2,
        format!("{TIMER}:MulticastSetNetExpireTime"),
        1,
        [(0, "NewNetExpireTime", 1476346269)],
    );
    group_sized(
        &mut c,
        3,
        format!("{TIMER}:MulticastSetTimerDuration"),
        1,
        [(0, "NewDuration", 4069010149)],
    );
    group_sized(&mut c, 4, TRAP, 4, [(2, "AuthCurrentState", 419838340)]);
    group_sized(
        &mut c,
        5,
        format!("{TRAP}_ClassNetCache"),
        1,
        [(0, "MulticastTransitionToState", 1108685700)],
    );
    group_sized(
        &mut c,
        6,
        format!("{TRAP}:MulticastTransitionToState"),
        2,
        [(0, "NewState", 1194457553)],
    );
    for (i, name) in ROLES.iter().enumerate() {
        register(&mut c, 6 + 2 * i as u32, outer, name);
    }
    register(&mut c, 16, outer, "TrapComp");
    register(&mut c, 18, outer, "Trap Component");
    register(&mut c, 20, outer, "Trap");
    register(&mut c, 22, outer, "SyncedTimer_WallActivate");
    register(&mut c, 24, outer, "SyncedTimer");
    c
}

fn run(c: &NetGuidCache, class: &str, rows: &[FieldRecord], version: &str) -> programs::History {
    let op = ActorRecord {
        time_ms: 100,
        packet_id: 1,
        ..open(2, class)
    };
    query(c, &[op], rows, version).programs
}

fn envelope(id: u32, component: &str, slot: u32, trap: bool, value: Option<u32>) -> FieldRecord {
    let mut body = BitWriter::new();
    if slot != 2 {
        body.bit(false);
        if let Some(x) = value {
            let n = if trap { 3 } else { 32 };
            body.int_packed(1).int_packed(n).bits(x.into(), n);
        }
        body.int_packed(0);
    }
    let (raw, n) = BitWriter::new()
        .serialized_int(slot, if trap { 2 } else { 3 })
        .int_packed(body.bit_len())
        .extend_bits(&body)
        .finish();
    let mut f = row(
        2,
        Some(id),
        component,
        (u32::MAX, "__vrfkit_unresolved_class_net_cache_payload__", 0),
        raw,
        n,
    );
    f.compatible_checksum = None;
    f
}

fn timer(i: usize, h: u32, x: Option<f32>) -> FieldRecord {
    envelope(6 + 2 * i as u32, ROLES[i], h, false, x.map(f32::to_bits))
}

fn initial(omit: bool) -> Vec<FieldRecord> {
    let mut rows = Vec::new();
    for i in 0..5 {
        let duration = (!(i == 0 && omit)).then_some(0.5 + i as f32);
        rows.push(timer(i, 1, duration));
        rows.push(timer(i, 0, Some(4. + i as f32)));
    }
    for (i, f) in rows.iter_mut().enumerate() {
        f.packet_id += i as u32;
    }
    rows
}

#[test]
fn an_opening_plan_and_subsequent_changes_use_different_clocks() {
    let c = setup(3, 2);
    let mut rows = initial(false);
    for (i, mut f) in [
        timer(3, 2, None),
        timer(3, 1, Some(1.5)),
        timer(3, 0, Some(6.5)),
    ]
    .into_iter()
    .enumerate()
    {
        f.time_ms = 3000;
        f.packet_id = 22 + i as u32;
        rows.push(f);
    }
    let h = run(&c, MAGE, &rows, "13.11");
    assert!(h.refused.is_empty(), "{:?}", h.refused);
    let p = h.smoke(2).unwrap();
    assert_eq!(h.timers_for(2).count(), 13);
    assert_eq!(h.settings.len(), 6);
    assert_eq!(p.contract.expiry.value, TimerValue::Expiry(7.));
    assert_eq!(
        p.contract.next_command.as_ref().unwrap().value,
        TimerValue::Stop
    );
    assert_eq!(
        h.settings[5].duration.as_ref().unwrap().value,
        TimerValue::Duration(1.5)
    );
    assert!(h.settings[5].next_command.is_none());
}

#[test]
fn omitted_duration_is_neither_zero_nor_an_absent_command() {
    let c = setup(3, 2);
    let rows = initial(true);
    assert_eq!(
        (rows[0].bit_count, rows[1].bit_count, rows[2].bit_count),
        (18, 67, 66)
    );
    let h = run(&c, WUSHU, &rows, "13.10");
    let expand = &h.smoke(2).unwrap().expand;
    assert_eq!(
        expand.duration.as_ref().unwrap().value,
        TimerValue::OmittedDuration
    );
    assert_eq!(expand.expiry.value, TimerValue::Expiry(4.));
    assert!(run(&c, MAGE, &rows, "13.11").smokes.is_empty());
    assert!(run(&c, WUSHU, &rows[1..], "13.11").smokes.is_empty());
}

#[test]
fn timer_route_length_and_receiver_are_all_required() {
    let valid = timer(0, 1, Some(0.25));
    for c in [setup(4, 2), setup(3, 4)] {
        assert!(
            run(&c, MAGE, std::slice::from_ref(&valid), "13.11")
                .timers
                .is_empty()
        );
    }
    let c = setup(3, 2);
    for i in 0..7 {
        let mut f = valid.clone();
        match i {
            0 => f.bit_count -= 1,
            1 => f.field_name = None,
            2 => f.value = FieldValue::F64(0.25),
            3 => f.channel_index = 5,
            4 => f = timer(0, 1, Some(-1.)),
            5 => f = timer(0, 1, Some(f32::NAN)),
            _ => f = timer(0, 1, Some(0.)),
        }
        assert!(run(&c, MAGE, &[f], "13.11").timers.is_empty());
    }
    assert!(run(&c, NOX, &[valid], "13.11").timers.is_empty());
}

#[test]
fn a_failed_duration_breaks_continuity_and_a_duplicate_opening_is_ambiguous() {
    let c = setup(3, 2);
    let mut rows = initial(false);
    rows.push(rows[9].clone());
    let h = run(&c, MAGE, &rows, "13.11");
    assert!(h.smokes.is_empty());
    assert_eq!(h.settings.len(), 6);
    rows.pop();
    let mut bad = rows[0].clone();
    bad.bit_count -= 1;
    rows.insert(1, bad);
    let h = run(&c, MAGE, &rows, "13.11");
    assert!(h.smokes.is_empty() && h.settings[0].duration.is_none());
}

#[test]
fn only_the_rift_decoy_has_four_opening_roles() {
    let real = "/Game/Characters/Rift/S0/Ability_E/GameObject_Rift_E_SmokeZone.GameObject_Rift_E_SmokeZone_C";
    let decoy = "/Game/Characters/Rift/S0/Ability_E/GameObject_Rift_E_SmokeZone_Fake.GameObject_Rift_E_SmokeZone_Fake_C";
    let c = setup(3, 2);
    let mut rows = initial(true);
    assert!(
        run(&c, real, &rows, "13.11")
            .smoke(2)
            .unwrap()
            .telegraph
            .is_some()
    );
    assert!(run(&c, decoy, &rows, "13.11").smokes.is_empty());
    rows.drain(4..6);
    assert!(
        run(&c, decoy, &rows, "13.11")
            .smoke(2)
            .unwrap()
            .telegraph
            .is_none()
    );
    assert!(run(&c, real, &rows, "13.11").smokes.is_empty());
}

#[test]
fn ordinary_component_property_does_not_break_a_timer_pair() {
    let c = setup(3, 2);
    let mut rows = initial(false);
    let mut prop = row(2, Some(6), "ExpandTimer", (3, "", 0), vec![1], 1);
    prop.field_name = None;
    prop.compatible_checksum = None;
    prop.packet_id = rows[0].packet_id;
    rows.insert(1, prop);
    let h = run(&c, MAGE, &rows, "13.11");
    assert!(h.refused.is_empty());
    assert_eq!(h.timers.len(), 10);
    assert!(h.smoke(2).unwrap().expand.duration.is_some());
}

#[test]
fn named_timer_arguments_are_already_unwrapped() {
    let class = "/Game/Characters/Sprinter/S0/Ability_4/GameObject_Sprinter_4_Tunnel.GameObject_Sprinter_4_Tunnel_C";
    let c = setup(3, 2);
    let mut f = row(
        2,
        Some(22),
        &format!("{TIMER}_ClassNetCache"),
        (0, "MulticastSetNetExpireTime.NewNetExpireTime", 1476346269),
        3.5_f32.to_le_bytes().to_vec(),
        32,
    );
    let h = run(&c, class, std::slice::from_ref(&f), "13.11");
    assert!(!h.timers[0].alias);
    assert_eq!(h.timers[0].value, TimerValue::Expiry(3.5));
    let shell = "/Game/Characters/Cashew/S0/Ability_Q/Projectile_Cashew_Q_ShellShockGrenade.Projectile_Cashew_Q_ShellShockGrenade_C";
    assert!(
        run(&c, shell, std::slice::from_ref(&f), "13.11")
            .timers
            .is_empty()
    );
    let mut valid = f.clone();
    valid.object_net_guid = Some(24);
    assert_eq!(run(&c, shell, &[valid], "13.11").timers.len(), 1);
    f.value = FieldValue::F64(3.75);
    assert!(run(&c, class, &[f], "13.11").timers.is_empty());
}

fn trap_rows(spaced: bool, code: u32) -> [FieldRecord; 2] {
    let (label, obj) = if spaced {
        ("Trap Component", 18)
    } else {
        ("TrapComp", 16)
    };
    let call = envelope(obj, label, 0, true, Some(code));
    let mut state = row(2, Some(obj), label, (2, "", 0), vec![code as u8], 3);
    state.field_name = None;
    state.compatible_checksum = None;
    state.packet_id += 1;
    [call, state]
}

#[test]
fn trap_echo_requires_order_uniqueness_and_no_rival() {
    let c = setup(3, 2);
    let [call, state] = trap_rows(false, 3);
    let h = run(&c, NOX, &[call.clone(), state.clone()], "13.11");
    let hit = h.confirmed_traps().next().unwrap();
    assert_eq!(hit.code, 3);
    assert_eq!(hit.counterpart, Some(h.traps[1].at));
    assert_eq!(h.traps[1].counterpart, Some(hit.at));
    for i in 0..6 {
        let mut inputs = vec![call.clone(), state.clone()];
        match i {
            0 => inputs.push(state.clone()),
            1 => inputs.insert(0, call.clone()),
            2 => inputs.swap(0, 1),
            3 => inputs[1].raw_bits = Some(vec![4].into()),
            4 => inputs[1].time_ms += 1,
            _ => inputs.push(FieldRecord {
                value: FieldValue::I64(3),
                ..state.clone()
            }),
        }
        assert_eq!(run(&c, NOX, &inputs, "13.11").confirmed_traps().count(), 0);
    }
}

#[test]
fn code_three_is_local_to_the_wall_component_and_spaced_alias_is_build_checked() {
    let c = setup(3, 2);
    let [wall, _] = trap_rows(false, 3);
    assert!(run(&c, PINE, &[wall], "13.11").traps.is_empty());
    let [flash, _] = trap_rows(true, 3);
    assert!(run(&c, FLASH, &[flash], "12.08").traps.is_empty());
    let inputs = trap_rows(true, 4);
    assert_eq!(
        run(&c, FLASH, &inputs, "12.08").confirmed_traps().count(),
        1
    );
    assert!(run(&c, FLASH, &inputs, "12.07").traps.is_empty());
    assert!(run(&setup(3, 4), FLASH, &inputs, "12.08").traps.is_empty());
}

#[test]
fn alias_slot_width_and_field_name_cannot_be_substituted() {
    let c = setup(3, 2);
    let [mut call, mut state] = trap_rows(false, 3);
    assert_eq!(call.bit_count, 37);
    call.bit_count = 36;
    state.compatible_checksum = Some(419838340);
    assert!(run(&c, NOX, &[call, state], "13.11").traps.is_empty());
}

#[test]
fn terminal_command_without_echo_does_not_supply_a_state() {
    let c = setup(3, 2);
    let mut f = row(
        2,
        Some(20),
        &format!("{TRAP}_ClassNetCache"),
        (0, "MulticastTransitionToState.NewState", 1194457553),
        vec![6],
        3,
    );
    let h = run(&c, BARBED, std::slice::from_ref(&f), "13.11");
    let t = &h.traps[0];
    assert_eq!(t.kind, programs::TrapKind::Transition);
    assert!(t.counterpart.is_none() && !t.alias);
    f.raw_bits = Some(vec![3].into());
    assert!(run(&c, BARBED, &[f], "13.11").traps.is_empty());
}
