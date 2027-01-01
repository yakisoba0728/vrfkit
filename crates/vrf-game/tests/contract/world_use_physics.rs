#![forbid(unsafe_code)]

use super::{STATE, support};
use vrf_engine::{
    CheckpointMode, ReplayEvent, ReplayReader, ReplayRecords, ReplayVisitor, Route, Routes,
};
use vrf_game::{interactions as use_events, physics_forces as physics, world_clock as world};
use vrf_testkit::{
    BitBuf, BitWrite, Build, Replay,
    actor::{Actor, Spawn, Target},
    frame::Frame,
    replication::{Members, array, calls, dense, float, guid, layout, uint},
    schema::{Group, Guid, Snapshot},
};

const BUILD: Build = Build::V1311;
const SETTINGS: &str = "/Script/ShooterGame.AresWorldSettings";
const SKIRMISH: &str = "/Game/GameModes/Skirmish/SkirmishGameState.SkirmishGameState_C";
const SWIFT: &str = "/Game/GameModes/_Development/Swiftplay_EndOfRoundCredits/Swiftplay_EoRCredits_GameState.Swiftplay_EoRCredits_GameState_C";
const USER: &str = "/Script/ShooterGame.InteractableUserComponent";
const USABLE: &str = "/Script/ShooterGame.UsableComponent";
const CORPSE: &str = "/Script/ShooterGame.CorpseExploitationComponent";
const PINE: &str =
    "/Game/Characters/Pine/S0/Ability_4/Ability_Pine_4_UsableTP.Ability_Pine_4_UsableTP_C";
const HAWK: &str = "/Game/Characters/Guide/S0/Ability_E/Projectile_Guide_E_HawkFlash.Projectile_Guide_E_HawkFlash_C";
const MANAGER: &str = "/Script/ShooterGame.ForceModuleManagerComponent";
const APPLY: &str = "NetMulticastApplyForceModule";
const FINITE: &str = "/Script/ShooterGame.FiniteSpeedMovementComponent";
const SPLINE: &str = "/Script/ShooterGame.SplineMovementComponent";

fn spawn(archetype: u32) -> Option<Spawn> {
    Some(Spawn {
        archetype,
        ..Default::default()
    })
}

fn archetype(id: u32, path: &str) -> [Guid; 2] {
    let (package, class) = path.rsplit_once('.').unwrap();
    [
        Guid::new(id, 0, package),
        Guid::new(id + 2, id, format!("Default__{class}")),
    ]
}

fn object(id: u32, class: u32) -> Target {
    Target::Subobject {
        id,
        class,
        outer: None,
    }
}

fn replay(data: &[u8]) -> Vec<u8> {
    let mut file = Replay::stored(BUILD);
    file.data(0, 30000, data);
    file.finish()
}

fn world_bytes(group: &str, slots: u32, request: BitBuf) -> Vec<u8> {
    let mut schema = Snapshot {
        guids: vec![Guid::new(7, 0, SETTINGS)],
        groups: vec![
            Group::new(1, SETTINGS, 20)
                .field(15, "WorldGravityZ", 1726438979)
                .field(17, "TimeDilation", 2589039588),
            Group::new(2, group, slots)
                .field(21, "ReplicatedWorldTimeSecondsDouble", 3201434597)
                .field(118, "SlowTimeRequests", 3189510968)
                .field(119, "TimeSlowGoal", 3168352887)
                .field(124, "ActiveSlowTimeEffects", 1807371052),
        ],
    };
    schema.guids.extend(archetype(3, group));
    let state = Actor::new(BUILD, 4, 2);
    let settings = Actor::new(BUILD, 5, 7);
    let mut frames = Frame::new(1.0)
        .schema(&schema)
        .bunch(settings.open(
            None,
            &settings.properties(&[(15, float(-980.0)), (17, float(0.25))]),
        ))
        .bunch(state.open(
            spawn(5),
            &state.properties(&[
                (21, uint(75.125f64.to_bits(), 64)),
                (118, request),
                (124, vec![false]),
            ]),
        ))
        .encode();
    frames.extend(
        Frame::new(2.0)
            .bunch(settings.update(settings.properties(&[(17, float(1.0))])))
            .encode(),
    );
    replay(&frames)
}

#[test]
fn clock_settings_and_sparse_requests_keep_their_own_packet_positions() {
    for (group, slots) in [(STATE, 142), (SWIFT, 142), (SKIRMISH, 130)] {
        let result = world::read_bytes(&world_bytes(group, slots, dense(&[]))).unwrap();
        let h = result.value;
        assert!(h.refused.is_empty(), "{h:?}");
        assert_eq!(h.events.len(), 6, "{h:?}");
        let s = h.summary();
        assert_eq!(s.world_time_seconds.first, Some(75.125));
        assert_eq!(s.time_dilation.first, Some(0.25));
        assert_eq!(s.time_dilation.last, Some(1.0));
        assert_eq!(s.world_gravity_z.last, Some(-980.0));
        assert_eq!(s.active_slow_time_effects.last, Some(false));
        assert_eq!((s.request_writes, s.request_edits), (1, 0));
        assert_eq!(h.events[2].position.source.time_ms, 1000);
        assert!(matches!(&h.events[3].kind,
            world::Kind::SlowTimeRequests { capacity: 0, edits } if edits.is_empty()));
        assert_ne!(
            h.events[3].position.source.packet_id,
            h.events[1].position.source.packet_id
        );
        assert!(
            h.events
                .windows(2)
                .all(|w| w[0].position.precedes(w[1].position))
        );
    }
}

#[test]
fn world_rejects_wrong_receiver_size_and_unverified_generated_member() {
    let bad = world::read_bytes(&world_bytes(STATE, 141, dense(&[])))
        .unwrap()
        .value;
    assert_eq!(bad.refused.len(), 3);
    assert_eq!(bad.summary().world_time_seconds.writes, 0);
    let forged = dense(&[vec![(119, float(0.125))]]);
    let bad = world::read_bytes(&world_bytes(STATE, 142, forged))
        .unwrap()
        .value;
    assert_eq!(bad.refused.len(), 1);
    assert_eq!(bad.summary().request_writes, 0);
    assert_eq!(bad.summary().world_time_seconds.writes, 1);
}

fn user_group() -> Group {
    Group::new(1, USER, 10)
        .field(2, "CurrentUsingComponent", 2976205367)
        .field(3, "UseFinishType", 985368745)
        .field(4, "ChangeId", 3631242266)
        .field(5, "CurrentUsingStartTime", 2319860043)
        .field(6, "Character", 1771532671)
        .field(7, "NetTimestamp", 1526373506)
        .field(8, "RespawnNumber", 1804051860)
}

fn start(id: u64) -> Members {
    vec![
        (2, guid(22)),
        (4, uint(id, 32)),
        (5, float(2.0)),
        (6, guid(4)),
        (7, float(62.0)),
        (8, uint(1, 32)),
    ]
}

fn reset(id: u64) -> Members {
    vec![
        (2, guid(0)),
        (3, uint(2, 2)),
        (4, uint(id, 32)),
        (5, float(-1.0)),
        (6, guid(0)),
        (7, float(f32::MIN)),
        (8, uint(u32::MAX.into(), 32)),
    ]
}

fn interaction_bytes(owner: u32, edits: &[Members]) -> Vec<u8> {
    interaction_replay(owner, edits, false)
}

fn interaction_replay(owner: u32, edits: &[Members], close_target: bool) -> Vec<u8> {
    let mut schema = Snapshot {
        guids: vec![
            Guid::new(6, owner, "InteractableUser"),
            Guid::new(7, 0, USER),
            Guid::new(8, 4, "CorpseExploitation"),
            Guid::new(9, 0, CORPSE),
            Guid::new(22, 20, "Usable"),
            Guid::new(23, 0, USABLE),
        ],
        groups: vec![
            user_group(),
            Group::new(2, CORPSE, 4).field(2, "bCanBeExploited", 2677864857),
            Group::new(3, USABLE, 9)
                .field(2, "UseTime", 2885523727)
                .field(3, "bIsUsable", 953593237)
                .field(4, "HighestProgress", 3565224348)
                .field(5, "AuthUsingCharacters", 2354322982)
                .field(6, "User", 467255569),
            Group::new(4, PINE, 62).field(60, "CurrentUsableTarget", 3139130368),
        ],
    };
    schema.guids.extend(archetype(11, PINE));
    schema.guids.extend(archetype(
        15,
        vrf_game::classes::Agent::Hunter.character_class(),
    ));
    let user = Actor::new(BUILD, 4, 4);
    let target = Actor::new(BUILD, 6, 20);
    let corpse = |flag| user.block(object(8, 9), true, &layout(&[(2, vec![flag])]));
    let usable = |samples: Members| target.block(object(22, 23), true, &layout(&samples));
    let mut frames = Frame::new(1.0)
        .schema(&schema)
        .bunch(user.open(spawn(17), &corpse(false)))
        .bunch(
            target.open(
                spawn(13),
                &[
                    target.properties(&[(60, guid(22))]),
                    usable(vec![
                        (2, float(4.0)),
                        (3, vec![true]),
                        (4, float(0.5)),
                        (5, array(3, &[(2, vec![(6, guid(6))])])),
                    ]),
                ]
                .concat(),
            ),
        )
        .encode();
    for (i, fields) in edits.iter().enumerate() {
        if close_target && i == 1 {
            frames.extend(Frame::new(2.5).bunch(target.destroy()).encode());
        }
        frames.extend(
            Frame::new(2.0 + i as f32)
                .bunch(user.update(user.block(object(6, 7), true, &layout(fields))))
                .encode(),
        );
    }
    let mut last = Frame::new(20.0);
    last.bunch(user.update([corpse(true), corpse(true), corpse(false)].concat()));
    if !close_target {
        last.bunch(target.update(usable(vec![(4, float(0.0)), (5, dense(&[]))])));
    }
    frames.extend(last.encode());
    replay(&frames)
}

#[test]
fn resets_rewrites_and_partial_user_writes_survive_without_an_action_claim() {
    use use_events::{Change, End, Kind};
    let edits = [
        reset(1),
        start(2),
        vec![(4, uint(4, 32)), (5, float(4.0)), (7, float(65.5))],
        reset(5),
        start(6),
        vec![(4, uint(7, 32))],
        vec![(2, guid(22)), (7, float(69.0))],
        start(8),
    ];
    let h = use_events::read_bytes(&interaction_bytes(4, &edits))
        .unwrap()
        .value;
    let s = h.summary();
    assert!(h.refused.is_empty(), "{:?}", h.refused);
    assert_eq!(
        (
            s.starts,
            s.clock_rewrites,
            s.resets,
            s.change_only,
            s.incomplete
        ),
        (3, 1, 2, 1, 1)
    );
    assert_eq!(h.holds.len(), 4);
    assert!(matches!(h.holds[0].end, End::ClockReplaced(_)));
    assert_eq!(h.holds[0].binding, h.holds[1].binding);
    assert!(matches!(h.holds[1].end, End::Reset { finish_type: 2, .. }));
    assert_eq!(h.holds[2].end, End::Interrupted);
    assert_eq!(h.holds[3].end, End::Open);
    let users: Vec<_> = h
        .events
        .iter()
        .filter_map(|e| match &e.kind {
            Kind::User(update) => Some(update),
            _ => None,
        })
        .collect();
    assert_eq!(users[0].change, Change::Reset { finish_type: 2 });
    assert_eq!(users[0].current_using_component, Some(0));
    assert_eq!(users[0].character, Some(0));
    assert_eq!(users[0].respawn_number, Some(-1));
    assert_eq!(users[0].net_timestamp, Some(f32::MIN));
    assert_eq!(users[1].use_finish_type, None);
    assert_eq!(users[1].current_using_start_time, Some(2.0));
    assert_eq!(users[6].change, Change::Incomplete);
    assert_eq!(users[6].current_using_component, Some(22));
    assert_eq!(users[6].net_timestamp, Some(69.0));
    assert_eq!(users[6].change_id, None);
    assert_eq!((s.corpse_writes, s.corpse_transitions), (4, 2));
    assert_eq!(
        (s.usability_writes, s.use_time_writes, s.target_writes),
        (1, 1, 1)
    );
    let p = s.progress.get(&h.holds[0].target).unwrap();
    assert_eq!(
        (p.samples, p.positive_samples, p.peak, p.last),
        (2, 1, Some(0.5), Some(0.0))
    );
    let mut arrays = h.events.iter().filter_map(|e| match &e.kind {
        Kind::AuthUsingCharacters { capacity, edits } => Some((*capacity, edits)),
        _ => None,
    });
    let (capacity, auth) = arrays.next().unwrap();
    assert_eq!((capacity, auth.len()), (3, 1));
    assert_eq!(
        (
            auth[0].index,
            auth[0].component_net_guid,
            auth[0].actor_net_guid
        ),
        (2, 6, Some(4))
    );
    assert!(matches!(arrays.next(), Some((0, edits)) if edits.is_empty()));
}

#[test]
fn wrong_owner_and_malformed_resets_cannot_complete_holds() {
    use use_events::{End, Kind};
    let bad_owner = use_events::read_bytes(&interaction_bytes(24, &[start(1), reset(2)]))
        .unwrap()
        .value;
    assert!(bad_owner.holds.is_empty());
    assert_eq!(bad_owner.refused.len(), 2);
    assert!(bad_owner.events.iter().any(|e| matches!(&e.kind,
        Kind::AuthUsingCharacters { edits, .. } if edits.first().is_some_and(|edit| edit.actor_net_guid.is_none()))));
    let mut bad_reset = reset(2);
    bad_reset[5].1 = float(0.0);
    let h = use_events::read_bytes(&interaction_bytes(
        4,
        &[start(1), bad_reset, start(3), reset(5)],
    ))
    .unwrap()
    .value;
    assert_eq!(h.summary().incomplete, 1);
    assert_eq!(h.holds.len(), 2);
    assert!(h.holds.iter().all(|hold| hold.end == End::Interrupted));
}

#[test]
fn target_closure_allows_a_user_reset_but_prevents_reusing_the_binding() {
    use use_events::End;
    let bytes = interaction_replay(4, &[start(1), reset(2)], true);
    let h = use_events::read_bytes(&bytes).unwrap().value;
    assert!(matches!(h.holds[0].end, End::Reset { finish_type: 2, .. }));
    let rewrite = vec![(4, uint(3, 32)), (5, float(4.0)), (7, float(65.5))];
    let bytes = interaction_replay(4, &[start(1), rewrite, reset(4)], true);
    let h = use_events::read_bytes(&bytes).unwrap().value;
    assert_eq!(h.holds.len(), 1);
    assert_eq!(h.holds[0].end, End::Interrupted);
    assert_eq!((h.summary().clock_rewrites, h.summary().resets), (1, 1));
}

fn vector() -> BitBuf {
    let mut point = BitBuf::new();
    point.f64(-1.5).f64(0.0).f64(4.5);
    point
}

fn force_arguments(mask: u64) -> BitBuf {
    let values = [
        uint(411, 32),
        uint(2, 3),
        guid(0),
        vector(),
        guid(301),
        float(0.75),
        guid(2),
        float(12.5),
        uint(3, 32),
        guid(74),
    ];
    let args: Members = values
        .into_iter()
        .enumerate()
        .filter_map(|(i, bits)| (mask & (1 << i) != 0).then_some((i as u32, bits)))
        .collect();
    layout(&args)
}

fn prediction() -> BitBuf {
    array(
        3,
        &[
            (
                0,
                vec![
                    (3, guid(11)),
                    (4, guid(17000)),
                    (5, float(0.25)),
                    (6, guid(2)),
                    (7, float(10.0)),
                    (8, uint(u32::MAX.into(), 32)),
                    (9, guid(0)),
                ],
            ),
            (2, vec![(7, float(12.25))]),
        ],
    )
}

fn physics_bytes(masks: &[u64], predicted: BitBuf, owner: u32) -> Vec<u8> {
    physics_for_build(BUILD, masks, predicted, owner)
}

fn physics_for_build(build: Build, masks: &[u64], predicted: BitBuf, owner: u32) -> Vec<u8> {
    let velocity = if build == Build::V1106 { 16 } else { 17 };
    let params = Group::new(2, format!("{MANAGER}:{APPLY}"), 11)
        .field(0, "HandleNumber", 3336285386)
        .field(1, "ModuleType", 3263282135)
        .field(2, "Source", 1966913909)
        .field(3, "SourceLocation", 2621006269)
        .field(4, "Module", 739992589)
        .field(5, "Duration", 1815021954)
        .field(6, "Character", 1346692128)
        .field(7, "NetTimestamp", 259706372)
        .field(8, "RespawnNumber", 3960441757)
        .field(9, "ContextActor", 2032464971);
    let mut schema = Snapshot {
        guids: vec![
            Guid::new(6, owner, "ForceModuleManager"),
            Guid::new(7, 0, MANAGER),
            Guid::new(8, 2, "FiniteSpeedMovement"),
            Guid::new(9, 0, FINITE),
            Guid::new(10, 2, "SplineMovement"),
            Guid::new(11, 0, SPLINE),
        ],
        groups: vec![
            Group::cache(1, MANAGER, 5).field(1, APPLY, 2950689375),
            params,
            Group::new(3, MANAGER, 12)
                .field(2, "AuthActivePredictedForceModules", 888626701)
                .field(3, "Source", 2427081626)
                .field(4, "ModuleType", 2309649446)
                .field(5, "ModuleDuration", 154958707)
                .field(6, "Character", 3957230133)
                .field(7, "NetTimestamp", 315767848)
                .field(8, "RespawnNumber", 3044239005)
                .field(9, "ContextActor", 2789513857),
            Group::new(4, FINITE, 13)
                .field(4, "RequestedIgnoreActors", 1063739204)
                .field(5, "RequestedIgnoreActors", 3344674359)
                .field(7, "NumCollisions", 4158096383)
                .field(8, "ProjectileGravityScale", 1122087800)
                .field(9, "ServerMovementTime", 2398370068)
                .field(10, "ServerTeleportTime", 536291782),
            Group::new(5, HAWK, velocity + 3).field(velocity, "PostControlVelocity", 3686770549),
            Group::new(6, SPLINE, 11)
                .field(5, "SpeedAlongSpline", 785397847)
                .field(8, "ServerMovementTime", 2398370068),
        ],
    };
    schema.guids.extend(archetype(3, HAWK));
    let actor = Actor::new(build, 2, 2);
    let ignore = array(6, &[(1, vec![(5, guid(0))]), (5, vec![(5, guid(13000))])]);
    let applications: Members = masks
        .iter()
        .map(|&mask| (1, force_arguments(mask)))
        .collect();
    let mut blocks = actor.block(object(6, 7), true, &layout(&[(2, predicted)]));
    if !masks.is_empty() {
        blocks.extend(actor.block(object(6, 7), false, &calls(5, &applications)));
    }
    blocks.extend(actor.properties(&[(velocity, vector())]));
    blocks.extend(actor.block(
        object(8, 9),
        true,
        &layout(&[
            (4, ignore),
            (7, uint(5, 32)),
            (8, float(0.5)),
            (9, float(42.0)),
            (10, float(48.0)),
        ]),
    ));
    blocks.extend(actor.block(
        object(10, 11),
        true,
        &layout(&[(5, float(320.0)), (8, float(11.0))]),
    ));
    let mut frames = Frame::new(1.0)
        .schema(&schema)
        .bunch(actor.open(spawn(5), &blocks))
        .encode();
    let clear = actor.block(object(6, 7), true, &layout(&[(2, dense(&[]))]));
    frames.extend(Frame::new(2.0).bunch(actor.update(clear)).encode());
    let mut file = Replay::stored(build);
    file.data(0, 2000, &frames);
    file.finish()
}

#[test]
fn force_masks_are_scoped_to_the_replay_build() {
    // ContextActor without Duration is unmeasured on 11.06.
    let bytes = physics_for_build(Build::V1106, &[991, 511], dense(&[]), 2);
    let h = physics::read_bytes(&bytes).unwrap().value;
    let accepted: Vec<_> = h
        .events
        .iter()
        .filter_map(|event| match &event.kind {
            physics::Kind::NetMulticastApplyForceModule(v) => Some(v.transmitted),
            _ => None,
        })
        .collect();
    assert_eq!(accepted, [511]);
    assert_eq!(h.summary().velocity_writes, 1);
}

#[test]
fn only_measured_application_masks_survive_in_physical_order() {
    use physics::{Kind, Receiver};
    let masks = [475, 479, 507, 511, 991, 1023];
    let bytes = physics_bytes(&[475, 479, 507, 511, 987, 991, 1023], prediction(), 2);
    let h = physics::read_bytes(&bytes).unwrap().value;
    assert_eq!(h.refused.len(), 1, "{h:?}");
    assert!(
        h.events
            .windows(2)
            .all(|e| e[0].position.precedes(e[1].position))
    );
    let applications: Vec<_> = h
        .events
        .iter()
        .filter_map(|e| match &e.kind {
            Kind::NetMulticastApplyForceModule(call) => Some(call),
            _ => None,
        })
        .collect();
    assert_eq!(applications.len(), masks.len());
    for (call, mask) in applications.into_iter().zip(masks) {
        assert_eq!(call.transmitted, mask);
        assert_eq!((call.handle_number, call.module_type), (411, 2));
        assert_eq!(call.source, (mask & 4 != 0).then_some(0));
        assert_eq!(call.source_location, [-1.5, 0.0, 4.5]);
        assert_eq!(call.module, 301);
        assert_eq!(call.duration, (mask & 32 != 0).then_some(0.75));
        assert_eq!(
            (call.character, call.net_timestamp, call.respawn_number),
            (2, 12.5, 3)
        );
        assert_eq!(call.context_actor, (mask & 512 != 0).then_some(74));
    }
    assert_eq!(h.events[0].receiver, Receiver::ForceModuleManager);
    let Kind::AuthActivePredictedForceModules { capacity, edits } = &h.events[0].kind else {
        panic!("prediction must precede calls");
    };
    assert_eq!((*capacity, edits.len()), (3, 2));
    let p = edits[0];
    assert_eq!(
        (p.source, p.module_type, p.module_duration),
        (Some(11), Some(17000), Some(0.25))
    );
    assert_eq!(
        (
            p.character,
            p.net_timestamp,
            p.respawn_number,
            p.context_actor
        ),
        (Some(2), Some(10.0), Some(-1), Some(0))
    );
    assert_eq!(
        (edits[1].index, edits[1].net_timestamp, edits[1].source),
        (2, Some(12.25), None)
    );
    let s = h.summary();
    assert_eq!(
        (s.prediction_writes, s.prediction_edits, s.prediction_clears),
        (2, 2, 1)
    );
    assert_eq!((s.applications, s.collision_counter_writes), (6, 1));
    assert_eq!(s.applications_by_type[&2], 6);
    assert_eq!(
        (
            s.movement_time_writes,
            s.teleport_time_writes,
            s.spline_speed_writes
        ),
        (2, 1, 1)
    );
    assert_eq!(
        (s.velocity_writes, s.gravity_scale_writes, s.ignore_edits),
        (1, 1, 2)
    );
    assert!(matches!(
        h.events[7].kind,
        Kind::PostControlVelocity([-1.5, 0.0, 4.5])
    ));
    assert!(
        matches!(&h.events[8].kind, Kind::RequestedIgnoreActors {capacity:6,edits}
        if edits[0].index == 1 && edits[0].actor_net_guid == 0 && edits[1].index == 5 && edits[1].actor_net_guid == 13000)
    );
    assert_eq!(h.events[9].kind, Kind::NumCollisions(5));
    assert_eq!(h.events[10].kind, Kind::ProjectileGravityScale(0.5));
    assert_eq!(h.events[11].kind, Kind::ServerMovementTime(42.0));
    assert_eq!(h.events[12].kind, Kind::ServerTeleportTime(48.0));
    assert_eq!(h.events[13].kind, Kind::SpeedAlongSpline(320.0));
    assert_eq!(h.events[14].receiver, Receiver::Spline);
}

#[test]
fn malformed_prediction_and_bad_manager_binding_are_local_refusals() {
    let mut broken = prediction();
    broken.push(false);
    let h = physics::read_bytes(&physics_bytes(&[511], broken, 2))
        .unwrap()
        .value;
    let s = h.summary();
    assert_eq!(h.refused.len(), 1);
    assert_eq!(
        (s.prediction_edits, s.prediction_clears, s.applications),
        (0, 1, 1)
    );
    let h = physics::read_bytes(&physics_bytes(&[511], prediction(), 24))
        .unwrap()
        .value;
    assert_eq!(h.summary().prediction_writes, 0);
    assert_eq!(h.summary().applications, 0);
    assert_eq!(h.summary().collision_counter_writes, 1);
}

#[test]
fn native_files_bytes_and_a_shared_visitor_produce_identical_histories() {
    let dir = vrf_testkit::TestDir::temp();
    let path = dir.join("synthetic.vrf");
    for data in [
        world_bytes(STATE, 142, dense(&[])),
        interaction_bytes(4, &[start(1), reset(2)]),
        physics_bytes(&[475, 1023], prediction(), 2),
    ] {
        let mut world = world::Builder::new();
        let mut uses = use_events::Builder::new();
        let mut forces = physics::Builder::new();
        let options = forces
            .requirements()
            .with_routes(forces.requirements().routes().union(Routes::GAMEPLAY));
        let summary = ReplayReader::new(options)
            .read(&data, &mut |e: ReplayEvent<'_>| {
                world.observe(&e)?;
                uses.observe(&e)?;
                forces.observe(&e)
            })
            .unwrap();
        let w = world.finish(&summary).unwrap();
        let u = uses.finish(&summary).unwrap();
        let p = forces.finish(&summary).unwrap();
        std::fs::write(&path, &data).unwrap();
        assert_eq!(w, world::read_bytes(&data).unwrap().value);
        assert_eq!(u, use_events::read_bytes(&data).unwrap().value);
        assert_eq!(p, physics::read_bytes(&data).unwrap().value);
        assert_eq!(w, world::read_path(&path).unwrap().value);
        assert_eq!(u, use_events::read_path(&path).unwrap().value);
        assert_eq!(p, physics::read_path(&path).unwrap().value);
        assert!(
            !vrf_game::read(&data)
                .unwrap()
                .summary
                .wire_counts
                .unwrap()
                .routes
                .contains(Route::DeclaredRpc)
        );
    }
}

#[test]
fn incomplete_visitor_and_missing_grouped_calls_are_errors() {
    let data = physics_bytes(&[511], prediction(), 2);
    let mut p = physics::Builder::new();
    assert!(ReplayReader::default().read(&data, &mut p).is_err());
    let summary = support::summary(Routes::NONE);
    assert_eq!(p.finish(&summary), Err(physics::Error::MissingWire));
    let mut w = world::Builder::new();
    assert_eq!(
        w.visit(ReplayEvent::Records(ReplayRecords::default())),
        Err(world::Error::Incomplete)
    );
    assert_eq!(
        w.visit(ReplayEvent::Metadata(&summary.metadata)),
        Err(world::Error::Incomplete)
    );
    let mut u = use_events::Builder::new();
    u.visit(ReplayEvent::Metadata(&summary.metadata)).unwrap();
    let row = support::open(2, STATE);
    let rows = ReplayRecords {
        actors: &[row],
        ..Default::default()
    };
    u.visit(ReplayEvent::Records(rows)).unwrap();
    assert_eq!(
        u.visit(ReplayEvent::Records(rows)),
        Err(use_events::Error::Incomplete)
    );
    assert_eq!(u.finish(&summary), Err(use_events::Error::Incomplete));
    let mut p = physics::Builder::new();
    let mut s = ReplayReader::new(p.requirements())
        .read(&data, &mut p)
        .unwrap();
    s.wire_counts
        .as_mut()
        .unwrap()
        .get_mut(Route::DeclaredRpc)
        .observed += 1;
    assert_eq!(p.finish(&s), Err(physics::Error::Incomplete));
}

#[test]
fn nonfinite_wire_values_and_stale_placements_are_refused_without_clock_substitution() {
    let registry = support::schema(&Snapshot {
        guids: vec![
            Guid::new(3, 0, "PersistentLevel"),
            Guid::new(5, 3, "AresWorldSettings"),
        ],
        groups: vec![Group::new(1, SETTINGS, 20).field(17, "TimeDilation", 2589039588)],
    });
    let mut summary = support::summary(Routes::NONE);
    let mut w = world::Builder::new();
    w.visit(ReplayEvent::Metadata(&summary.metadata)).unwrap();
    let mut settings = support::open(5, SETTINGS);
    settings.class_path = None;
    let mut field = support::field(5, SETTINGS, 17, "TimeDilation", 2589039588);
    field.bit_count = 32;
    for (j, value) in [f32::NAN, f32::INFINITY, 0.25, 1.0].into_iter().enumerate() {
        field.packet_id = j as u32;
        field.raw_bits = Some(value.to_le_bytes().to_vec().into());
        settings.packet_id = j as u32;
        if j == 2 {
            settings.event = "close";
        }
        let rows = ReplayRecords {
            fields: std::slice::from_ref(&field),
            actors: if j == 0 || j == 2 {
                std::slice::from_ref(&settings)
            } else {
                &[]
            },
            schema: registry.packet_schema(),
            ..Default::default()
        };
        w.visit(ReplayEvent::Records(rows)).unwrap();
        support::count(&mut summary, rows.fields, rows.actors, &[]);
    }
    let h = w.finish(&summary).unwrap();
    assert_eq!((h.events.len(), h.refused.len()), (1, 3));
    assert_eq!(h.events[0].kind, world::Kind::TimeDilation(0.25));
    assert_eq!(h.summary().world_time_seconds.first, None);
}

#[test]
fn checkpoints_never_supply_a_missing_main_stream_write() {
    let schema = Snapshot {
        guids: vec![Guid::new(5, 0, SETTINGS)],
        groups: vec![Group::new(1, SETTINGS, 20).field(15, "WorldGravityZ", 1726438979)],
    };
    let actor = Actor::new(BUILD, 2, 5);
    let frame = Frame::new(0.5)
        .bunch(actor.open(None, &actor.properties(&[(15, float(-500.0))])))
        .encode();
    let mut file = Replay::stored(BUILD);
    file.checkpoint(0, 500, &schema.encode(&frame));
    let mut world = world::Builder::new();
    let mut uses = use_events::Builder::new();
    let mut forces = physics::Builder::new();
    let mut saved = 0;
    let options = forces
        .requirements()
        .with_checkpoints(CheckpointMode::Include);
    let summary = ReplayReader::new(options)
        .read(&file.finish(), &mut |e: ReplayEvent<'_>| {
            if let ReplayEvent::Checkpoint(vrf_engine::CheckpointEvent::Records {
                records, ..
            }) = &e
            {
                saved += records.fields.len();
            }
            world.observe(&e)?;
            uses.observe(&e)?;
            forces.observe(&e)
        })
        .unwrap();
    assert_eq!(saved, 1);
    assert_eq!(world.finish(&summary).unwrap(), world::History::default());
    assert_eq!(
        uses.finish(&summary).unwrap(),
        use_events::History::default()
    );
    assert_eq!(
        forces.finish(&summary).unwrap(),
        physics::History::default()
    );
}

#[test]
fn a_reopened_placed_channel_expires_when_reused_by_another_actor() {
    let registry = support::schema(&Snapshot {
        guids: vec![Guid::new(5, 0, SETTINGS)],
        groups: vec![Group::new(1, SETTINGS, 20).field(15, "WorldGravityZ", 1726438979)],
    });
    let mut summary = support::summary(Routes::NONE);
    let mut builder = world::Builder::new();
    builder
        .visit(ReplayEvent::Metadata(&summary.metadata))
        .unwrap();
    let mut settings = support::open(5, SETTINGS);
    settings.class_path = None;
    let mut close = settings.clone();
    close.event = "dormant";
    let mut replacement = support::open(6, STATE);
    replacement.channel_index = 5;
    let mut gravity = support::field(5, SETTINGS, 15, "WorldGravityZ", 1726438979);
    gravity.bit_count = 32;
    gravity.raw_bits = Some((-980f32).to_le_bytes().to_vec().into());
    let boundaries = [
        vec![settings.clone()],
        vec![close, settings],
        vec![],
        vec![replacement],
        vec![],
    ];
    for (i, mut actors) in boundaries.into_iter().enumerate() {
        gravity.packet_id = i as u32;
        for actor in &mut actors {
            actor.packet_id = i as u32;
        }
        let rows = ReplayRecords {
            fields: if i == 3 {
                &[]
            } else {
                std::slice::from_ref(&gravity)
            },
            actors: &actors,
            schema: registry.packet_schema(),
            ..Default::default()
        };
        builder.observe(&ReplayEvent::Records(rows)).unwrap();
        support::count(&mut summary, rows.fields, rows.actors, &[]);
    }
    let h = builder.finish(&summary).unwrap();
    assert_eq!(h.events.len(), 3);
    assert_eq!(h.refused.len(), 1);
    assert_eq!(h.refused[0].source.packet_id, 4);
}

pub(super) fn timeline_replays() -> [Vec<u8>; 3] {
    [
        world_bytes(STATE, 142, dense(&[])),
        interaction_bytes(4, &[start(1), reset(2)]),
        physics_bytes(&[475, 511], prediction(), 2),
    ]
}
