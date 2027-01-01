#![forbid(unsafe_code)]

use super::{STATE, support::PLAYER};
use std::io::Cursor;
use vrf_game::voice_cosmetics::{
    Audience, CosmeticCategory, CosmeticSource, KillNotifyKind, read_voice_cosmetics,
    read_voice_cosmetics_reader,
};
use vrf_testkit::{
    Build, Replay,
    actor::{Actor, Spawn, Target},
    frame::Frame,
    replication::{calls, dense, guid, layout, uint},
    schema::{Group, Guid, Snapshot},
};

const BUILD: Build = Build::V1311;

fn replay(frame: Frame) -> Vec<u8> {
    let mut replay = Replay::stored(BUILD);
    replay.data(0, 2000, &frame.encode());
    replay.finish()
}

fn spawn(archetype: u32) -> Option<Spawn> {
    Some(Spawn {
        archetype,
        ..Spawn::default()
    })
}

fn component(id: u32, class: u32) -> Target {
    Target::Subobject {
        id,
        class,
        outer: None,
    }
}

#[test]
fn empty_and_invalid_inputs() {
    let data = Replay::new(BUILD).finish();
    let report = read_voice_cosmetics(&data).unwrap();
    assert_eq!(report, Default::default());
    assert_eq!(
        report,
        read_voice_cosmetics_reader(Cursor::new(data)).unwrap()
    );
    assert!(
        report
            .to_json()
            .ends_with("\"voice_lines\":[],\"notifications\":[],\"cosmetics\":[]}\n")
    );
    assert!(read_voice_cosmetics(&[1, 2, 3]).is_err());
    assert!(read_voice_cosmetics_reader(Cursor::new([])).is_err());
}

fn voice_packet(crc: u32, package: &str) -> Vec<u8> {
    let class = "/Game/Audio/VOComponent/AudBountyHunterVOComponent.AudBountyHunterVOComponent_C";
    let params = "/Game/Audio/VOComponent/BaseVOComponent.BaseVOComponent_C:TriggerVOLineToTeam";
    let schema = Snapshot {
        guids: vec![
            Guid::new(5, 0, "/Game/Characters/BountyHunter/BountyHunter_PC"),
            Guid::new(7, 5, "Default__BountyHunter_PC_C"),
            Guid::new(68, 66, "AudBountyHunterVOComponent"),
            Guid::new(69, 0, class),
            Guid::new(301, 303, "Play_Test"),
            Guid::new(303, 0, package),
        ],
        groups: vec![
            Group::cache(1, class, 3).field(2, "TriggerVOLineToTeam", crc),
            Group::new(2, params, 21)
                .field(0, "Event", 2578340958)
                .field(1, "Priority", 2146801015)
                .field(2, "ToSelf", 733345932)
                .field(3, "ToAllies", 1572189330)
                .field(14, "RandomSeed", 421145256),
        ],
    };
    let actor = Actor::new(BUILD, 4, 66);
    let args = layout(&[
        (0, guid(301)),
        (1, uint(4, 3)),
        (2, vec![true]),
        (3, vec![false]),
        (14, uint(42, 32)),
    ]);
    let block = actor.block(
        component(68, 69),
        false,
        &calls(3, &[(2, args.clone()), (2, args)]),
    );
    let mut frame = Frame::new(1.25);
    frame.schema(&schema).bunch(actor.open(spawn(7), &block));
    replay(frame)
}

#[test]
fn repeated_team_calls_are_distinct_and_labels_need_verified_packages() {
    let package = "/Game/WwiseAudio/Events/VO/Test/Play_Test";
    let data = voice_packet(2373596187, package);
    let report = read_voice_cosmetics(&data).unwrap();
    assert_eq!(report.counts.team_voice_lines, 2);
    assert_eq!(report.voice_lines[0], report.voice_lines[1]);
    let line = &report.voice_lines[0];
    assert_eq!(
        (line.speaker_actor_guid, line.time_ms, line.event_guid),
        (66, 1250, 301)
    );
    assert_eq!(line.audience, Audience::Team);
    assert_eq!(line.vo_label.as_deref(), Some("Play_Test"));
    assert_eq!((line.priority, line.random_seed), (4, 42));
    assert_eq!(
        (line.to_self, line.to_allies, line.to_enemies),
        (Some(true), Some(false), None)
    );
    assert_eq!(
        (
            line.round_number,
            line.speaker_player,
            line.wait_on_character
        ),
        (None, None, None)
    );
    assert_eq!(
        report,
        read_voice_cosmetics_reader(Cursor::new(&data)).unwrap()
    );
    assert!(report.to_json().contains("\"vo_label\":\"Play_Test\""));
    let bad =
        read_voice_cosmetics(&voice_packet(2373596187, "/Game/Unverified/Play_Test")).unwrap();
    assert!(bad.voice_lines.iter().all(|v| v.vo_label.is_none()));
    assert!(!bad.to_json().contains("Play_Test"));
    assert!(
        read_voice_cosmetics(&voice_packet(1, package))
            .unwrap()
            .voice_lines
            .is_empty()
    );
}

#[test]
fn kill_alarm_and_reaction_use_independent_receivers() {
    let class = "/Game/Characters/BountyHunter/BountyHunter_PC.BountyHunter_PC_C";
    let death = "/Script/ShooterGame.ShooterCharacterDeathReactionComponent";
    let schema = Snapshot {
        guids: vec![
            Guid::new(3, 0, STATE),
            Guid::new(5, 0, "/Game/Characters/BountyHunter/BountyHunter_PC"),
            Guid::new(7, 5, "Default__BountyHunter_PC_C"),
            Guid::new(68, 66, "ShooterCharacterDeathReactionComponent"),
            Guid::new(69, 0, death),
        ],
        groups: vec![
            Group::cache(1, class, 17).field(10, "MulticastNotifyKilledEnemy", 3815993089),
            Group::new(
                2,
                "/Script/ShooterGame.ShooterCharacter:MulticastNotifyKilledEnemy",
                4,
            )
            .field(0, "KillerCharacter", 2200017198)
            .field(1, "KilledCharacter", 2683740638)
            .field(2, "MultikillLevel", 3473214547),
            Group::cache(3, STATE, 36).field(4, "SoundTheAlarm", 2360888472),
            Group::new(4, format!("{STATE}:SoundTheAlarm"), 6).field(
                4,
                "CallingCharacter",
                2073560626,
            ),
            Group::cache(5, death, 1).field(
                0,
                "MulticastRequestPlayQueuedDeathReaction",
                1572073561,
            ),
        ],
    };
    let actor = Actor::new(BUILD, 4, 66);
    let state = Actor::new(BUILD, 5, 3);
    let mut blocks = actor.calls(
        17,
        &[(
            10,
            layout(&[(0, guid(66)), (1, guid(80)), (2, uint(2, 32))]),
        )],
    );
    blocks.extend(actor.block(component(68, 69), false, &calls(1, &[(0, vec![])])));
    let mut frame = Frame::new(1.);
    frame
        .schema(&schema)
        .bunch(actor.open(spawn(7), &blocks))
        .bunch(state.open(None, &state.calls(36, &[(4, layout(&[(4, guid(80))]))])));
    let report = read_voice_cosmetics(&replay(frame)).unwrap();
    let events = &report.notifications;
    assert_eq!(events.len(), 3);
    assert_eq!(events[0].kind, KillNotifyKind::NotifyKilledEnemy);
    assert_eq!(
        (events[0].killed_character, events[0].multikill_level),
        (Some(80), Some(2))
    );
    assert_eq!(events[1].kind, KillNotifyKind::DeathReaction);
    assert_eq!(events[2].kind, KillNotifyKind::SoundTheAlarm);
    assert_eq!((events[2].actor_guid, events[2].character_guid), (3, 80));
    let c = report.counts;
    assert_eq!((c.killed_enemy, c.death_reactions, c.alarms), (1, 1, 1));
}

#[test]
fn cosmetic_spawns_match_complete_generated_classes() {
    use CosmeticCategory::*;
    for (asset, expected) in [
        (
            "Equippables/Melee/Test/Levels/Melee_Test_Lv1_Skin",
            Some(MeleeSkin),
        ),
        ("Equippables/Guns/Test/Test_Skin", Some(WeaponSkin)),
        (
            "Equippables/Finishers/Test/FXC_Test_Finisher_Destructible",
            Some(Finisher),
        ),
        ("Equippables/Sprays/Spray_Test", Some(Spray)),
        ("Equippables/Flex/Flex_Test", Some(Flex)),
        ("Characters/_Core/Emotes/Emote_Test", Some(Emote)),
        ("Equippables/Buddies/GunBuddy_Test", Some(Buddy)),
        ("Characters/Test/Ability_RemoteBees", None),
        ("Equippables/Melee/Test/Melee_Test", None),
        ("Equippables/Finishers/../Invalid", None),
    ] {
        let name = asset.rsplit('/').next().unwrap();
        let schema = Snapshot {
            guids: vec![
                Guid::new(3, 0, format!("/Game/{asset}")),
                Guid::new(5, 3, format!("Default__{name}_C")),
            ],
            groups: vec![],
        };
        let actor = Actor::new(BUILD, 4, 66);
        let mut frame = Frame::new(1.);
        frame.schema(&schema).bunch(actor.open(spawn(5), &[]));
        let report = read_voice_cosmetics(&replay(frame)).unwrap();
        assert_eq!(
            report.cosmetics.first().map(|v| v.category),
            expected,
            "{asset}"
        );
        if let Some(cue) = report.cosmetics.first() {
            assert_eq!(cue.source, CosmeticSource::Spawn);
            assert_eq!(
                cue.asset_path.as_deref(),
                Some(format!("/Game/{asset}.{name}_C").as_str())
            );
        }
    }
}

#[test]
fn loadout_evidence_requires_registered_static_asset_pairs() {
    let component_path = "/Script/ShooterGame.PersonalizationComponent";
    let mut group = Group::new(1, component_path, 26);
    let build = vrf_data::BuildId::for_version("13.11").unwrap();
    let profile = vrf_decode::Route::SelectedV2.admission(build, vrf_data::Scope::Main);
    for key in profile.required {
        group = group.field(key.handle, key.name, key.crc);
    }
    let mut schema = Snapshot {
        guids: vec![
            Guid::new(3, 0, "/Script/ShooterGame"),
            Guid::new(5, 3, "Default__OwnerExclusivePlayerInfo"),
            Guid::new(68, 66, "PersonalizationComponent"),
            Guid::new(69, 0, component_path),
            Guid::new(7, 0, "Equippable"),
            Guid::new(9, 21, "Default__Melee_Test_PrimaryAsset_C"),
            Guid::new(11, 0, "Level"),
            Guid::new(13, 0, "Chroma"),
            Guid::new(15, 23, "Default__GunBuddy_Test_PrimaryAsset_C"),
            Guid::new(17, 0, "CharmLevel"),
            Guid::new(
                21,
                0,
                "/Game/Equippables/Melee/Test/Melee_Test_PrimaryAsset",
            ),
            Guid::new(
                23,
                0,
                "/Game/Equippables/Buddies/Test/GunBuddy_Test_PrimaryAsset",
            ),
        ],
        groups: vec![group],
    };
    let actor = Actor::new(BUILD, 4, 66);
    let members = (3..=8)
        .map(|h| (h, guid(h * 2 + 1)))
        .chain((9..=12).map(|h| (h, uint(u64::from(h), 32))))
        .collect();
    let block = actor.block(component(68, 69), true, &layout(&[(2, dense(&[members]))]));
    let read = |schema: &Snapshot| {
        let mut frame = Frame::new(1.);
        frame.schema(schema).bunch(actor.open(spawn(5), &block));
        read_voice_cosmetics(&replay(frame)).unwrap()
    };
    let report = read(&schema);
    assert_eq!((report.counts.melee_skins, report.counts.buddies), (1, 1));
    assert!(
        report
            .cosmetics
            .iter()
            .all(|c| c.source == CosmeticSource::Selection && c.owner_player.is_none())
    );
    schema.guids.extend([
        Guid::new(25, 0, "/Game/GameModes/Bomb/BombPlayerState"),
        Guid::new(27, 25, "Default__BombPlayerState_C"),
    ]);
    schema
        .groups
        .push(Group::new(2, PLAYER, 30).field(29, "PlayerInfo", 2773443645));
    let with_claims = |states: &[u32]| {
        let mut frame = Frame::new(1.);
        frame.schema(&schema);
        for &state in states {
            let player = Actor::new(BUILD, state, state);
            frame.bunch(player.open(spawn(27), &player.properties(&[(29, guid(66))])));
        }
        frame.bunch(actor.open(spawn(5), &block));
        read_voice_cosmetics(&replay(frame)).unwrap().cosmetics
    };
    let owned = with_claims(&[10]);
    assert_eq!(owned.len(), 2);
    assert!(owned.iter().all(|c| c.owner_player == Some(10)));
    let conflict = with_claims(&[10, 12]);
    assert_eq!(conflict.len(), 2);
    assert!(conflict.iter().all(|c| c.owner_player.is_none()));
    schema.guids.retain(|g| g.id != 23);
    schema.guids.push(Guid::new(
        23,
        0,
        "/Game/Equippables/Buddies/Test/Unrelated_PrimaryAsset",
    ));
    let report = read(&schema);
    assert_eq!((report.counts.melee_skins, report.counts.buddies), (1, 0));
}

#[test]
fn wait_on_character_is_not_the_speaker() {
    let class = "/Game/Audio/VOComponent/AudMageVOComponent.AudMageVOComponent_C";
    let params = "/Game/Audio/VOComponent/BaseVOComponent.BaseVOComponent_C:TriggerVOLineToTeam";
    let mut group = Group::new(2, params, 21)
        .field(0, "Event", 2578340958)
        .field(1, "Priority", 2146801015)
        .field(2, "ToSelf", 733345932)
        .field(3, "ToAllies", 1572189330)
        .field(6, "QueueTimeout", 2140361407)
        .field(13, "WaitsOnAnnouncer", 277614815)
        .field(14, "RandomSeed", 421145256)
        .field(15, "WaitOnCharacter", 1088825813);
    let build = vrf_data::BuildId::for_version("13.11").unwrap();
    let switches = vrf_decode::Route::TeamSwitches.admission(build, vrf_data::Scope::Main);
    for key in switches.required.iter().filter(|k| k.handle >= 8) {
        group = group.field(key.handle, key.name, key.crc);
    }
    let schema = Snapshot {
        guids: vec![
            Guid::new(5, 0, "/Game/Characters/Mage/Mage_PC"),
            Guid::new(7, 5, "Default__Mage_PC_C"),
            Guid::new(68, 66, "AudMageVOComponent"),
            Guid::new(69, 0, class),
            Guid::new(301, 303, "Play_Test"),
            Guid::new(303, 0, "/Game/WwiseAudio/Events/VO/Test/Play_Test"),
        ],
        groups: vec![
            Group::cache(1, class, 3).field(2, "TriggerVOLineToTeam", 2373596187),
            group,
        ],
    };
    let args = layout(&[
        (0, guid(301)),
        (1, uint(4, 3)),
        (2, vec![true]),
        (3, vec![true]),
        (6, uint(1_f64.to_bits(), 64)),
        (8, dense(&[vec![(9, uint(0, 32)), (10, uint(0, 32))]])),
        (13, vec![true]),
        (14, uint(123, 32)),
        (15, guid(92)),
    ]);
    let actor = Actor::new(BUILD, 4, 66);
    let block = actor.block(component(68, 69), false, &calls(3, &[(2, args)]));
    let mut frame = Frame::new(1.);
    frame.schema(&schema).bunch(actor.open(spawn(7), &block));
    let report = read_voice_cosmetics(&replay(frame)).unwrap();
    assert_eq!(report.voice_lines.len(), 1);
    let line = &report.voice_lines[0];
    assert_eq!(
        (line.speaker_actor_guid, line.wait_on_character),
        (66, Some(92))
    );
    assert_eq!(
        (
            line.switch_count,
            line.queue_timeout,
            line.waits_on_announcer
        ),
        (Some(1), Some(1.), Some(true))
    );
}

fn announcer_replay(outer: u32, suffix: &str) -> Vec<u8> {
    let class =
        "/Game/Audio/VOComponent/CharacterVOComponents/AnnouncerVOComponent.AnnouncerVOComponent_C";
    let params = "/Game/Audio/VOComponent/BaseVOComponent.BaseVOComponent_C:TriggerVOLineToAll";
    let mut group = Group::new(2, params, 21)
        .field(0, "Event", 2578340958)
        .field(1, "Priority", 2146801015)
        .field(2, "ToSelf", 733345932)
        .field(3, "ToAllies", 1572189330)
        .field(4, "ToEnemies", 58381699)
        .field(6, "QueueTimeout", 2140361407)
        .field(14, "RandomSeed", 421145256);
    let build = vrf_data::BuildId::for_version("13.11").unwrap();
    let switches = vrf_decode::Route::AllSwitches.admission(build, vrf_data::Scope::Main);
    for key in switches.required.iter().filter(|k| k.handle >= 8) {
        group = group.field(key.handle, key.name, key.crc);
    }
    let actor = Actor::new(BUILD, 4, 66);
    let args = layout(&[
        (0, guid(301)),
        (1, uint(3, 3)),
        (2, vec![true]),
        (3, vec![true]),
        (4, vec![true]),
        (6, uint(5_f64.to_bits(), 64)),
        (8, dense(&[vec![(9, uint(0, 32)), (10, uint(0, 32))]])),
        (14, uint(47, 32)),
    ]);
    let block = actor.block(Target::Stable(68), false, &calls(3, &[(1, args)]));
    let name = format!("Play_VO_Announcer_{suffix}");
    let schema = Snapshot {
        guids: vec![
            Guid::new(5, 0, "/Game/GameModes/Bomb/BombGameState"),
            Guid::new(7, 5, "Default__BombGameState_C"),
            Guid::new(68, outer, "DefenderAnnouncer"),
            Guid::new(301, 303, &name),
            Guid::new(303, 0, format!("/Game/WwiseAudio/Events/VO/Test/{name}")),
        ],
        groups: vec![
            Group::cache(1, class, 3).field(1, "TriggerVOLineToAll", 1677810941),
            group,
        ],
    };
    let mut frame = Frame::new(1.);
    frame.schema(&schema).bunch(actor.open(spawn(7), &block));
    replay(frame)
}

#[test]
fn announcer_requires_the_game_state_component() {
    let read = |outer| {
        read_voice_cosmetics(&announcer_replay(outer, "Test"))
            .unwrap()
            .voice_lines
    };
    let lines = read(66);
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].audience, Audience::DefenderAnnouncer);
    assert_eq!(lines[0].vo_label.as_deref(), Some("Play_VO_Announcer_Test"));
    assert!(read(88).is_empty());
}

#[test]
fn matching_packages_cannot_authorize_unbounded_announcer_suffixes() {
    for suffix in ["Abc", &"A".repeat(32)] {
        let report = read_voice_cosmetics(&announcer_replay(66, suffix)).unwrap();
        assert_eq!(
            report.voice_lines[0].vo_label,
            Some(format!("Play_VO_Announcer_{suffix}"))
        );
    }
    for suffix in [
        "",
        "Ab",
        "lowercase",
        "Test_Extra",
        "Test123",
        &"A".repeat(33),
    ] {
        let report = read_voice_cosmetics(&announcer_replay(66, suffix)).unwrap();
        assert_eq!(report.voice_lines.len(), 1);
        assert_eq!(report.voice_lines[0].event_guid, 301);
        assert_eq!(report.voice_lines[0].vo_label, None);
        assert!(!report.to_json().contains("Play_VO_Announcer_"));
    }
}

#[test]
fn finisher_revisions_emit_one_trigger_without_exposing_the_theme() {
    use vrf_testkit::{BitWrite, replication::float};
    let stats = "/Script/ShooterGame.PlayerMatchStatsComponent";
    let mut group = Group::new(1, stats, 18);
    let mut theme = vec![true];
    theme.fstring("UntrustedTheme");
    let mut members = Vec::new();
    for (handle, name, crc, bits) in [
        (3, "Victim", 3990035472, guid(12)),
        (4, "KillingEquippableClass", 2071131011, guid(11)),
        (5, "WeaponTheme", 1839952321, theme),
        (9, "DamageType", 2992423760, guid(13)),
        (10, "DamageTaken", 2001471495, float(100.)),
        (11, "DamageRegion", 3229265809, uint(1, 8)),
        (12, "GameTimeElapsed", 3684431363, float(1.)),
        (13, "RoundTimestamp", 2328473242, float(0.5)),
        (14, "RoundNumber", 843024485, uint(1, 32)),
        (15, "bDidKillTriggerFinisher", 2795684046, vec![false]),
    ] {
        group = group.field(handle, name, crc);
        members.push((handle, bits));
    }
    let schema = Snapshot {
        guids: vec![
            Guid::new(5, 0, "/Game/GameModes/Bomb/BombPlayerState"),
            Guid::new(7, 5, "Default__BombPlayerState_C"),
            Guid::new(68, 66, "PlayerMatchStatsComponent"),
            Guid::new(69, 0, stats),
        ],
        groups: vec![group.field(2, "KillData", 1493759848)],
    };
    let actor = Actor::new(BUILD, 4, 66);
    let make = |fields| actor.block(component(68, 69), true, &layout(&[(2, dense(&[fields]))]));
    let mut block = make(members);
    for _ in 0..2 {
        block.extend(make(vec![(15, vec![true])]))
    }
    let mut frame = Frame::new(1.);
    frame.schema(&schema).bunch(actor.open(spawn(7), &block));
    let report = read_voice_cosmetics(&replay(frame)).unwrap();
    assert_eq!(report.counts.finisher_triggers, 1);
    assert_eq!(report.cosmetics[0].source, CosmeticSource::KillTrigger);
    assert!(report.cosmetics[0].asset_path.is_none());
    assert!(!report.to_json().contains("UntrustedTheme"));
}

#[test]
fn inspection_cancellation_uses_the_declared_round() {
    use vrf_testkit::event::EventKind;
    let class = "/Game/Characters/_Core/Emotes/CosmeticActionsComponent.CosmeticActionsComponent_C";
    let schema = Snapshot {
        guids: vec![
            Guid::new(5, 0, "/Game/Characters/Mage/Mage_PC"),
            Guid::new(7, 5, "Default__Mage_PC_C"),
            Guid::new(68, 66, "CosmeticActionsComponent"),
            Guid::new(69, 0, class),
        ],
        groups: vec![Group::cache(3, class, 4).field(0, "CancelInspect_Multicast", 3504468115)],
    };
    let actor = Actor::new(BUILD, 4, 66);
    let block = actor.block(component(68, 69), false, &calls(4, &[(0, layout(&[]))]));
    let mut frames = super::phase_packet(&[3], true);
    Frame::new(2.)
        .schema(&schema)
        .bunch(actor.open(spawn(7), &block))
        .write_to(&mut frames);
    let mut input = Replay::stored(BUILD);
    input
        .event(&EventKind::RoundStarted(1).at(999))
        .data(0, 2000, &frames);
    let data = input.finish();
    let report = read_voice_cosmetics(&data).unwrap();
    assert_eq!(report.counts.other, 1);
    assert_eq!(report.cosmetics[0].source, CosmeticSource::InspectCancelled);
    assert_eq!(report.cosmetics[0].round_number, Some(1));
    assert_eq!(report.cosmetics[0].time_ms, 2000);
    let game = vrf_game::read(&data).unwrap();
    assert!(
        !game
            .value
            .to_json(&game.summary)
            .unwrap()
            .contains("InspectCancelled")
    );
}
