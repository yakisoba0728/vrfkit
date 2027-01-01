#![forbid(unsafe_code)]

use super::support::{PLAYER, subject};
use vrf_engine::{ReplayEvent, ReplayReader, Route, Routes, Verdict};
use vrf_game::{
    classes::Agent,
    footsteps::{self, Error, FootstepKind::*, FootstepObserver},
};
use vrf_testkit::{
    BitBuf, BitWrite, Build, Replay,
    actor::{Actor, Spawn, Target},
    frame::Frame,
    replication::{calls, dense, float, guid, layout},
    schema::{Group, Guid, Snapshot},
};

const BUILD: Build = Build::V1311;
const COMPONENT: &str = "/Script/ShooterGame.LocationalEffectManagerComponent";
const METHOD: &str = "ClientPlayOneShotEffectAtLocation";

fn schema() -> Snapshot {
    let params = Group::new(2, format!("{COMPONENT}:{METHOD}"), 26)
        .field(0, "EffectContainer", 2_464_220_081)
        .field(1, "WaitOnReplicationActor", 320_507_500)
        .field(2, "FloatValues", 1_776_347_100)
        .field(3, "58", 2_145_146_086)
        .field(4, "Float", 3_654_548_506)
        .field(10, "ObjectValues", 2_603_685_570)
        .field(11, "58", 1_012_937_640)
        .field(12, "100", 2_873_024_973)
        .field(22, "248", 598_402_184)
        .field(23, "249", 2_526_428_638)
        .field(24, "StartMovementTime", 2_613_419_017);
    Snapshot {
        groups: vec![
            Group::cache(1, COMPONENT, 11).field(2, METHOD, 4_095_028_357),
            params,
            Group::new(3, "NetworkGameplayTagNodeIndex", 160)
                .field(141, "FXC.Material", 0)
                .field(143, "FXC.Intensity", 0)
                .field(145, "FXC.EffectContext", 0),
            Group::new(4, PLAYER, 200)
                .field(23, "Subject", 739_601_100)
                .field(198, "SpawnedCharacter", 1_413_303_948)
                .field(199, "PossessedCharacter", 338_293_695),
            Group::new(5, Agent::Hunter.character_class(), 15).field(
                14,
                "PlayerState",
                3_964_024_390,
            ),
        ],
        guids: vec![
            Guid::new(3, 0, PLAYER),
            Guid::new(4, 2, "LocationalEffectManager"),
            Guid::new(5, 0, Agent::Hunter.character_class()),
            Guid::new(7, 0, "/Game/Effects/FXC_Footstep"),
            Guid::new(9, 7, "FXC_Footstep_C"),
            Guid::new(11, 0, "/Game/Effects/FXC_JumpLaunch.FXC_JumpLaunch_C"),
            Guid::new(13, 0, "/Game/Effects/FXC_JumpLand.FXC_JumpLand_C"),
            Guid::new(15, 0, "/Game/Other.FXC_Footstep_C_Copy"),
            Guid::new(17, 0, "/Game/Other.fxc_footstep_C"),
            Guid::new(19, 99, "FXC_Footstep_C"),
        ],
    }
}

fn effect(id: u32, body: u32) -> BitBuf {
    let mut point = BitBuf::new();
    point.f64(-1.).f64(2.).f64(3.);
    let mut axes = BitBuf::new();
    axes.rotator([None, Some(16384), None], 16);
    layout(&[
        (0, guid(id)),
        (1, guid(0)),
        (
            2,
            dense(&[
                vec![(3, guid(143)), (4, float(0.75))],
                vec![(3, guid(141)), (4, float(5.))],
                vec![(3, guid(141)), (4, float(6.))],
            ]),
        ),
        (10, dense(&[vec![(11, guid(145)), (12, guid(body))]])),
        (22, point),
        (23, axes),
        (24, float(12.5)),
    ])
}

fn block(entries: &[(u32, u32)]) -> BitBuf {
    let params: Vec<_> = entries
        .iter()
        .map(|&(id, body)| (2, effect(id, body)))
        .collect();
    Actor::new(BUILD, 6, 2).block(Target::Stable(4), false, &calls(11, &params))
}

fn replay(schema: &Snapshot, blocks: BitBuf) -> Vec<u8> {
    let agent = Actor::new(BUILD, 7, 20);
    let state = Actor::new(BUILD, 6, 2);
    let spawn = |archetype| {
        Some(Spawn {
            archetype,
            ..Spawn::default()
        })
    };
    let frame = Frame::new(1.5)
        .schema(schema)
        .bunch(agent.open(spawn(5), &agent.properties(&[(14, guid(2))])))
        .bunch(state.open(spawn(3), &blocks))
        .encode();
    let mut file = Replay::new(BUILD);
    file.data(0, 1500, &frame);
    file.finish()
}

#[test]
fn rpc_order_and_event_time_identity() {
    let state = Actor::new(BUILD, 6, 2);
    let account = subject(2, 'a');
    let mut text = BitBuf::new();
    text.fstring(account.value_str().unwrap());
    let fields = state.properties(&[(23, text), (198, guid(22)), (199, guid(24))]);
    let bytes = replay(
        &schema(),
        [
            block(&[(11, 24), (13, 20)]),
            fields,
            block(&[(9, 24), (11, 22), (13, 20)]),
        ]
        .concat(),
    );
    let result = footsteps::read(&bytes).unwrap();
    assert_eq!(result.summary.block_verdict(), Verdict::Passed);
    let history = result.value;
    let counts = history.counts();
    assert_eq!(
        (counts.footsteps, counts.jump_launches, counts.jump_lands),
        (1, 2, 2)
    );
    let events = &history.events;
    assert_eq!(
        events.iter().map(|e| e.kind).collect::<Vec<_>>(),
        [JumpLaunch, JumpLand, Footstep, JumpLaunch, JumpLand]
    );
    assert_eq!(events[0].character_net_guid, Some(24));
    assert_eq!(events[0].player_state_net_guid, None);
    assert_eq!(events[0].player_slot, None);
    assert_eq!(events[1].player_state_net_guid, Some(2));
    assert_eq!(events[1].subject, None);
    for event in &events[2..] {
        assert_eq!(event.subject.as_deref(), account.value_str());
        assert_eq!(event.player_slot, Some(1));
        assert_eq!(event.player_state_net_guid, Some(2));
    }
    let step = &events[2];
    assert_eq!(
        (step.time_ms, step.packet_index, step.channel_index),
        (1500, 1, 6)
    );
    assert_eq!((step.actor_net_guid, step.object_net_guid), (2, 4));
    assert_eq!(step.character_net_guid, Some(24));
    assert_eq!(step.location, Some([-1., 2., 3.]));
    assert_eq!(step.rotation, Some([0., 90., 0.]));
    assert_eq!(step.surface, Some(5.));
    assert_eq!(step.intensity, Some(0.75));
    assert_eq!(step.start_movement_time, Some(12.5));
    assert_eq!(
        step.effect_container.as_deref(),
        Some("/Game/Effects/FXC_Footstep.FXC_Footstep_C")
    );
    for output in [history.to_redacted_json(), format!("{history:?}")] {
        assert!(!output.contains(account.value_str().unwrap()));
        assert!(!output.contains("/Game/"));
    }
}

#[test]
fn unrelated_unresolved_and_refused_calls_are_ignored() {
    let entries = [(15, 20), (17, 20), (19, 20), (21, 20), (9, 20)];
    let mut declarations = schema();
    let result = footsteps::read(&replay(&declarations, block(&entries))).unwrap();
    assert_eq!(result.value.events.len(), 1);
    declarations.groups[1].fields.get_mut(&24).unwrap().checksum ^= 1;
    let result = footsteps::read(&replay(&declarations, block(&entries))).unwrap();
    assert!(result.value.events.is_empty());
    assert_eq!(
        result
            .summary
            .wire_counts
            .unwrap()
            .get(Route::DeclaredRpc)
            .declaration_refusals,
        5
    );
}

#[test]
fn missing_tags_stay_unknown_and_redaction_omits_untrusted_strings() {
    let mut declarations = schema();
    declarations.groups[2].fields.clear();
    let mut history = footsteps::read(&replay(&declarations, block(&[(13, 20)])))
        .unwrap()
        .value;
    let event = &mut history.events[0];
    assert_eq!(
        (event.character_net_guid, event.surface, event.intensity),
        (None, None, None)
    );
    assert_eq!(event.player_state_net_guid, None);
    event.subject = Some("private".into());
    event.effect_container = Some("private".into());
    event.intensity = Some(f32::NAN);
    event.rotation = Some([f64::INFINITY; 3]);
    let json = history.to_redacted_json();
    assert!(!json.contains("private"));
    assert!(json.contains(r#""kind":"JumpLand""#));
    assert!(json.contains(r#""rotation":null,"surface":null,"intensity":null"#));
}

#[test]
fn composable_capture_requires_a_complete_traversal_and_stays_opt_in() {
    let bytes = replay(&schema(), block(&[(9, 20)]));
    let mut observer = FootstepObserver::new();
    let options = observer
        .requirements()
        .with_routes(observer.requirements().routes().union(Routes::GAMEPLAY));
    let summary = ReplayReader::new(options)
        .read(&bytes, &mut |event: ReplayEvent<'_>| {
            observer.observe(&event)
        })
        .unwrap();
    assert_eq!(
        observer.finish(&summary).unwrap(),
        footsteps::read(&bytes).unwrap().value
    );
    let game = vrf_game::read(&bytes).unwrap();
    assert!(
        !game
            .summary
            .wire_counts
            .unwrap()
            .routes
            .contains(Route::DeclaredRpc)
    );
    assert_eq!(
        vrf_game::stream(&bytes, &mut |_| Err(())).unwrap().emitted,
        0
    );
    let mut observer = FootstepObserver::new();
    observer
        .observe(&ReplayEvent::Metadata(&summary.metadata))
        .unwrap();
    assert_eq!(observer.finish(&summary), Err(Error::Incomplete));
    let mut observer = FootstepObserver::new();
    observer
        .observe(&ReplayEvent::Metadata(&summary.metadata))
        .unwrap();
    assert_eq!(
        observer.observe(&ReplayEvent::Records(Default::default())),
        Err(Error::MissingWire)
    );
    assert_eq!(observer.finish(&summary), Err(Error::MissingWire));
}

#[test]
fn latest_nonzero_claim_wins_and_slots_follow_state_order() {
    let first = Actor::new(BUILD, 8, 8);
    let next = Actor::new(BUILD, 6, 2);
    let spawn = Some(Spawn {
        archetype: 3,
        ..Spawn::default()
    });
    let claims = |actor: Actor, digit| {
        let mut raw = BitBuf::new();
        raw.fstring(subject(actor.guid, digit).value_str().unwrap());
        actor.properties(&[(23, raw), (199, guid(24))])
    };
    let calls = [
        block(&[(9, 24)]),
        claims(next, 'b'),
        next.properties(&[(199, guid(0))]),
        block(&[(9, 24)]),
    ]
    .concat();
    let frame = Frame::new(2.)
        .schema(&schema())
        .bunch(first.open(spawn, &claims(first, 'a')))
        .bunch(next.open(spawn, &calls))
        .encode();
    let mut file = Replay::new(BUILD);
    file.data(0, 2000, &frame);
    let history = footsteps::read(&file.finish()).unwrap().value;
    let [a, b] = history.events.as_slice() else {
        panic!("expected two distinct claims");
    };
    assert_eq!((a.player_state_net_guid, a.player_slot), (Some(8), Some(2)));
    assert_eq!((b.player_state_net_guid, b.player_slot), (Some(2), Some(1)));
    assert_eq!(a.subject.as_deref(), subject(8, 'a').value_str());
    assert_eq!(b.subject.as_deref(), subject(2, 'b').value_str());
}
