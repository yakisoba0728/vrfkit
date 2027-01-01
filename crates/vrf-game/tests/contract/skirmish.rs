#![forbid(unsafe_code)]

use super::{PHASE, support::*};
use vrf_game::{MatchError, Team};
use vrf_testkit::{
    BitBuf, Build, Replay,
    actor::Actor,
    event::EventKind::RoundStarted,
    frame::Frame,
    replication::{array, dense, guid, layout, uint},
    schema::{Group, Guid, Name, Snapshot},
};

const STATE: &str = "/Game/GameModes/Skirmish/SkirmishGameState.SkirmishGameState_C";
const PLAYER: &str = "/Game/GameModes/Skirmish/SkirmishPlayerState.SkirmishPlayerState_C";
const RPC: &str = "/Game/GameModes/Skirmish/SkirmishGameState.SkirmishGameState_C_ClassNetCache";

fn result(team_crc: u32, removed: u32) -> Vec<u8> {
    let mut group = Group::new(3, STATE, 97);
    for (handle, name, crc) in [
        (81, "RoundResults", 1_690_573_007),
        (82, "WinningTeamMode", 3_386_225_255),
        (83, "WinningTeam", 1_483_079_871),
        (84, "WinningTeamRole", 1_956_960_439),
        (85, "TeamResults", 2_407_415_955),
        (86, "TeamName", team_crc),
        (87, "TeamNumber", 2_649_477_442),
        (88, "TeamRole", 2_303_278_884),
        (89, "TeamOutcome", 188_413_519),
        (91, "RoundResult", 933_158_172),
        (92, "EliminatedTeams", 2_026_293_610),
        (93, "EliminatedTeams", 2_200_299_280),
    ] {
        group = group.field(handle, name, crc);
    }
    let schema = Snapshot {
        guids: vec![
            Guid::new(3, 0, STATE),
            Guid::new(6, 3, "RedTeam"),
            Guid::new(8, 3, "BlueTeam"),
        ],
        groups: vec![
            Group::cache(1, STATE, 32)
                .field(10, "ClientResetRound", 1)
                .field(22, "MulticastSetPhase", 1_520_891_497),
            Group::new(2, PHASE, 1).field(0, "NewPhase", 3_954_716_686),
            group,
        ],
    };
    let name = |s| {
        let mut bits = BitBuf::new();
        Name::text(s).write_bits(&mut bits);
        bits
    };
    let side = |s, id| {
        vec![
            (86, name(s)),
            (87, uint(id, 32)),
            (88, uint(3 - id, 3)),
            (89, uint(id, 3)),
        ]
    };
    let win = vec![
        (82, uint(1, 3)),
        (83, name("Blue")),
        (84, uint(2, 3)),
        (85, dense(&[side("Blue", 1), side("Red", 2)])),
        (91, uint(0, 4)),
        (92, dense(&[vec![(93, guid(removed))]])),
    ];
    let actor = Actor::new(Build::V1311, 2, 3);
    let mut calls = vec![(10, vec![])];
    for code in 2..=5 {
        calls.push((22, layout(&[(0, uint(code, 8))])));
    }
    let mut blocks = actor.calls(32, &calls);
    blocks.extend(actor.properties(&[(81, array(1, &[(0, win)]))]));
    let frame = Frame::new(1.0)
        .schema(&schema)
        .bunch(actor.open(None, &blocks))
        .encode();
    let mut replay = Replay::new(Build::V1311);
    replay
        .event(&RoundStarted(0).at(1000))
        .data(0, 1000, &frame);
    replay.finish()
}

#[test]
fn inherited_result_uses_live_declarations_and_losing_team_owner() {
    let bytes = result(1_611_505_282, 6);
    let game = vrf_game::read(&bytes).unwrap().value;
    let without_wire = vrf_engine::ReplayReader::default()
        .project(&bytes, vrf_game::MatchBuilder::default())
        .unwrap();
    assert_eq!(game.rounds, without_wire.value.rounds);
    assert_eq!(game.rounds.transitions.len(), 4);
    assert_eq!(game.rounds.wins(Team::Blue), 1);
    let round = game.rounds.by_number(0).unwrap();
    assert_eq!(round.buy_end_ms, Some(1000));
    let win = round.win.as_ref().unwrap();
    assert_eq!(win.teams.len(), 2);
    assert_eq!(
        win.eliminated_teams.as_ref().unwrap()[0].component_net_guid,
        6
    );
    for bad in [result(1, 6), result(1_611_505_282, 8)] {
        assert!(matches!(
            vrf_game::read(&bad),
            Err(vrf_engine::ReadError::Consumer(MatchError::Result))
        ));
    }
}

#[test]
fn reset_is_required_and_modes_cannot_mix() {
    let mut reset = phase(2, 100);
    for row in &mut reset {
        row.group_path = RPC.into();
    }
    reset[0].handle = 22;
    reset[1].handle = 10;
    assert_eq!(
        match_history(&[], &reset[..1], &[], false),
        Err(MatchError::Phase("ClientResetRound"))
    );
    let mut mixed = reset.clone();
    mixed.extend(phase(3, 120));
    assert!(matches!(
        match_history(&[], &mixed, &[], false),
        Err(MatchError::Field(_))
    ));
    reset[1].handle = 13;
    assert_eq!(
        match_history(&[], &reset, &[], false),
        Err(MatchError::Field("ClientResetRound"))
    );
    reset[0].raw_bits = Some(vec![3].into());
    assert!(matches!(
        match_history(&[], &reset, &[], false),
        Err(MatchError::Event(_))
    ));
}

#[test]
fn roster_checks_the_exact_player_class_and_raw_body_reference() {
    let mut rows = [subject(2, 'a'), spawned(2, 4), spawned(2, 6)];
    for row in &mut rows {
        row.group_path = PLAYER.into();
    }
    let game = match_history(&[], &rows, &[], false).unwrap();
    assert_eq!(
        game.roster.players().next().unwrap().character_net_guids,
        [4, 6]
    );
    rows[2].group_path = "/Game/Other.SkirmishPlayerState_C".into();
    assert!(matches!(
        match_history(&[], &rows, &[], false),
        Err(MatchError::Roster(_))
    ));
    rows[2].group_path = PLAYER.into();
    rows[2].raw_bits = rows[1].raw_bits.clone();
    assert!(matches!(
        match_history(&[], &rows, &[], false),
        Err(MatchError::Roster(_))
    ));
}

#[test]
fn base_combat_reports_require_skirmish_and_a_live_info_owner() {
    use vrf_records::FieldValue;
    use vrf_testkit::BitWrite;

    const INFO: &str = "/Script/ShooterGame.OwnerExclusivePlayerInfo";
    const REPORT: &str = "/Script/ShooterGame.CombatReportComponent";
    let mut player = subject(2, 'b');
    player.group_path = PLAYER.into();
    let mut account = player.clone();
    account.actor_net_guid = 4;
    account.channel_index = 4;
    account.group_path = REPORT.into();
    account.handle = 11;
    account.field_name = Some("Rounds[0].Reports[0].Interactions[0].ParticipantSubject".into());
    account.compatible_checksum = None;
    let mut side = account.clone();
    side.handle = 12;
    side.field_name = Some("Rounds[0].Reports[0].Interactions[0].ParticipantTeamName".into());
    let mut name = BitBuf::new();
    Name::text("Blue").write_bits(&mut name);
    let (bytes, width) = name.finish();
    side.bit_count = width;
    side.raw_bits = Some(bytes.into());
    side.value = FieldValue::Str("Blue".into());
    let mut rows = [
        player,
        account,
        side,
        field(4, REPORT, 2, "Rounds", 3_363_157_907),
    ];
    for row in &mut rows[1..] {
        row.object_net_guid = Some(6);
    }
    let actors = [open(8, STATE), open(4, INFO)];
    let game = match_history(&[], &rows, &actors, false).unwrap();
    assert_eq!(game.roster.state(2).unwrap().team(), Some(Team::Blue));
    let other = match_history(&[], &rows, &actors[1..], false).unwrap();
    assert_eq!(other.roster.team_coverage.pairs, 0);
    assert!(matches!(
        match_history(&[], &rows, &actors[..1], false),
        Err(MatchError::Roster(_))
    ));
}

#[test]
fn scores_pair_spawn_and_respawn_with_the_current_player() {
    use vrf_engine::{ReplayEvent, ReplayRecords};
    use vrf_game::scores::{Builder, Counter, Origin, Reason};

    const TEAM: &str = "/Script/ShooterGame.BombTeamComponent";
    const SCORE: &str = "/Script/ShooterGame.PlayerScoreComponent";
    const BODY: &str = "/Game/Characters/Test/Test_PC.Test_PC_C";
    const RESET: &str = "/Script/ShooterGame.AresGameStateBase:MulticastResetForRespawn";
    let registry = schema(&Snapshot {
        guids: vec![
            Guid::new(8, 2, "BombTeam"),
            Guid::new(10, 2, "PlayerScoreComponent"),
        ],
        groups: vec![
            Group::new(1, PLAYER, 199)
                .field(37, "PlayerScoreComponent", 2_775_027_286)
                .field(198, "SpawnedCharacter", 1_413_303_948),
            Group::new(2, BODY, 15).field(14, "PlayerState", 3_964_024_390),
            Group::new(3, RPC, 31).field(30, "MulticastResetForRespawn", 3_355_081_948),
            Group::new(4, RESET, 1).field(0, "ShooterCharacter", 3_160_740_819),
            Group::new(5, TEAM, 3).field(2, "241", 965_928_656),
            Group::new(6, SCORE, 3).field(2, "Score", 2_734_335_126),
        ],
    });
    let actors = [open(2, PLAYER), open(4, BODY), open(6, STATE)];
    let mut spawn = spawned(2, 4);
    spawn.group_path = PLAYER.into();
    let mut side = field(2, TEAM, 2, "241", 965_928_656);
    side.object_net_guid = Some(8);
    side.bit_count = 8;
    side.raw_bits = Some(vec![1].into());
    let mut score = int(field(2, SCORE, 2, "Score", 2_734_335_126), 100);
    score.object_net_guid = Some(10);
    let fields = [
        side,
        reference(
            field(2, PLAYER, 37, "PlayerScoreComponent", 2_775_027_286),
            10,
        ),
        score,
        spawn,
        reference(field(4, BODY, 14, "PlayerState", 3_964_024_390), 2),
        reference(
            field(
                6,
                RPC,
                30,
                "MulticastResetForRespawn.ShooterCharacter",
                3_160_740_819,
            ),
            4,
        ),
    ];
    let mut builder = Builder::default();
    let routes = vrf_decode::Routes::only(Builder::WIRE_ROUTES);
    let mut replay = summary(routes);
    builder
        .observe(&ReplayEvent::Metadata(&replay.metadata))
        .unwrap();
    builder
        .observe(&ReplayEvent::Records(ReplayRecords {
            fields: &fields,
            actors: &actors,
            schema: registry.packet_schema(),
            wire_routes: routes,
            wire_values: Some(&[]),
            ..Default::default()
        }))
        .unwrap();
    count(&mut replay, &fields, &actors, &[]);
    let scores = builder.finish(&replay, Origin::FirstWrite).unwrap();
    assert_eq!(scores.sides[&2].team, Team::Blue);
    assert_eq!(scores.last(2, Counter::Score).unwrap().value, 100);
    assert_eq!(scores.participation.len(), 2);
    assert!(matches!(
        scores.participation[0].reason,
        Reason::Spawned { character: 4 }
    ));
    assert!(matches!(
        scores.participation[1].reason,
        Reason::Respawn { character: 4, .. }
    ));
    assert_eq!(scores.participation[1].player_state_net_guid, 2);
}

// The wider 13.11 viewer corpus also exercises overlapping flashes.
mod blind_refresh {
    use super::*;
    use vrf_decode::{
        Observation, Route, Value,
        continuous_effects::{EffectSource, Layout},
    };
    use vrf_engine::{ReplayEvent, ReplayRecords};
    use vrf_game::blinds::{Builder, Error, History};
    use vrf_records::FieldValue;
    use vrf_testkit::{
        BitWrite,
        replication::{Members, float},
    };

    const MANAGER: &str = "/Script/ShooterGame.BlindManagerComponent";
    const GUIDE: &str = "/Game/Characters/Guide/S0/Ability_E/GameObject_Guide_E_HawkFlash_FlashSource.GameObject_Guide_E_HawkFlash_FlashSource_C";
    const STEALTH: &str = "/Game/Characters/Stealth/S0/Ability_Q/Projectile_Stealth_Q_BounceFlash.Projectile_Stealth_Q_BounceFlash_C";
    const PHOENIX: &str = "/Game/Characters/Phoenix/S0/Ability_E/Production/Projectile_Phoenix_E_FlareCurve_Synced.Projectile_Phoenix_E_FlareCurve_Synced_C";

    fn apply(
        class: &str,
        config: &str,
        updates: impl IntoIterator<Item = (BitBuf, Option<f32>)>,
    ) -> Result<History, Error> {
        let registry = schema(&Snapshot {
            guids: vec![
                Guid::new(6, 4, "BlindManagerComponent"),
                Guid::new(131, 0, config),
            ],
            groups: vec![
                Group::new(1, MANAGER, 14)
                    .field(2, "ActiveBlinds", 3_853_965_310)
                    .field(13, "LongestActiveBlindDuration", 3_668_710_569),
            ],
        });
        let mut builder = Builder::default();
        let routes = builder.requirements().routes();
        let mut replay = summary(routes);
        builder.observe(&ReplayEvent::Metadata(&replay.metadata))?;
        let layout = Layout::for_branch(&replay.metadata.header.replay_version.branch).unwrap();
        let actors = [open(4, PLAYER), open(8, class), open(10, class)];
        for (packet, (members, reported)) in updates.into_iter().enumerate() {
            let (raw, bits) = members.finish();
            let changes = [Observation {
                fields: 0..1,
                route: Route::ActiveBlinds,
                value: Ok(Value::ActiveBlinds(
                    layout.decode_blinds(&raw, bits).unwrap(),
                )),
            }];
            let mut active = field(4, MANAGER, 2, "ActiveBlinds", 3_853_965_310);
            active.packet_id = packet as u32;
            active.object_net_guid = Some(6);
            active.raw_bits = Some(raw.into());
            active.bit_count = bits;
            let mut fields = vec![active];
            if let Some(duration) = reported {
                let mut row = field(4, MANAGER, 13, "LongestActiveBlindDuration", 3_668_710_569);
                row.packet_id = packet as u32;
                row.object_net_guid = Some(6);
                row.bit_count = 32;
                row.raw_bits = Some(duration.to_le_bytes().to_vec().into());
                row.value = FieldValue::F64(duration.into());
                fields.push(row);
            }
            let opens = if packet == 0 { &actors[..] } else { &[] };
            builder.observe(&ReplayEvent::Records(ReplayRecords {
                schema: registry.packet_schema(),
                fields: &fields,
                actors: opens,
                wire_routes: routes,
                wire_values: Some(&changes),
                ..Default::default()
            }))?;
            count(&mut replay, &fields, opens, &changes);
        }
        builder.finish(&replay)
    }

    fn full(id: u64, actor: u32, start: f32, duration: f32) -> Members {
        let mut source = BitBuf::new();
        Name::text(EffectSource::DedicatedServerWorld.as_str()).write_bits(&mut source);
        vec![
            (3, uint(id, 32)),
            (4, uint(id + 6, 64)),
            (5, source),
            (6, uint(0, 1)),
            (7, uint(0, 1)),
            (8, float(duration)),
            (9, float(start)),
            (10, guid(131)),
            (11, guid(actor)),
        ]
    }

    fn refresh(
        class: &str,
        config: &str,
        initial: f32,
        ticks: u32,
        changed: Option<f32>,
        reported: bool,
    ) -> Result<History, Error> {
        let first = full(1, 8, 1., initial);
        let mut second = vec![(3, uint(2, 32)), (4, uint(8, 64))];
        if let Some(value) = changed {
            second.push((8, float(value)));
        }
        second.push((9, float(1. + ticks as f32 / 128.)));
        if changed.is_none() {
            second.push((11, guid(10)));
        }
        apply(
            class,
            config,
            [
                (array(1, &[(0, first)]), None),
                (array(1, &[(0, second)]), changed.filter(|_| reported)),
            ],
        )
    }

    #[test]
    fn appended_pair_retains_both_lifetimes_when_moved() {
        let tick = 1. / 128.;
        let first = dense(&[full(1, 8, 1., 1.5), full(2, 8, 1. + tick, 1.5)]);
        let a = full(3, 10, 1.5, 1.5);
        let b = full(4, 10, 1.5 + tick, 1.5);
        let tail = array(4, &[(2, a.clone()), (3, b.clone())]);
        let moved = dense(&[a.clone(), b.clone()].map(|mut fields| {
            fields.retain(|(handle, _)| matches!(handle, 3 | 4 | 9 | 11));
            fields
        }));
        let history = apply(
            PHOENIX,
            "BlindConfig_Phoenix_E_Flash_C",
            [(first, Some(1.5)), (tail.clone(), None), (moved, None)],
        )
        .unwrap();
        assert_eq!(history.lifetimes().len(), 4);
        let slots = &history.updates()[2].slots;
        for (index, slot) in slots.iter().enumerate() {
            assert_eq!(slot.lifetime, index + 2);
            assert_eq!(slot.previous_index, Some(index as u8 + 2));
            assert_eq!(history.lifetimes()[slot.lifetime].moves, 1);
        }
        let decode = |version: &str, bits: BitBuf| {
            let (raw, width) = bits.finish();
            Layout::for_branch(version)
                .unwrap()
                .decode_blinds(&raw, width)
        };
        assert!(decode("++Ares-Core+release-13.10", tail).is_err());
        let mut partial = b.clone();
        partial.pop();
        for invalid in [
            array(4, &[(1, a.clone()), (3, b.clone())]),
            array(4, &[(2, a.clone()), (3, partial)]),
            array(4, &[(2, full(3, 0, 1.5, 1.5)), (3, b)]),
        ] {
            assert!(decode("++Ares-Core+release-13.11", invalid).is_err());
        }
    }

    #[test]
    fn floor_tick_refresh_requires_the_correct_source_and_duration() {
        let guide = "BlindConfig_Guide_E_Flash_C";
        let phoenix = "BlindConfig_Phoenix_E_Flash_C";
        for (class, config, duration) in [
            (GUIDE, guide, 0.023),
            (PHOENIX, phoenix, 0.025),
            (STEALTH, "BlindConfig_Stealth_Q_Flash_C", 0.026),
        ] {
            let history = refresh(class, config, 0.024, 3, Some(duration), true).unwrap();
            let [old, new] = history.lifetimes() else {
                panic!("expected two lifetimes")
            };
            assert_eq!(old.end, Some(new.first));
            assert_eq!(new.inherited_from, Some(0));
            assert_eq!(new.values.initial_duration, duration);
        }
        assert_eq!(
            refresh(GUIDE, phoenix, 0.024, 3, Some(0.023), true),
            Err(Error::Baseline)
        );
        assert_eq!(
            refresh(GUIDE, guide, 0.024, 3, Some(0.023), false),
            Err(Error::Duration)
        );
        assert_eq!(
            refresh(GUIDE, guide, 0.024, 2, Some(0.023), true),
            Err(Error::Baseline)
        );
    }

    #[test]
    fn inherited_duration_requires_two_verified_projectiles_and_the_next_tick() {
        let config = "BlindConfig_Phoenix_E_Flash_C";
        let history = refresh(PHOENIX, config, 1.5, 193, None, false).unwrap();
        assert_eq!(history.lifetimes()[1].values.causing_actor_net_guid, 10);
        assert_eq!(history.lifetimes()[1].values.initial_duration, 1.5);
        assert_eq!(
            refresh(PHOENIX, config, 1.5, 194, None, false),
            Err(Error::Baseline)
        );
        assert_eq!(
            refresh(GUIDE, config, 1.5, 193, None, false),
            Err(Error::Baseline)
        );
    }
}
