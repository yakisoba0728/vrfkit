#![forbid(unsafe_code)]

use super::*;
use crate::{Options, actors::Classes};
use vrf_data::{BuildId, Scope};
use vrf_engine::ReplayReader;
use vrf_game::classes::Agent;
use vrf_testkit::{
    BitBuf, BitWrite, Build, Replay,
    actor::{Actor, Spawn, Target},
    effects::pair,
    frame::Frame,
    movement::{self, Move, Update},
    replication::{calls, dense, float, guid, layout, uint},
    schema::{Group, Guid, Name, Snapshot},
};

fn play(directions: &[f64], body: u32) -> BitBuf {
    let mut source = BitBuf::new();
    Name::text("DedicatedServerWorldSourceID").write_bits(&mut source);
    let vector = |x| {
        let mut bits = BitBuf::new();
        bits.f64(x).f64(0.).f64(0.);
        bits
    };
    let vectors = directions
        .iter()
        .enumerate()
        .map(|(i, &x)| pair(10, 3 + i as u32, &vector(x)))
        .collect::<Vec<_>>();
    layout(&[
        (0, guid(501)),
        (1, uint(123, 64)),
        (2, source),
        (3, vec![false]),
        (4, vec![true]),
        (5, guid(0)),
        (
            6,
            dense(&[
                pair(6, 1, &float(directions.len() as f32)),
                pair(6, 2, &float(-43.)),
            ]),
        ),
        (10, dense(&vectors)),
        (
            14,
            dense(&[
                pair(14, 5, &guid(70)),
                pair(14, 6, &guid(12)),
                pair(14, 7, &guid(body)),
            ]),
        ),
        (26, vector(25.)),
        (27, vec![false; 3]),
        (28, uint(3, 3)),
        (29, float(2.)),
    ])
}

fn fixture() -> Vec<u8> {
    let build = Build::V1311;
    let class = "/Script/ShooterGame.ReplayEffectComponent";
    let plan = Route::LocationPlay.admission(BuildId::for_version("13.11").unwrap(), Scope::Main);
    let mut cache = Group::cache(10, class, 3);
    let mut args = Group::new(
        11,
        format!("{class}:ReplayPlayContinuousEffectAtLocation"),
        31,
    );
    for key in plan.required.iter().chain(plan.watch) {
        if key.group.matches(&cache.path) {
            cache = cache.field(key.handle, key.name, key.crc);
        } else {
            assert!(key.group.matches(&args.path));
            args = args.field(key.handle, key.name, key.crc);
        }
    }
    let tags = Group::new(12, "NetworkGameplayTagNodeIndex", 8)
        .field(1, "FiringState.NumProjectiles", 0)
        .field(2, "FiringState.RandomSeed", 0)
        .field(3, "FiringState.AttackVector.1", 0)
        .field(4, "FiringState.AttackVector.2", 0)
        .field(5, "FiringState.FiringState", 0)
        .field(6, "FiringState.FiringPlayerState", 0)
        .field(7, "FXC.EffectContext", 0);
    let mut frame = Frame::new(2.);
    let mut groups = movement::schema(7, 3).groups;
    groups.extend(movement::player_schema(9, 5).groups);
    groups.extend([cache, args, tags]);
    let mut guids = vec![
        Guid::new(68, 4, "ReplayEffect"),
        Guid::new(70, 72, "FiringState"),
        Guid::new(501, 503, "Test_C"),
        Guid::new(503, 0, "/Game/Test"),
    ];
    for (id, class) in [
        (3, movement::CONTROLLER),
        (5, movement::PLAYER_STATE),
        (7, Agent::Phoenix.character_class()),
        (
            9,
            "/Game/Equippables/Guns/Rifles/AK/AssaultRifle_AK.AssaultRifle_AK_C",
        ),
    ] {
        let (package, name) = class.rsplit_once('.').unwrap();
        guids.push(Guid::new(id + 100, 0, package));
        guids.push(Guid::new(id, id + 100, format!("Default__{name}")));
    }
    frame.schema(&Snapshot { groups, guids });
    let controller = Actor::new(build, 2, 4);
    let update = Update::new(54, [Move::new(2000, [1., 2., 3.], 0)]);
    frame.bunch(movement::opening(
        controller,
        3,
        movement::rpc(1, &[(0, update)], None),
    ));
    let player = Actor::new(build, 4, 12);
    let mut subject = BitBuf::new();
    subject.fstring(&[8, 4, 4, 4, 12].map(|n| "a".repeat(n)).join("-"));
    frame.bunch(player.open(
        Some(Spawn {
            archetype: 5,
            ..Spawn::default()
        }),
        &player.properties(&[(23, subject), (198, guid(54))]),
    ));
    for (channel, id, archetype) in [(6, 54, 7), (8, 72, 9)] {
        frame.bunch(Actor::new(build, channel, id).open(
            Some(Spawn {
                archetype,
                ..Spawn::default()
            }),
            &[],
        ));
    }
    for args in [
        play(&[1.], 54),
        play(&[1., -1.], 54),
        play(&[1.], 76),
        play(&[1.5], 54),
    ] {
        let block = controller.block(Target::Stable(68), false, &calls(3, &[(0, args)]));
        frame.bunch(controller.update(block));
    }
    let mut replay = Replay::new(build);
    replay.data(0, 2000, &frame.encode());
    replay.finish()
}

#[test]
fn timeline_retains_projectile_allocations_and_counts_rejected_shots() {
    let bytes = fixture();
    let builder = firing::Builder::recording_refusals();
    let history = ReplayReader::new(builder.requirements())
        .project(&bytes, builder)
        .unwrap()
        .value;
    assert_eq!(history.plays.observed, 4);
    assert_eq!(history.refusals().len(), 2, "{:?}", history.refusals());
    assert_eq!(history.projectiles(), 3);
    let addresses = history
        .shots()
        .iter()
        .map(|s| s.vectors.as_ptr())
        .collect::<Vec<_>>();
    let roster = vrf_game::read(&bytes).unwrap().value.roster;
    let players = Players::resolve(
        &roster,
        &scores::History::default(),
        &Classes::default(),
        &mut Default::default(),
    )
    .unwrap();
    let mut timeline = Timeline::default();
    timeline.shots(&players, history);
    assert_eq!(timeline.events.len(), 2);
    assert_eq!(timeline.diagnostics["unresolvedShooter"], 1);
    assert_eq!(timeline.diagnostics["unmeasuredLocationProfile"], 1);
    assert_eq!(timeline.diagnostics["projectiles"], 3);
    for (i, event) in timeline.events.iter().enumerate() {
        let Activity::Shot(shot) = &event.action else {
            panic!()
        };
        assert_eq!(shot.vectors.as_ptr(), addresses[i]);
        assert_eq!(&*shot.vectors, &[[1., 0., 0.], [-1., 0., 0.]][..=i]);
    }
    let native = Options::default().read(&bytes).unwrap().value;
    assert_eq!(native.diagnostics()["projectiles"], 3);
    #[cfg(feature = "browser")]
    {
        let browser =
            crate::browser::convert(&mut std::io::Cursor::new(&bytes), |_, _, _| Ok(())).unwrap();
        assert_eq!(
            serde_json::to_vec(&native).unwrap(),
            serde_json::to_vec(&browser).unwrap()
        );
    }
}
