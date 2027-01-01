#![forbid(unsafe_code)]

use super::{
    Builder, Category, CountFront, Cursor, EventMask, Payload, Tag, read_timeline,
    read_timeline_partial, read_timeline_reader,
};
use crate::{
    awards_resource_seed as awards, regions_melee_perf, rules_saved_skirmish as rules,
    world_use_physics,
};
use vrf_engine::{CheckpointMode, ReadError, ReplayReader};
use vrf_game::{
    RecordProvenance, interactions, loadout_state, melee, performance, physics_forces,
    random_state, recognition, regions, rules_tuning, saved_state,
    timeline::{Error, RuleChange, RuleValue},
    world_clock,
};
use vrf_testkit::{Build, Replay, event::EventKind};

#[test]
fn registry_and_presets_keep_the_original_bit_and_tag_coordinates() {
    assert_eq!(Category::ALL.len(), 34);
    assert_eq!(EventMask::ALL.bits(), 0x7f_ffff);
    assert_eq!(EventMask::EXTENDED.bits(), 0x3_ff80_0000);
    assert_eq!(EventMask::EVERYTHING.bits(), 0x3_ffff_ffff);
    assert_eq!(EventMask::EXTENDED_ALL, EventMask::EVERYTHING);
    assert_eq!(EventMask::ALL | EventMask::EXTENDED, EventMask::EVERYTHING);
    assert_eq!(EventMask::ALL & EventMask::EXTENDED, EventMask::NONE);
    assert_eq!(EventMask::checked(1 << 34), None);
    assert_eq!(EventMask::checked(1 << 34 | 1), None);
    let added = [
        (
            EventMask::REGIONS,
            Category::Regions,
            Tag::RegionObservation,
        ),
        (EventMask::MELEE, Category::Melee, Tag::MeleeImpact),
        (
            EventMask::PERFORMANCE,
            Category::Performance,
            Tag::PerformanceReading,
        ),
        (
            EventMask::RULES_TUNING,
            Category::RulesTuning,
            Tag::RuleObservation,
        ),
        (
            EventMask::SAVED_STATE,
            Category::SavedState,
            Tag::SavedStateObservation,
        ),
        (
            EventMask::WORLD_CLOCK,
            Category::WorldClock,
            Tag::WorldClockEvent,
        ),
        (
            EventMask::INTERACTIONS,
            Category::Interactions,
            Tag::InteractionEvent,
        ),
        (
            EventMask::PHYSICS_FORCES,
            Category::PhysicsForces,
            Tag::PhysicsForceEvent,
        ),
        (
            EventMask::RECOGNITION,
            Category::Recognition,
            Tag::RecognitionObservation,
        ),
        (
            EventMask::LOADOUT_STATE,
            Category::LoadoutState,
            Tag::LoadoutWrite,
        ),
        (
            EventMask::RANDOM_STATE,
            Category::RandomState,
            Tag::RandomStateChange,
        ),
    ];
    for (i, (mask, category, tag)) in added.into_iter().enumerate() {
        assert_eq!(mask.bits(), 1 << (23 + i));
        assert_eq!(Category::ALL[23 + i], category);
        assert_eq!(category.mask(), mask);
        assert_eq!(EventMask::checked(mask.bits()), Some(mask));
        assert_eq!(tag.category(), category);
        assert_eq!(tag as usize, 44 + i);
        assert_eq!(
            Builder::new(mask).requirements().checkpoints(),
            CheckpointMode::Skip
        );
    }
}

#[test]
fn names_select_exact_masks_and_reject_ambiguous_csv() {
    assert_eq!("all".parse(), Ok(EventMask::ALL));
    assert_eq!("everything".parse(), Ok(EventMask::EVERYTHING));
    for &category in Category::ALL {
        assert_eq!(category.as_str().parse(), Ok(category.mask()));
    }
    assert_eq!(
        " RANDOM_STATE, rules_tuning ,pings".parse(),
        Ok(EventMask::RANDOM_STATE | EventMask::RULES_TUNING | EventMask::PINGS)
    );
    for selection in [
        "",
        " ",
        "a",
        "gameplay,",
        ",melee",
        "regions,,melee",
        "random_state,Random_state",
        "world_clock,all",
        "everything,regions",
    ] {
        assert!(selection.parse::<EventMask>().is_err(), "{selection:?}");
    }
}

#[test]
fn positive_extended_histories_are_invariant_under_selection() {
    let [clock, interactions, forces] = world_use_physics::timeline_replays();
    let cases: &[(Vec<u8>, &[Category])] = &[
        (
            regions_melee_perf::combined(),
            &[Category::Regions, Category::Melee, Category::Performance],
        ),
        (
            rules::skirmish_replay(872_622_565, 3_383_395_063),
            &[Category::RulesTuning, Category::SavedState],
        ),
        (clock, &[Category::WorldClock]),
        (interactions, &[Category::Interactions]),
        (forces, &[Category::PhysicsForces]),
        (awards::champions(888_164_233, 2), &[Category::Recognition]),
        (awards::loadout_replay(), &[Category::LoadoutState]),
        (awards::seed_replay(987_654_321), &[Category::RandomState]),
    ];
    let mut covered = EventMask::NONE;
    for (bytes, categories) in cases {
        let all = read_timeline(bytes, EventMask::EVERYTHING).unwrap();
        let mut input = CountFront {
            inner: Cursor::new(bytes),
            starts: 0,
        };
        assert_eq!(
            read_timeline_reader(&mut input, EventMask::EVERYTHING).unwrap(),
            all
        );
        assert_eq!(input.starts, 1);
        let partial = read_timeline_partial(bytes, EventMask::EVERYTHING).unwrap();
        assert!(partial.refusals.is_empty());
        assert_eq!(partial.timeline, all);
        assert!(
            all.events
                .windows(2)
                .all(|pair| pair[0].key() < pair[1].key())
        );
        let json = all.to_json();
        assert!(
            json.is_ascii() && json.starts_with(r#"{"schema_version":2,"#) && json.ends_with('\n')
        );
        let extended = read_timeline(bytes, EventMask::EXTENDED).unwrap();
        let debug = format!("{extended:?}");
        for marker in [
            "987654321",
            "aaaaaaaaaaaa",
            "/Game/",
            "/Script/",
            "checkpoint_id",
            "AuthInitialRandomSeed",
        ] {
            assert!(!json.contains(marker), "{marker:?}");
            assert!(!debug.contains(marker), "{marker:?}");
        }
        for &category in *categories {
            covered |= category.mask();
            assert_ne!(all.counts[&category], 0, "{category:?}");
            for &other in Category::ALL {
                let mask = category.mask() | other.mask();
                let selected = read_timeline(bytes, mask).unwrap();
                assert_eq!(selected.counts[&category], all.counts[&category]);
                assert_eq!(selected.counts[&other], all.counts[&other]);
                assert!(
                    selected.events.iter().eq(all
                        .events
                        .iter()
                        .filter(|e| mask.contains(e.category().mask()))),
                    "{category:?} with {other:?}"
                );
            }
        }
        for selected in [read_timeline(bytes, EventMask::ALL).unwrap(), extended] {
            let mask = selected.enabled;
            assert!(
                selected.events.iter().eq(all
                    .events
                    .iter()
                    .filter(|e| mask.contains(e.category().mask())))
            );
        }
    }
    assert_eq!(covered, EventMask::EXTENDED);
}

#[test]
fn main_stream_observers_keep_the_standalone_payloads_and_coordinates() {
    fn check<T>(
        bytes: Vec<u8>,
        category: Category,
        standalone: impl FnOnce(&[u8]) -> Vec<T>,
        expected: impl Fn(T) -> (RecordProvenance, Payload),
    ) {
        let rows = standalone(&bytes);
        let mut report = read_timeline(&bytes, category.mask()).unwrap();
        assert!(!rows.is_empty());
        assert_eq!(report.events.len(), rows.len());
        report.events.sort_unstable_by_key(|e| e.sequence);
        for (index, (event, row)) in report.events.into_iter().zip(rows).enumerate() {
            let (source, payload) = expected(row);
            assert_eq!(event.sequence, index as u64);
            assert_eq!(event.time_ms, source.time_ms);
            assert_eq!(event.packet_id, source.packet_id);
            assert_eq!(event.payload, payload);
        }
    }

    let [clock, uses, forces] = world_use_physics::timeline_replays();
    check(
        regions_melee_perf::combined(),
        Category::Melee,
        |bytes| melee::read(bytes).unwrap().value.impacts,
        |row| (row.source, Payload::MeleeImpact(Box::new(row))),
    );
    check(
        clock,
        Category::WorldClock,
        |bytes| world_clock::read(bytes).unwrap().value.events,
        |row| (row.position.source, Payload::WorldClockEvent(row)),
    );
    check(
        uses,
        Category::Interactions,
        |bytes| interactions::read(bytes).unwrap().value.events,
        |row| (row.position.source, Payload::InteractionEvent(row)),
    );
    check(
        forces,
        Category::PhysicsForces,
        |bytes| physics_forces::read(bytes).unwrap().value.events,
        |row| (row.position.source, Payload::PhysicsForceEvent(row)),
    );
    check(
        awards::champions(888_164_233, 2),
        Category::Recognition,
        |bytes| recognition::read(bytes).unwrap().value.observations,
        |row| (row.position.source, Payload::RecognitionObservation(row)),
    );
    check(
        awards::loadout_replay(),
        Category::LoadoutState,
        |bytes| loadout_state::read(bytes).unwrap().value.writes,
        |row| (row.position.source, Payload::LoadoutWrite(Box::new(row))),
    );
    check(
        awards::seed_replay(987_654_321),
        Category::RandomState,
        |bytes| random_state::read(bytes).unwrap().value.writes,
        |row| (row.position.source, Payload::RandomStateChange(row)),
    );
}

#[test]
fn standalone_snapshots_never_advance_main_sequences_or_supply_rows() {
    for options in [
        regions::Builder::default().requirements(),
        performance::Builder::default().requirements(),
        rules_tuning::Builder::default().requirements(),
        saved_state::Builder::default().requirements(),
    ] {
        assert_eq!(options.checkpoints(), CheckpointMode::Include);
    }
    let mask = EventMask::REGIONS
        | EventMask::PERFORMANCE
        | EventMask::RULES_TUNING
        | EventMask::SAVED_STATE;
    for bytes in [
        regions_melee_perf::combined(),
        rules::skirmish_replay(872_622_565, 3_383_395_063),
    ] {
        let report = read_timeline(&bytes, mask).unwrap();
        let regions = regions::read(&bytes).unwrap().value;
        let performance = performance::read(&bytes).unwrap().value;
        let rules = rules_tuning::read(&bytes).unwrap().value;
        let saved = saved_state::read(&bytes).unwrap().value;
        assert!(!saved.checkpoints.is_empty());
        assert_eq!(report.counts[&Category::Regions], regions.main().count());
        assert_eq!(
            report.counts[&Category::Performance],
            performance.main().count()
        );
        assert_eq!(report.counts[&Category::RulesTuning], rules.main.len());
        assert_eq!(report.counts[&Category::SavedState], saved.main.len());
        for event in &report.events {
            let index = event.sequence as usize;
            let source = match &event.payload {
                Payload::RegionObservation(r) => {
                    assert_eq!(Some(r), regions.main().nth(index));
                    r.source
                }
                Payload::PerformanceReading(r) => {
                    assert_eq!(Some(r), performance.main().nth(index));
                    r.source
                }
                Payload::RuleObservation(r) => {
                    let original = &rules.main[index];
                    assert_eq!(r.position, original.position);
                    assert_eq!(r.field, original.field);
                    assert_eq!(r.value, original.value.clone().map(Into::into));
                    r.position.source
                }
                Payload::SavedStateObservation(r) => {
                    assert_eq!(r, &saved.main[index]);
                    r.position.source
                }
                _ => panic!("unexpected category"),
            };
            assert_eq!(
                (event.time_ms, event.packet_id),
                (source.time_ms, source.packet_id)
            );
        }
        let builder = Builder::new(mask);
        let reader = ReplayReader::new(
            builder
                .requirements()
                .with_checkpoints(CheckpointMode::Include),
        );
        assert!(matches!(
            reader.project(&bytes, builder),
            Err(ReadError::Consumer(Error::Projection { .. }))
        ));
        #[cfg(not(target_arch = "wasm32"))]
        {
            let dir = vrf_testkit::TestDir::temp();
            let path = dir.join("timeline");
            std::fs::write(&path, &bytes).unwrap();
            assert_eq!(
                vrf_game::timeline::read_timeline_path(path, mask).unwrap(),
                report
            );
        }
    }
}

#[test]
fn a_rule_choice_keeps_the_observation_without_replay_text() {
    let bytes = rules::modifier_replay(false);
    let report = read_timeline(&bytes, EventMask::RULES_TUNING).unwrap();
    assert_eq!(report.events.len(), 4);
    let Payload::RuleObservation(row) = &report.events[2].payload else {
        panic!()
    };
    assert!(matches!(
        row.value,
        Ok(RuleValue::Notification {
            change: RuleChange::Choice,
            ..
        })
    ));
    assert!(report.to_json().contains(r#""change":"choice""#));
    for text in [report.to_json(), format!("{report:?}")] {
        assert!(!text.contains("Selections"));
        assert!(!text.contains("XXXX"));
    }
}

#[test]
fn an_extended_refusal_is_local_to_its_observer() {
    let mut input = Replay::new(Build::V1311);
    input
        .event(&EventKind::RoundStarted(0).at(10))
        .event(&EventKind::RoundStarted(1).at(10));
    let bytes = input.finish();
    let working = EventMask::GAMEPLAY | EventMask::PERFORMANCE | EventMask::RANDOM_STATE;
    let mask = working | EventMask::REGIONS | EventMask::MELEE;
    let partial = read_timeline_partial(&bytes, mask).unwrap();
    assert_eq!(
        partial
            .refusals
            .iter()
            .map(|r| r.category)
            .collect::<Vec<_>>(),
        [Category::Regions, Category::Melee]
    );
    assert_eq!(partial.timeline, read_timeline(&bytes, working).unwrap());
}
