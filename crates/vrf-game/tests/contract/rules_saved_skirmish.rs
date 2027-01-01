#![forbid(unsafe_code)]

use super::{
    STATE,
    support::{count, field, open, reference, schema, summary},
};
use vrf_decode::{Capture, Route, Routes};
use vrf_engine::{CheckpointEvent, CheckpointMode, ReplayEvent, ReplayReader, ReplayRecords};
use vrf_game::{
    match_flow::{self, GameMode},
    rules_tuning::{self as rules, Value as Rule},
    saved_state::{self as saved, Value as State},
};
use vrf_records::{ActorRecord, FieldRecord, FieldValue};
use vrf_testkit::{
    BitBuf, BitWrite, Build, Replay,
    actor::{Actor, Spawn, Target},
    frame::Frame,
    replication::{array, calls, dense, float, guid, layout, uint},
    schema::{Group, Guid, Snapshot},
};

const SKIRMISH: &str = "/Game/GameModes/Skirmish/SkirmishGameState.SkirmishGameState_C";
const SKIRMISH_MODE: &str = "/Game/GameModes/Skirmish/SkirmishGameMode";
const SWIFT: &str = "/Game/GameModes/_Development/Swiftplay_EndOfRoundCredits/Swiftplay_EoRCredits_GameState.Swiftplay_EoRCredits_GameState_C";
const END: &str = "/Script/ShooterGame.ShooterGameState:MulticastEndRound";
const RESTORE: &str = "/Script/ShooterGame.RoundRestoreManagerComponent";
const FEATURE: &str = "/Script/ShooterGame.GameFeatureTogglesComponent";
const TUNING: &str = "/Script/ShooterGame.AbilityTuningComponent";
const RADIUS: &str = "/Script/ShooterGame.AbilityRadiusComponent";
const MANAGER: &str = "/Game/GameModes/Bomb/BombModifierManager.BombModifierManager_C";
const GHOST: &str = "/Game/GameModes/Modifiers/GhostInputModifier.GhostInputModifier_C";

fn flow(
    build: Build,
    actors: &[ActorRecord],
    fields: &[FieldRecord],
    fixture: &Snapshot,
) -> match_flow::History {
    let mut end = summary(Routes::NONE);
    end.metadata.header.replay_version.branch = build.branch().into();
    count(&mut end, fields, actors, &[]);
    let mut b = match_flow::Builder::default();
    b.observe(&ReplayEvent::Metadata(&end.metadata)).unwrap();
    b.observe(&ReplayEvent::Records(ReplayRecords {
        actors,
        fields,
        schema: schema(fixture).packet_schema(),
        ..Default::default()
    }))
    .unwrap();
    b.finish(&end).unwrap()
}

#[test]
fn skirmish_requires_the_live_class_and_agreeing_mode_evidence() {
    for class in [
        SKIRMISH,
        "/Game/GameModes/Skirmish/SkirmishGameMode.SkirmishGameMode_C",
        "SkirmishGameState_C",
        "SkirmishGameMode_C",
    ] {
        assert_eq!(match_flow::classify_class(class), GameMode::Skirmish);
    }
    for class in [
        STATE,
        "/Game/GameModes/Skirmish/Something.SkirmishGameState_C",
        "/Game/GameModes/HURM/OrbSpawners/CountdownState.CountdownState_C",
        "/Script/ShooterGame.CustomPath",
        "/Game/GameModes/Skirmish/SkirmishPlayerState.SkirmishPlayerState_C",
    ] {
        assert_eq!(match_flow::classify_class(class), GameMode::Unknown);
    }
    let fixture = |root| Snapshot {
        guids: vec![Guid::new(5, 0, root), Guid::new(7, 5, "SkirmishGameMode_C")],
        groups: vec![Group::new(1, SKIRMISH, 130).field(14, "GameModeClass", 3_576_505_449)],
    };
    let fields = [reference(
        field(2, SKIRMISH, 14, "GameModeClass", 3_576_505_449),
        7,
    )];
    let actors = [open(2, SKIRMISH)];
    let f = fixture(SKIRMISH_MODE);
    for rows in [&fields[..], &[]] {
        let h = flow(Build::V1311, &actors, rows, &f);
        assert_eq!(h.mode, GameMode::Skirmish);
        assert!(!h.mode_inferred);
    }
    for b in [Build::V1310, Build::VChina1311] {
        assert_eq!(flow(b, &actors, &fields, &f).mode, GameMode::Unknown);
    }
    let wrong = fixture("/Game/Other/SkirmishGameMode");
    assert_eq!(
        flow(Build::V1311, &actors, &fields, &wrong).mode,
        GameMode::Unknown
    );
    assert_eq!(flow(Build::V1311, &[], &fields, &f).mode, GameMode::Unknown);
    for fault in 0..6 {
        let mut changed = fields.clone();
        match fault {
            0 => changed[0].bit_count += 1,
            1 => changed[0].compatible_checksum = Some(0),
            2 => changed[0].handle += 1,
            3 => changed[0].field_name = None,
            4 => changed[0] = reference(changed[0].clone(), 0),
            _ => changed[0].raw_bits = None,
        }
        assert_eq!(
            flow(Build::V1311, &actors, &changed, &f).mode,
            GameMode::Unknown
        );
    }
    let unbound = Snapshot {
        guids: f.guids.clone(),
        groups: Vec::new(),
    };
    assert_eq!(
        flow(Build::V1311, &actors, &fields, &unbound).mode,
        GameMode::Unknown
    );
    let spoof = "/Game/GameModes/Skirmish/SkirmishGameMode.SkirmishGameMode_C";
    assert_eq!(
        flow(Build::V1311, &[open(2, spoof)], &[], &f).mode,
        GameMode::Unknown
    );
    for class in [STATE, SWIFT] {
        let mixed = [open(2, SKIRMISH), open(4, class)];
        assert_eq!(
            flow(Build::V1311, &mixed, &fields, &f).mode,
            GameMode::Unknown
        );
    }
    assert_eq!(
        flow(Build::V1311, &[open(2, SWIFT)], &[], &f).mode,
        GameMode::Swiftplay
    );
    assert_eq!(
        flow(Build::V1311, &[open(2, STATE)], &[], &f).mode,
        GameMode::Unknown
    );
}

fn actor_schema(class: &str, groups: Vec<Group>) -> Snapshot {
    let (package, leaf) = class.rsplit_once('.').unwrap();
    Snapshot {
        guids: vec![
            Guid::new(3, 0, package),
            Guid::new(5, 3, format!("Default__{leaf}")),
        ],
        groups,
    }
}

fn spawn() -> Option<Spawn> {
    Some(Spawn {
        archetype: 5,
        ..Spawn::default()
    })
}

pub(super) fn skirmish_replay(saved_crc: u32, main_crc: u32) -> Vec<u8> {
    let actor = Actor::new(Build::V1311, 2, 8);
    let outer = Group::cache(2, SKIRMISH, 33).field(11, "MulticastEndRound", 838_897_005);
    let params = Group::new(3, END, 6)
        .field(2, "TeamsOnMatchPoint", 3_749_552_011)
        .field(3, "TeamsOnMatchPoint", main_crc);
    let state = Group::new(1, SKIRMISH, 130)
        .field(26, "ElapsedTime", 1_053_591_435)
        .field(65, "bIsStoreEnabled", 2_088_896_265)
        .field(68, "bIsInfiniteReserveEnabled", 4_288_421_792)
        .field(69, "bIsInfiniteMoneyEnabled", 3_556_173_634)
        .field(97, "RoundNumber", 3_835_531_187)
        .field(99, "TeamsOnMatchPoint", 2_574_452_279)
        .field(100, "TeamsOnMatchPoint", saved_crc)
        .field(128, "MatchPoint", 234_538_167);
    let defs = actor_schema(SKIRMISH, vec![state, outer, params]);
    let mut blocks = actor.properties(&[
        (26, uint(77, 32)),
        (65, vec![false]),
        (68, vec![true]),
        (69, vec![true]),
        (128, vec![true]),
    ]);
    let teams = array(2, &[(1, vec![(3, uint(2, 32))])]);
    blocks.extend(actor.calls(33, &[(11, layout(&[(2, teams)]))]));
    let main = Frame::new(1.0)
        .schema(&defs)
        .bunch(actor.open(spawn(), &blocks))
        .encode();
    let saved = actor.properties(&[
        (26, uint(81, 32)),
        (65, vec![true]),
        (97, uint(5, 32)),
        (99, dense(&[vec![(100, uint(1, 32))]])),
        (128, vec![true]),
    ]);
    let cp = Frame::new(2.0).bunch(actor.open(spawn(), &saved)).encode();
    let mut replay = Replay::stored(Build::V1311);
    replay
        .data(0, 1000, &main)
        .checkpoint(7, 1950, &defs.encode(&cp))
        .checkpoint(7, 2100, &Snapshot::default().encode(&[]))
        .checkpoint(7, 2200, &defs.encode(&cp));
    replay.finish()
}

#[test]
fn saved_words_and_main_rpc_have_independent_clocks_and_coordinates() {
    let bytes = skirmish_replay(872_622_565, 3_383_395_063);
    let h = saved::read(&bytes).unwrap().value;
    assert_eq!(h.main.len(), 3);
    assert!(h.main.iter().all(|row| row.checkpoint.is_none()));
    assert_eq!(h.main[0].value, Ok(State::ElapsedTime(77)));
    assert_eq!(h.main[1].value, Ok(State::MatchPoint(true)));
    let Ok(State::EndRoundTeamsOnMatchPoint(list)) = &h.main[2].value else {
        panic!()
    };
    assert_eq!(list.capacity, 2);
    assert_eq!(list.edits, [(1, 2)]);
    assert_eq!(h.checkpoints.len(), 3);
    let first = h.checkpoint(0).unwrap();
    assert_eq!(first.time_ms, 1950);
    assert_eq!(first.end_time_ms, 1950);
    assert_eq!(first.fields.start, 0);
    let saved = &first.observations;
    assert!(saved.iter().all(|row| {
        let source = row.checkpoint.unwrap();
        source.checkpoint_index == 0 && source.block_index == 0
    }));
    assert_eq!(saved[0].position.source.time_ms, 2000);
    assert_eq!(saved[0].value, Ok(State::ElapsedTime(81)));
    assert_eq!(saved[1].value, Ok(State::RoundNumber(5)));
    let Ok(State::TeamsOnMatchPoint(list)) = &saved[2].value else {
        panic!()
    };
    assert_eq!(list.edits, [(0, 1)]);
    assert_eq!(saved[3].value, Ok(State::MatchPoint(true)));
    let empty = h.checkpoint(1).unwrap();
    assert!(empty.observations.is_empty());
    assert!(empty.fields.is_empty());
    let last = h.checkpoint(2).unwrap();
    assert_eq!(first.fields.end, last.fields.start);
    assert_eq!(
        last.observations[0].position.field_row_ordinal,
        last.fields.start
    );
    assert_eq!(last.checkpoint_index, 2);
    assert_eq!(last.observations[0].checkpoint.unwrap().checkpoint_index, 2);
    assert!(h.checkpoint(3).is_none());

    let r = rules::read(&bytes).unwrap().value;
    assert_eq!(r.main.len(), 3);
    assert_eq!(
        r.main[0].value,
        Ok(Rule::Flag {
            flag: rules::Flag::StoreEnabled,
            value: false
        })
    );
    assert_eq!(
        r.main[1].value,
        Ok(Rule::Flag {
            flag: rules::Flag::InfiniteReserve,
            value: true
        })
    );
    assert_eq!(
        r.main[2].value,
        Ok(Rule::Flag {
            flag: rules::Flag::InfiniteMoney,
            value: true
        })
    );
    assert_eq!(
        r.checkpoints[0].observations[0].value,
        Ok(Rule::Flag {
            flag: rules::Flag::StoreEnabled,
            value: true
        })
    );
    assert!(r.checkpoints[1].observations.is_empty());
    let mode = match_flow::read(&bytes).unwrap().value;
    assert_eq!(mode.mode, GameMode::Skirmish);
    assert!(!mode.mode_inferred);
}

#[test]
fn the_two_team_child_checksums_are_not_interchangeable() {
    let h = saved::read(&skirmish_replay(3_383_395_063, 872_622_565))
        .unwrap()
        .value;
    assert_eq!(h.main[2].value, Err(saved::Refusal::Declaration));
    assert_eq!(
        h.checkpoints[0].observations[2].value,
        Err(saved::Refusal::Declaration)
    );
}

fn raw(mut row: FieldRecord, bits: BitBuf) -> FieldRecord {
    let (bytes, n) = bits.finish();
    row.raw_bits = Some(bytes.into());
    row.bit_count = n;
    row
}

fn component(object: u32, mut row: FieldRecord, bits: BitBuf) -> FieldRecord {
    row.object_net_guid = Some(object);
    raw(row, bits)
}

fn rule_rows(
    build: Build,
    fixture: &Snapshot,
    actors: &[ActorRecord],
    fields: &[FieldRecord],
) -> rules::History {
    let b = rules::Builder::default();
    let routes = b.requirements().routes();
    let registry = schema(fixture);
    let mut capture = Capture::for_branch(build.branch(), routes);
    capture.block(&registry, fields);
    let mut end = summary(routes);
    end.metadata.header.replay_version.branch = build.branch().into();
    count(&mut end, fields, actors, capture.values());
    let mut builder = b;
    builder
        .observe(&ReplayEvent::Metadata(&end.metadata))
        .unwrap();
    builder
        .observe(&ReplayEvent::Records(ReplayRecords {
            schema: registry.packet_schema(),
            actors,
            fields,
            wire_routes: routes,
            wire_values: Some(capture.values()),
            ..Default::default()
        }))
        .unwrap();
    builder.finish(&end).unwrap()
}

#[test]
fn rule_codes_keep_sparse_indices_and_config_uses_the_static_index() {
    let fixture = Snapshot {
        guids: vec![
            Guid::new(3, 0, "Placed"),
            Guid::new(5, 3, "GameFeatureTogglesComponent"),
        ],
        groups: vec![
            Group::new(1, FEATURE, 82)
                .field(2, "GameFeatureToggleValues", 1_274_837_508)
                .field(3, "GameFeatureToggleValues", 3_457_469_092)
                .field(5, "GameRuleBoolValues", 2_281_685_007)
                .field(6, "GameRuleBoolValues", 3_120_757_323)
                .field(38, "GameFeatureFloatConfigValues", 413_142_538),
        ],
    };
    let feature = |h, name, crc, bits| component(5, field(3, FEATURE, h, name, crc), bits);
    let toggle = feature(
        2,
        "GameFeatureToggleValues",
        1_274_837_508,
        array(
            12,
            &[(3, vec![(3, uint(0, 8))]), (9, vec![(3, uint(203, 8))])],
        ),
    );
    let rule = feature(
        5,
        "GameRuleBoolValues",
        2_281_685_007,
        array(19, &[(17, vec![(6, uint(7, 8))])]),
    );
    let config = feature(
        38,
        "GameFeatureFloatConfigValues",
        413_142_538,
        float(0.625),
    );
    let mut malformed = config.clone();
    malformed.value = FieldValue::F64(1.0);
    let mut wrong_owner = toggle.clone();
    wrong_owner.actor_net_guid = 7;
    let h = rule_rows(
        Build::V1311,
        &fixture,
        &[],
        &[toggle, rule, config, malformed, wrong_owner],
    );
    let Ok(Rule::GameFeatureToggleValues(writes)) = &h.main[0].value else {
        panic!()
    };
    assert_eq!(writes.capacity, 12);
    assert_eq!(writes.edits, [(3, 0), (9, 203)]);
    let Ok(Rule::GameRuleBoolValues(writes)) = &h.main[1].value else {
        panic!()
    };
    assert_eq!(writes.edits, [(17, 7)]);
    assert_eq!(
        h.main[2].value,
        Ok(Rule::GameFeatureFloatConfig {
            index: 30,
            value: 0.625
        })
    );
    assert_eq!(h.main[3].value, Err(rules::Refusal::Payload));
    assert_eq!(h.main[4].value, Err(rules::Refusal::Receiver));
}

fn tuning_schema() -> Snapshot {
    Snapshot {
        guids: vec![
            Guid::new(4, 2, "AbilityTuning"),
            Guid::new(6, 2, "AbilityRadius"),
            Guid::new(129, 0, "/Game/Abilities/TestClass"),
            Guid::new(131, 129, "TestClass_C"),
        ],
        groups: vec![
            Group::new(1, TUNING, 11)
                .field(2, "ReplicatedAbilityTunings", 1_374_206_702)
                .field(3, "AbilityTuningTag", 469_025_759)
                .field(4, "Type", 1_038_463_158)
                .field(5, "BoolValue", 2_934_329_932)
                .field(6, "IntValue", 1_796_445_795)
                .field(7, "FloatValue", 2_892_091_147)
                .field(8, "ClassValue", 542_250_176),
            Group::new(2, "NetworkGameplayTagNodeIndex", 7)
                .field(1, "AbilityTuning.Test.Boolean", 0)
                .field(2, "AbilityTuning.Test.Integer", 0)
                .field(3, "AbilityTuning.Test.Float", 0)
                .field(4, "AbilityTuning.Test.Class", 0)
                .field(5, "Unrelated.Tag", 0),
            Group::new(3, RADIUS, 4).field(2, "RuntimeRadius", 3_152_283_665),
        ],
    }
}

fn tuning(
    tag: u32,
    kind: u64,
    flag: bool,
    integer: u64,
    number: f32,
    class: u32,
) -> Vec<(u32, BitBuf)> {
    vec![
        (3, guid(tag)),
        (4, uint(kind, 3)),
        (5, vec![flag]),
        (6, uint(integer, 32)),
        (7, float(number)),
        (8, guid(class)),
    ]
}

fn tuning_row(bits: BitBuf) -> FieldRecord {
    component(
        4,
        field(2, TUNING, 2, "ReplicatedAbilityTunings", 1_374_206_702),
        bits,
    )
}

#[test]
fn full_and_sparse_tunings_use_the_live_tag_and_class_dictionary() {
    let actors = [open(2, "/Game/Characters/TestAbility.TestAbility_C")];
    let values = [
        tuning(1, 0, true, 0, 0.0, 0),
        tuning(2, 1, false, 13, 0.0, 0),
        tuning(3, 2, false, 0, 2.5, 0),
        tuning(4, 3, false, 0, 0.0, 131),
    ];
    let radius = |n| {
        component(
            6,
            field(2, RADIUS, 2, "RuntimeRadius", 3_152_283_665),
            float(n),
        )
    };
    let fields = [
        tuning_row(dense(&values)),
        tuning_row(array(8, &[(2, values[1].clone()), (6, values[3].clone())])),
        radius(120.5),
        radius(f32::NAN),
    ];
    let h = rule_rows(Build::V1311, &tuning_schema(), &actors, &fields);
    let Ok(Rule::AbilityTunings(all)) = &h.main[0].value else {
        panic!()
    };
    assert_eq!(all.capacity, 4);
    assert_eq!(all.edits[0].1.tag_name, "AbilityTuning.Test.Boolean");
    assert!(all.edits[0].1.values.bool_value);
    assert_eq!(all.edits[1].1.values.int_value, 13);
    assert_eq!(all.edits[2].1.values.float_value, 2.5);
    assert_eq!(all.edits[3].1.values.type_code, 3);
    assert_eq!(all.edits[3].1.values.class_net_guid, 131);
    assert_eq!(
        all.edits[3].1.class_package.as_deref(),
        Some("/Game/Abilities/TestClass")
    );
    let Ok(Rule::AbilityTunings(sparse)) = &h.main[1].value else {
        panic!()
    };
    assert_eq!(sparse.capacity, 8);
    assert_eq!(
        sparse.edits,
        [(2, all.edits[1].1.clone()), (6, all.edits[3].1.clone())]
    );
    // The timeline keeps sparse numeric writes and drops class and tag text
    // from the owned value before either Debug or JSON can expose them.
    let public = vrf_game::timeline::RuleValue::from(h.main[1].value.clone().unwrap());
    let diagnostic = format!("{public:?}");
    assert!(!diagnostic.contains("AbilityTuning.Test"));
    assert!(!diagnostic.contains("TestClass"));
    let vrf_game::timeline::RuleValue::AbilityTunings(array) = public else {
        panic!()
    };
    assert_eq!(array.capacity, 8);
    assert_eq!(
        array.edits,
        [(2, all.edits[1].1.values), (6, all.edits[3].1.values)]
    );
    assert_eq!(h.main[2].value, Ok(Rule::RuntimeRadius(120.5)));
    assert_eq!(h.main[3].value, Err(rules::Refusal::Payload));
}

#[test]
fn missing_tags_cross_type_values_and_invalid_sparse_tuples_are_refused() {
    let actors = [open(2, "/Game/Characters/TestAbility.TestAbility_C")];
    let fields = [
        tuning_row(dense(&[tuning(6, 0, true, 0, 0.0, 0)])),
        tuning_row(dense(&[tuning(5, 0, false, 0, 0.0, 0)])),
        tuning_row(dense(&[tuning(2, 1, true, 9, 0.0, 0)])),
        tuning_row(dense(&[tuning(4, 3, false, 0, 0.0, 133)])),
        tuning_row(array(4, &[(2, tuning(2, 2, false, 9, 1.0, 0))])),
        tuning_row(array(5, &[(2, vec![(3, guid(1)), (4, uint(0, 3))])])),
        tuning_row(array(
            6,
            &[
                (0, tuning(3, 2, false, 0, 1.0, 0)),
                (4, tuning(3, 2, false, 0, 2.0, 0)),
            ],
        )),
    ];
    let h = rule_rows(Build::V1311, &tuning_schema(), &actors, &fields);
    assert_eq!(h.main.len(), fields.len());
    assert!(h.main.iter().all(|row| row.value.is_err()));
}

fn subobject(id: u32) -> Target {
    Target::Subobject {
        id,
        class: id + 1,
        outer: None,
    }
}

fn replay_with_actor(build: Build, defs: &Snapshot, blocks: &BitBuf, checkpoint: bool) -> Vec<u8> {
    let actor = Actor::new(build, 2, 8);
    let mut frame = Frame::new(1.5);
    let mut data = Replay::stored(build);
    if checkpoint {
        frame.bunch(actor.open(spawn(), blocks));
        data.checkpoint(0, 1500, &defs.encode(&frame.encode()));
    } else {
        frame.schema(defs).bunch(actor.open(spawn(), blocks));
        data.data(0, 1500, &frame.encode());
    }
    data.finish()
}

#[test]
fn all_bomb_resource_switches_are_observations_without_a_queue_inference() {
    let build = Build::V1301;
    let mut group = Group::new(1, STATE, 161);
    let mut fields = Vec::new();
    for (slot, name, crc) in [
        (76, "bIsStoreEnabled", 2_088_896_265),
        (77, "bIsInfiniteAbilitiesEnabled", 3_590_220_532),
        (78, "bIsInfiniteAmmoEnabled", 3_676_205_479),
        (79, "bIsInfiniteReserveEnabled", 4_288_421_792),
        (80, "bIsInfiniteMoneyEnabled", 3_556_173_634),
        (81, "bIsIgnoreShoppingRestrictionsEnabled", 1_500_162_287),
        (82, "bIsMatchTimerPaused", 3_295_680_208),
    ] {
        group = group.field(slot, name, crc);
        fields.push((slot, vec![slot != 82]));
    }
    let defs = actor_schema(STATE, vec![group]);
    let block = Actor::new(build, 2, 8).properties(&fields);
    let bytes = replay_with_actor(build, &defs, &block, false);
    let h = rules::read(&bytes).unwrap().value;
    assert_eq!(h.main.len(), 7);
    for (row, flag) in h.main.iter().zip([
        rules::Flag::StoreEnabled,
        rules::Flag::InfiniteAbilities,
        rules::Flag::InfiniteAmmo,
        rules::Flag::InfiniteReserve,
        rules::Flag::InfiniteMoney,
        rules::Flag::IgnoreShoppingRestrictions,
        rules::Flag::MatchTimerPaused,
    ]) {
        assert_eq!(
            row.value,
            Ok(Rule::Flag {
                flag,
                value: flag != rules::Flag::MatchTimerPaused
            })
        );
    }
    let mode = match_flow::read(&bytes).unwrap().value;
    assert_eq!(mode.mode, GameMode::Unknown);
    assert!(!mode.mode_inferred);
}

#[test]
fn swiftplay_flags_counters_and_restore_ids_retain_wire_values() {
    let build = Build::V1311;
    let actor = Actor::new(build, 2, 8);
    let defs = actor_schema(
        SWIFT,
        vec![
            Group::new(1, SWIFT, 142)
                .field(97, "RoundNumber", 3_835_531_187)
                .field(140, "WillResetMoneyNextRound", 1_016_232_885),
        ],
    );
    let block = actor.properties(&[(97, uint(4, 32)), (140, vec![false])]);
    let h = saved::read(&replay_with_actor(build, &defs, &block, true))
        .unwrap()
        .value;
    let rows = &h.checkpoints[0].observations;
    assert_eq!(rows[0].value, Ok(State::RoundNumber(4)));
    assert_eq!(rows[1].value, Ok(State::WillResetMoneyNextRound(false)));
    let character = "/Game/Characters/Sarge/Sarge_PC.Sarge_PC_C";
    let defs = actor_schema(
        character,
        vec![Group::new(1, character, 62).field(51, "NumResetsForRespawn", 1_094_152_307)],
    );
    let block = actor.properties(&[(51, uint(23, 32))]);
    let h = saved::read(&replay_with_actor(build, &defs, &block, true))
        .unwrap()
        .value;
    assert_eq!(
        h.checkpoints[0].observations[0].value,
        Ok(State::NumResetsForRespawn(23))
    );
    assert_eq!(
        h.checkpoints[0].observations[0]
            .position
            .source
            .actor_net_guid,
        8
    );

    let mut defs = actor_schema(
        STATE,
        vec![
            Group::new(1, RESTORE, 6)
                .field(2, "SavedSnapshotIDs", 755_671_117)
                .field(3, "SavedSnapshotIDs", 2_612_986_043),
        ],
    );
    defs.guids.extend([
        Guid::new(10, 8, "RoundRestoreManager"),
        Guid::new(11, 0, RESTORE),
    ]);
    let update = array(8, &[(6, vec![(3, uint(u32::MAX.into(), 32))])]);
    for build in [Build::V1304, Build::V1311] {
        let block =
            Actor::new(build, 2, 8).block(subobject(10), true, &layout(&[(2, update.clone())]));
        for checkpoint in [false, true] {
            let h = saved::read(&replay_with_actor(build, &defs, &block, checkpoint))
                .unwrap()
                .value;
            let rows = if checkpoint {
                &h.checkpoints[0].observations
            } else {
                &h.main
            };
            let Ok(State::SavedSnapshotIds(ids)) = &rows[0].value else {
                panic!()
            };
            assert_eq!(ids.capacity, 8);
            assert_eq!(ids.edits, [(6, -1)]);
        }
    }
}

#[test]
fn enablement_keeps_absent_members_separate_from_explicit_false_and_null() {
    let mut defs = actor_schema(
        MANAGER,
        vec![
            Group::new(1, GHOST, 7)
                .field(2, "EnabledForPlayerList", 2_834_432_806)
                .field(3, "Player", 3_577_277_474)
                .field(4, "bIsEnabled", 2_965_557_812),
        ],
    );
    defs.guids.extend([
        Guid::new(10, 8, "GhostInputModifier"),
        Guid::new(11, 0, GHOST),
    ]);
    let data = array(
        8,
        &[
            (1, vec![(3, guid(14)), (4, vec![false])]),
            (4, vec![(3, guid(0))]),
            (6, vec![(4, vec![true])]),
        ],
    );
    for build in [Build::V1300, Build::V1311] {
        let block =
            Actor::new(build, 2, 8).block(subobject(10), true, &layout(&[(2, data.clone())]));
        let h = rules::read(&replay_with_actor(build, &defs, &block, true))
            .unwrap()
            .value;
        assert!(h.main.is_empty());
        let Ok(Rule::EnabledForPlayerList { modifier, players }) =
            &h.checkpoints[0].observations[0].value
        else {
            panic!()
        };
        assert_eq!(*modifier, rules::Modifier::GhostInput);
        assert_eq!(players.capacity, 8);
        let writes: Vec<_> = players
            .edits
            .iter()
            .map(|(i, v)| (*i, v.player_net_guid, v.enabled))
            .collect();
        assert_eq!(
            writes,
            [
                (1, Some(14), Some(false)),
                (4, Some(0), None),
                (6, None, Some(true))
            ]
        );
    }
}

pub(super) fn modifier_replay(extra_group: bool) -> Vec<u8> {
    let build = Build::V1301;
    let actor = Actor::new(build, 2, 8);
    let choices = "/Game/GameModes/Modifiers/CharacterChangeModifier.CharacterChangeModifier_C";
    let trigger = "/Game/GameModes/Modifiers/EndGamePhaseModifier.EndGamePhaseModifier_C";
    let base = "/Game/GameModes/Modifiers";
    let value = "ClientNotifyValueChanged";
    let parameters = |id, stem| {
        Group::new(id, format!("{base}/{stem}.{stem}_C:{value}"), 3)
            .field(0, "CallingPlayer", 1_044_773_357)
            .field(1, "NewValue", 2_686_166_430)
    };
    let mut defs = actor_schema(
        MANAGER,
        vec![
            Group::cache(1, GHOST, 1).field(0, value, 1_213_481_835),
            Group::cache(2, choices, 1).field(0, value, 1_213_481_835),
            Group::cache(3, trigger, 1).field(0, "ClientNotifyTriggered", 1_660_444_784),
            parameters(4, "BaseBoolInputModifier"),
            parameters(5, "BaseBoolModifier"),
            Group::new(
                6,
                format!("{base}/BaseChoicesModifier.BaseChoicesModifier_C:{value}"),
                3,
            )
            .field(0, "CallingPlayer", 1_044_773_357)
            .field(1, "SelectedDisplayName", 1_039_992_496),
            Group::new(
                7,
                format!("{base}/BaseTriggerModifier.BaseTriggerModifier_C:ClientNotifyTriggered"),
                2,
            )
            .field(0, "CallingPlayer", 1_044_773_357),
        ],
    );
    if extra_group {
        defs.groups.push(parameters(8, "Other"));
    }
    for (id, class, name) in [
        (10, GHOST, "GhostInputModifier"),
        (12, choices, "CharacterChangeModifier"),
        (14, trigger, "EndGamePhaseModifier"),
    ] {
        defs.guids
            .extend([Guid::new(id, 8, name), Guid::new(id + 1, 0, class)]);
    }
    let mut blocks = actor.block(
        subobject(10),
        false,
        &calls(
            1,
            &[
                (0, layout(&[(0, guid(42))])),
                (0, layout(&[(0, guid(42)), (1, vec![false])])),
            ],
        ),
    );
    let mut selected = BitBuf::new();
    let table = "/Game/Example/Selections.Selections";
    selected
        .u32(0)
        .u8(11)
        .bit(false)
        .fstring(table)
        .i32(0)
        .fstring(&"X".repeat(67 - table.len()));
    blocks.extend(actor.block(
        subobject(12),
        false,
        &calls(1, &[(0, layout(&[(0, guid(42)), (1, selected)]))]),
    ));
    blocks.extend(actor.block(
        subobject(14),
        false,
        &calls(1, &[(0, layout(&[(0, guid(42))]))]),
    ));
    replay_with_actor(build, &defs, &blocks, false)
}

#[test]
fn notifications_use_complete_calls_including_inherited_parameter_checks() {
    use rules::Change;
    let h = rules::read(&modifier_replay(false)).unwrap().value;
    assert_eq!(h.main.len(), 4);
    let calls: Vec<_> = h
        .main
        .iter()
        .map(|row| {
            let Ok(Rule::Notification(call)) = &row.value else {
                panic!("{row:?}")
            };
            assert_eq!(call.calling_player_net_guid, 42);
            &call.change
        })
        .collect();
    assert_eq!(*calls[0], Change::Boolean(None));
    assert_eq!(*calls[1], Change::Boolean(Some(false)));
    assert!(matches!(calls[2], Change::Choice(_)));
    assert_eq!(*calls[3], Change::Triggered);
    let h = rules::read(&modifier_replay(true)).unwrap().value;
    assert!(
        h.main[..3]
            .iter()
            .all(|row| row.value == Err(rules::Refusal::Wire))
    );
    assert!(matches!(h.main[3].value, Ok(Rule::Notification(_))));
}

#[test]
fn interrupted_mixed_or_skipped_checkpoint_reads_cannot_look_complete() {
    use saved::Error;
    let bytes = skirmish_replay(872_622_565, 3_383_395_063);
    let mut skipped = saved::Builder::default();
    let end = ReplayReader::default().read(&bytes, &mut skipped).unwrap();
    assert_eq!(skipped.finish(&end), Err(Error::Incomplete));

    for fault in 0..6 {
        let mut builder = saved::Builder::default();
        let mut failed = false;
        let expected = if fault == 0 {
            Error::Clock
        } else {
            Error::Incomplete
        };
        let end = ReplayReader::new(builder.requirements())
            .read(&bytes, &mut |event: ReplayEvent<'_>| {
                let result = match event {
                    ReplayEvent::Checkpoint(CheckpointEvent::Summary(end)) if !failed => {
                        failed = true;
                        let mut changed = end.clone();
                        match fault {
                            0 => changed.non_finite_frame_times = 1,
                            1 => changed.field_rows += 1,
                            2 => changed.metadata.identity.checkpoint_id = "different".into(),
                            3 => changed.metadata.identity.checkpoint_index += 1,
                            4 => changed.metadata.time1 += 1,
                            _ => changed.metadata.time2 += 1,
                        }
                        builder
                            .observe(&ReplayEvent::Checkpoint(CheckpointEvent::Summary(&changed)))
                    }
                    _ => builder.observe(&event),
                };
                assert_eq!(result, if failed { Err(expected) } else { Ok(()) });
                Ok::<_, ()>(())
            })
            .unwrap();
        assert!(failed);
        assert_eq!(builder.finish(&end), Err(expected));
    }
}

#[test]
fn wire_selection_and_cumulative_counts_are_required_even_when_no_calls_succeed() {
    let mut builder = rules::Builder::default();
    let options = builder.requirements();
    assert_eq!(options.checkpoints(), CheckpointMode::Include);
    assert_eq!(
        options.routes(),
        Routes::only(&[Route::AbilityTunings, Route::DeclaredRpc])
    );
    let end = summary(options.routes());
    builder
        .observe(&ReplayEvent::Metadata(&end.metadata))
        .unwrap();
    assert_eq!(
        builder.observe(&ReplayEvent::Records(ReplayRecords::default())),
        Err(rules::Error::MissingWire)
    );
    assert_eq!(builder.finish(&end), Err(rules::Error::MissingWire));

    let mut builder = rules::Builder::default();
    let mut end = ReplayReader::new(options)
        .read(&modifier_replay(false), &mut builder)
        .unwrap();
    end.wire_counts
        .as_mut()
        .unwrap()
        .get_mut(Route::DeclaredRpc)
        .observed += 1;
    assert_eq!(builder.finish(&end), Err(rules::Error::Incomplete));
}

#[test]
fn measured_ghost_arguments_do_not_imply_a_complete_call_on_global_1311() {
    let build = Build::V1311;
    let actor = Actor::new(build, 2, 8);
    let mut defs = actor_schema(MANAGER, vec![
        Group::cache(1, GHOST, 1).field(0, "ClientNotifyValueChanged", 1_213_481_835),
        Group::new(2, "/Game/GameModes/Modifiers/BaseBoolInputModifier.BaseBoolInputModifier_C:ClientNotifyValueChanged", 3)
            .field(0, "CallingPlayer", 1_044_773_357)
            .field(1, "NewValue", 2_686_166_430),
    ]);
    defs.guids.extend([
        Guid::new(10, 8, "GhostInputModifier"),
        Guid::new(11, 0, GHOST),
    ]);
    let block = actor.block(
        subobject(10),
        false,
        &calls(1, &[(0, layout(&[(0, guid(258)), (1, vec![true])]))]),
    );
    let h = rules::read(&replay_with_actor(build, &defs, &block, false))
        .unwrap()
        .value;
    assert_eq!(h.main.len(), 2);
    for (row, argument) in h.main.iter().zip([
        rules::Argument::CallingPlayer(258),
        rules::Argument::NewValue(true),
    ]) {
        assert_eq!(
            row.value,
            Ok(Rule::ModifierArgument {
                modifier: rules::Modifier::GhostInput,
                argument
            })
        );
    }
}

#[test]
fn scoped_declarations_and_counter_owners_fail_closed() {
    let actor = Actor::new(Build::V1311, 2, 8);
    let wrong = "/Game/Characters/Test/Test_PC.Test_PC_C";
    let defs = actor_schema(
        wrong,
        vec![Group::new(1, wrong, 62).field(51, "NumResetsForRespawn", 1_094_152_307)],
    );
    let block = actor.properties(&[(51, uint(1, 32))]);
    let h = saved::read(&replay_with_actor(Build::V1311, &defs, &block, true))
        .unwrap()
        .value;
    assert_eq!(
        h.checkpoints[0].observations[0].value,
        Err(saved::Refusal::Scope)
    );

    let defs = actor_schema(
        STATE,
        vec![
            Group::new(1, STATE, 142)
                .field(26, "ElapsedTime", 1_053_591_435)
                .field(97, "RoundNumber", 3_835_531_187)
                .field(113, "RoundNumber", 2_135_048_269),
        ],
    );
    let block = actor.properties(&[(26, uint(1, 31)), (97, uint(0, 32)), (113, uint(27, 32))]);
    let h = saved::read(&replay_with_actor(Build::V1311, &defs, &block, true))
        .unwrap()
        .value;
    let rows = &h.checkpoints[0].observations;
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].value, Err(saved::Refusal::Payload));
    assert_eq!(rows[1].value, Ok(State::RoundNumber(0)));
}

fn seek(
    index: u32,
    options: vrf_engine::ReadOptions,
    visit: &mut vrf_game::CheckpointVisitor<'_, saved::Error>,
) -> Result<vrf_engine::CheckpointSummary, vrf_engine::ReadError<saved::Error>> {
    let mut selected = false;
    let mut result = None;
    let mut offset = 0;
    let bytes = skirmish_replay(872_622_565, 3_383_395_063);
    ReplayReader::new(options).read(&bytes, &mut |event: ReplayEvent<'_>| {
        if let ReplayEvent::Checkpoint(part) = event {
            if let CheckpointEvent::Metadata(meta) = part {
                selected = meta.identity.checkpoint_index == index;
            }
            if selected {
                if let CheckpointEvent::Records {
                    checkpoint,
                    records,
                    blocks,
                } = part
                {
                    // The seek driver uses local offsets even for index > 0.
                    let mut local = blocks.to_vec();
                    for block in &mut local {
                        block.field_row_start -= offset;
                    }
                    return visit(CheckpointEvent::Records {
                        checkpoint,
                        records,
                        blocks: &local,
                    });
                }
                if let CheckpointEvent::Summary(end) = part {
                    result = Some(end.clone());
                }
                visit(part)?;
            } else if let CheckpointEvent::Summary(end) = part {
                offset += end.field_rows;
            }
        }
        Ok(())
    })?;
    Ok(result.unwrap())
}

#[test]
fn indexed_reads_use_only_one_snapshot_and_local_ordinals() {
    use vrf_engine::ReadError;
    let branch = Build::V1311.branch();
    let (state, end) = saved::read_checkpoint(branch, 2, seek).unwrap();
    assert_eq!(state.checkpoint_index, 2);
    assert_eq!(state.fields, 0..end.field_rows);
    assert_eq!(state.time_ms, 2200);
    assert_eq!(state.frame_time_ms, Some(2000));
    assert_eq!(state.observations[0].position.field_row_ordinal, 0);
    assert_eq!(state.observations[1].value, Ok(State::RoundNumber(5)));
    let (rules, _) = rules::read_checkpoint(branch, 2, seek).unwrap();
    assert_eq!(rules.fields, state.fields);
    assert_eq!(rules.observations[0].position.field_row_ordinal, 1);
    let (empty, _) = saved::read_checkpoint(branch, 1, seek).unwrap();
    assert!(empty.observations.is_empty());
    assert_eq!(empty.fields, 0..0);
    assert_eq!(empty.frame_time_ms, None);

    let mixed = saved::read_checkpoint(branch, 1, |_, opts, visit| seek(2, opts, visit));
    assert!(matches!(
        mixed,
        Err(ReadError::Consumer(saved::Error::Incomplete))
    ));
    let changed = saved::read_checkpoint(branch, 2, |i, opts, visit| {
        let mut end = seek(i, opts, visit)?;
        end.metadata.time1 += 1;
        Ok(end)
    });
    assert!(matches!(
        changed,
        Err(ReadError::Consumer(saved::Error::Incomplete))
    ));
    let repeated = saved::read_checkpoint(branch, 2, |i, opts, visit| {
        let end = seek(i, opts, visit)?;
        let _ = visit(CheckpointEvent::Summary(&end));
        Ok(end)
    });
    assert!(matches!(
        repeated,
        Err(ReadError::Consumer(saved::Error::Incomplete))
    ));
    let unknown = rules::read_checkpoint("unmeasured", 0, seek);
    assert!(matches!(
        unknown,
        Err(ReadError::Consumer(saved::Error::Unsupported))
    ));
}

#[test]
fn saved_rows_require_their_original_block_and_checkpoint() {
    for fault in 0..5 {
        let result = saved::read_checkpoint(Build::V1311.branch(), 0, |i, opts, visit| {
            seek(i, opts, &mut |part| {
                let CheckpointEvent::Records {
                    checkpoint,
                    records,
                    blocks,
                } = part
                else {
                    return visit(part);
                };
                let mut blocks = blocks.to_vec();
                if let Some(first) = blocks.first_mut() {
                    match fault {
                        0 => first.field_row_start += 1,
                        1 => first.field_row_count += 1,
                        2 => first.checkpoint.checkpoint_index += 1,
                        3 => first.actor_net_guid += 2,
                        _ => first.block_index += 1,
                    }
                }
                visit(CheckpointEvent::Records {
                    checkpoint,
                    records,
                    blocks: &blocks,
                })
            })
        });
        assert!(matches!(
            result,
            Err(vrf_engine::ReadError::Consumer(saved::Error::Incomplete))
        ));
    }
}

#[test]
fn checkpoint_words_and_live_settings_never_fill_an_empty_stream() {
    let build = Build::V1311;
    let actor = Actor::new(build, 2, 8);
    let defs = actor_schema(
        STATE,
        vec![
            Group::new(1, STATE, 142)
                .field(65, "bIsStoreEnabled", 2_088_896_265)
                .field(97, "RoundNumber", 3_835_531_187),
        ],
    );
    let store = actor.properties(&[(65, vec![true])]);
    let live = Frame::new(1.0)
        .schema(&defs)
        .bunch(actor.open(spawn(), &store))
        .encode();
    let round = actor.properties(&[(97, uint(1, 32))]);
    let cp = Frame::new(2.0).bunch(actor.open(spawn(), &round)).encode();
    let mut replay = Replay::stored(build);
    replay
        .data(0, 1000, &live)
        .checkpoint(0, 2000, &defs.encode(&cp));
    let bytes = replay.finish();
    let state = saved::read(&bytes).unwrap().value;
    assert!(state.main.is_empty());
    assert_eq!(
        state.checkpoints[0].observations[0].value,
        Ok(State::RoundNumber(1))
    );
    let settings = rules::read(&bytes).unwrap().value;
    assert_eq!(
        settings.main[0].value,
        Ok(Rule::Flag {
            flag: rules::Flag::StoreEnabled,
            value: true
        })
    );
    assert!(settings.checkpoints[0].observations.is_empty());
    assert_eq!(settings.checkpoints[0].fields, 0..1);
}
