#![forbid(unsafe_code)]

#[path = "timeline/extended.rs"]
mod extended;

use super::{phase_packet, support};
use std::io::{self, Cursor, Read, Seek, SeekFrom};
use vrf_engine::{
    CheckpointMode, MovementMode, ReadError, RecordSink, ReplayEvent, ReplayRecords, ReplayVisitor,
    Route, Routes,
};
use vrf_game::{
    agent_mechanics,
    classes::Agent,
    gadgets,
    timeline::{
        Builder, Category, Error, EventMask, NO_PACKET, Payload, Tag, read_timeline,
        read_timeline_partial, read_timeline_partial_reader, read_timeline_reader,
    },
};
use vrf_records::MovementRecord;
use vrf_testkit::{
    Build, Replay,
    actor::{Actor, Spawn},
    event::EventKind,
    frame::Frame,
    schema::{Group, Guid, Snapshot},
};

fn mixed() -> Vec<u8> {
    let package = "/Game/Characters/Sarge/S0/Ability_SpeedStim/GameObject_Sarge_E_SpeedStim";
    let class = format!("{package}.GameObject_Sarge_E_SpeedStim_C");
    let schema = Snapshot {
        guids: vec![
            Guid::new(3, 0, package),
            Guid::new(5, 3, "Default__GameObject_Sarge_E_SpeedStim_C"),
        ],
        groups: vec![Group::cache(1, &class, 1).field(0, "OnActivateDropPod", 1_483_478_136)],
    };
    let actor = Actor::new(Build::V1311, 2, 8);
    let calls = actor.calls(1, &[(0, vec![]), (0, vec![])]);
    let spawn = Spawn {
        archetype: 5,
        ..Spawn::default()
    };
    let data = Frame::new(1.25)
        .schema(&schema)
        .bunch(actor.open(Some(spawn), &calls))
        .encode();
    let mut replay = Replay::new(Build::V1311);
    replay
        .data(1250, 1250, &data)
        .checkpoint(0, 1250, &[0; 5])
        .event(&EventKind::RoundStarted(0).at(1250));
    replay.finish()
}

#[test]
fn legacy_all_is_byte_stable() {
    // Synthetic mixed replay, captured before adding the opt-in histories.
    assert_eq!(EventMask::ALL.bits(), 0x7f_ffff);
    let report = read_timeline(&mixed(), EventMask::ALL).unwrap();
    assert_eq!(report.to_json(), include_str!("timeline/legacy.json"));
}

#[test]
fn masks_compose_routes_without_activating_hidden_outputs() {
    let options = |mask| Builder::new(mask).requirements();
    let empty = options(EventMask::NONE);
    assert_eq!(empty.checkpoints(), CheckpointMode::Skip);
    assert_eq!(empty.movement(), MovementMode::Counts);
    assert_eq!(empty.routes(), Routes::NONE);
    assert_eq!(options(EventMask::CROSSHAIR), empty);
    assert_eq!(options(EventMask::MECHANICS).movement(), MovementMode::Rows);
    let both = options(EventMask::PINGS | EventMask::ZOOM);
    assert_eq!(
        both.routes(),
        Routes::only(&[Route::HaloAction, Route::ZoomTransition])
    );
    assert_eq!(both.movement(), MovementMode::Counts);
    let all = options(EventMask::ALL);
    assert!(all.routes().groups_rpc_arguments());
    assert!(all.routes().contains(Route::LocationPlay));
    assert_eq!(all.movement(), MovementMode::Rows);
    let mut union = EventMask::NONE;
    let mut routes = Routes::NONE;
    for &category in Category::ALL {
        let bit = category.mask();
        assert_eq!(bit.bits().count_ones(), 1);
        assert!(!union.intersects(bit));
        union |= bit;
        routes = routes.union(options(bit).routes());
    }
    let everything = options(EventMask::EVERYTHING);
    assert_eq!(everything.checkpoints(), CheckpointMode::Skip);
    assert!(everything.routes().contains(Route::MeleeImpact));
    assert!(everything.routes().contains(Route::AbilityTunings));
    assert_eq!(routes, everything.routes());
    assert_eq!(union, EventMask::EVERYTHING);
    assert_eq!(EventMask::checked(union.bits()), Some(union));
    assert_eq!(EventMask::checked(1 << 63), None);
    assert_eq!(
        union - EventMask::WORLD,
        union - EventMask::DOORS - EventMask::INTERACTABLES
    );
}

#[test]
fn native_disorder_equal_times_and_repetitions_use_actual_coordinates() {
    let mut file = Replay::new(Build::V1311);
    file.event(&EventKind::SpikeDefused.at(2000))
        .event(&EventKind::SpikePlanted.at(1000))
        .data(0, 1000, &phase_packet(&[3, 3], false))
        .event(&EventKind::RoundStarted(0).at(300));
    let bytes = file.finish();
    let report = read_timeline(&bytes, EventMask::GAMEPLAY).unwrap();
    let keys: Vec<_> = report.events.iter().map(|e| e.key()).collect();
    assert_eq!(
        keys,
        [
            (300, NO_PACKET, 0, 4),
            (1000, 0, 0, 2),
            (1000, 0, 0, 3),
            (1000, NO_PACKET, 0, 1),
            (2000, NO_PACKET, 0, 0),
        ]
    );
    assert_eq!(report.counts[&Category::Gameplay], 5);
    let mut rows = Vec::new();
    vrf_game::stream(&bytes, &mut |row| {
        rows.push(row);
        Ok::<_, ()>(())
    })
    .unwrap();
    for event in report.events {
        assert_eq!(
            event.payload,
            Payload::Gameplay(rows[event.sequence as usize])
        );
    }
}

#[test]
fn every_singleton_and_pair_preserve_rows_and_keys() {
    let bytes = mixed();
    let all = read_timeline(&bytes, EventMask::EVERYTHING).unwrap();
    let partial = read_timeline_partial(&bytes, EventMask::EVERYTHING).unwrap();
    assert!(partial.refusals.is_empty());
    assert_eq!(partial.timeline, all);
    assert_eq!(all.counts.len(), Category::ALL.len());
    assert_eq!(
        all.counts[&Category::Gadgets],
        gadgets::read_gadgets(&bytes).unwrap().gadgets.len()
    );
    assert_eq!(all.counts[&Category::Gadgets], 1);
    assert_eq!(
        all.counts[&Category::AgentMechanics],
        agent_mechanics::read_agent_mechanics(&bytes)
            .unwrap()
            .events
            .len()
    );
    assert_eq!(all.counts[&Category::AgentMechanics], 2);
    let statuses = vrf_game::statuses::read_statuses(&bytes).unwrap();
    assert_eq!(all.counts[&Category::Statuses], statuses.events.len());
    assert_eq!(
        all.events.iter().map(|e| e.tag()).collect::<Vec<_>>(),
        [
            Tag::Status,
            Tag::Status,
            Tag::Gadget,
            Tag::AgentMechanic,
            Tag::AgentMechanic,
            Tag::Gameplay
        ]
    );
    assert!(all.events.windows(2).all(|w| w[0].key() < w[1].key()));
    for (i, a) in Category::ALL.iter().enumerate() {
        for b in &Category::ALL[i..] {
            let mask = a.mask() | b.mask();
            let report = read_timeline(&bytes, mask).unwrap();
            assert_eq!(report.enabled, mask);
            assert_eq!(report.counts.len(), mask.bits().count_ones() as usize);
            assert!(
                report.events.iter().eq(all
                    .events
                    .iter()
                    .filter(|e| mask.contains(e.category().mask())))
            );
            for (category, count) in report.counts {
                assert_eq!(count, all.counts[&category]);
            }
        }
    }
}

#[test]
fn repeated_round_starts_refuse_only_the_dependent_categories_in_one_pass() {
    let mut input = Replay::new(Build::V1311);
    input
        .event(&EventKind::RoundStarted(0).at(100))
        .event(&EventKind::RoundStarted(0).at(900))
        .event(&EventKind::RoundStarted(1).at(1000));
    let bytes = input.finish();
    let mask = EventMask::ALL;
    let strict = |result| {
        assert!(matches!(
            result,
            Err(ReadError::Consumer(Error::Projection {
                category: Category::Pings,
                ..
            }))
        ))
    };
    strict(read_timeline(&bytes, mask));
    strict(read_timeline_reader(Cursor::new(&bytes), mask));
    let partial = read_timeline_partial(&bytes, mask).unwrap();
    let refused: Vec<_> = partial.refusals.iter().map(|r| r.category).collect();
    assert_eq!(
        refused,
        [
            Category::Pings,
            Category::Zoom,
            Category::Statuses,
            Category::Spotting,
            Category::AgentMechanics,
        ]
    );
    assert!(partial.refusals[0].source.is::<vrf_game::pings::Error>());
    let mut enabled = mask;
    for category in refused {
        enabled = enabled - category.mask();
        assert!(!partial.timeline.counts.contains_key(&category));
    }
    assert_eq!(partial.timeline.counts[&Category::MatchFlow], 0);
    assert_eq!(partial.timeline.counts[&Category::Gameplay], 3);
    assert_eq!(partial.timeline, read_timeline(&bytes, enabled).unwrap());
    let none = read_timeline_partial(&bytes, mask - enabled).unwrap();
    assert_eq!(none.refusals.len(), partial.refusals.len());
    assert_eq!(
        none.timeline,
        read_timeline(&bytes, EventMask::NONE).unwrap()
    );

    let check = |other: vrf_game::timeline::PartialTimelineReport| {
        assert_eq!(other.timeline, partial.timeline);
        assert!(
            other
                .refusals
                .iter()
                .map(|r| r.category)
                .eq(partial.refusals.iter().map(|r| r.category))
        );
    };
    let mut source = CountFront {
        inner: Cursor::new(&bytes),
        starts: 0,
    };
    check(read_timeline_partial_reader(&mut source, mask).unwrap());
    assert_eq!(source.starts, 1);
    #[cfg(not(target_arch = "wasm32"))]
    {
        let dir = vrf_testkit::TestDir::temp();
        let path = dir.join("rounds");
        std::fs::write(&path, &bytes).unwrap();
        strict(vrf_game::timeline::read_timeline_path(&path, mask));
        check(vrf_game::timeline::read_timeline_partial_path(&path, mask).unwrap());
    }
}

#[test]
fn a_skipped_round_number_preserves_deferred_agent_evidence() {
    let mut bytes = mixed();
    bytes.extend(EventKind::RoundStarted(2).at(1300).chunk());
    let working = EventMask::GAMEPLAY | EventMask::AGENT_MECHANICS;
    let report = read_timeline_partial(&bytes, working | EventMask::PINGS).unwrap();
    assert_eq!(report.refusals.len(), 1);
    assert_eq!(report.refusals[0].category, Category::Pings);
    assert_eq!(report.timeline, read_timeline(&bytes, working).unwrap());
    assert_eq!(report.timeline.counts[&Category::AgentMechanics], 2);
    assert_eq!(report.timeline.counts[&Category::Gameplay], 2);
}

#[test]
fn partial_read_discards_gameplay_prefix_and_keeps_siblings_of_failed_damage() {
    // The bad native payload refuses gameplay immediately. Combat learns
    // only at finish that its match evidence is unavailable.
    let mut invalid = EventKind::SpikePlanted.at(500);
    invalid.payload.clear();
    let bomb = Actor::new(Build::V1311, 2, 8);
    let schema = Snapshot {
        guids: vec![
            Guid::new(3, 0, "/Game/GameModes/Bomb/TimedBomb"),
            Guid::new(5, 3, "Default__TimedBomb_C"),
        ],
        groups: vec![
            Group::new(1, "/Game/GameModes/Bomb/TimedBomb.TimedBomb_C", 23).field(
                17,
                "BombHasBeenDefused",
                3_575_627_530,
            ),
        ],
    };
    let frame = Frame::new(1.)
        .schema(&schema)
        .bunch(bomb.open(
            Some(Spawn {
                archetype: 5,
                ..Default::default()
            }),
            &bomb.properties(&[(17, vec![true])]),
        ))
        .encode();
    let mut input = Replay::new(Build::V1311);
    input
        .event(&EventKind::RoundStarted(0).at(100))
        .event(&invalid)
        .data(501, 1000, &frame)
        .event(&EventKind::SpikeDefused.at(1000));
    let bytes = input.finish();
    let siblings = EventMask::SPIKE | EventMask::ECONOMY;
    let mask = siblings | EventMask::DAMAGE;
    assert!(matches!(
        read_timeline(&bytes, mask),
        Err(ReadError::Consumer(Error::Projection {
            category: Category::Damage,
            ..
        }))
    ));
    let partial = read_timeline_partial(&bytes, mask | EventMask::GAMEPLAY).unwrap();
    assert_eq!(
        partial
            .refusals
            .iter()
            .map(|r| r.category)
            .collect::<Vec<_>>(),
        [Category::Gameplay, Category::Damage]
    );
    assert_eq!(partial.timeline, read_timeline(&bytes, siblings).unwrap());
    assert_eq!(partial.timeline.counts[&Category::Economy], 0);
    assert_eq!(partial.timeline.counts[&Category::Spike], 1);
    assert_eq!(partial.timeline.events[0].tag(), Tag::SpikeWrite);
}

#[test]
fn common_clock_and_input_failures_are_fatal_even_after_a_category_refuses() {
    let mut input = Replay::new(Build::V1311);
    input
        .event(&EventKind::RoundStarted(2).at(100))
        .data(100, 200, &Frame::new(f32::NAN).encode());
    let mut bytes = input.finish();
    let mask = EventMask::PINGS | EventMask::MATCH_FLOW;
    assert!(matches!(
        read_timeline_partial(&bytes, mask),
        Err(ReadError::Consumer(Error::Clock))
    ));
    bytes.extend_from_slice(&[1, 2, 3]);
    assert!(matches!(
        read_timeline_partial_reader(Cursor::new(bytes), mask),
        Err(ReadError::Replay(_))
    ));
}

#[test]
fn packetless_movement_history_gets_its_source_packet_before_finish() {
    let mut summary = support::summary(Routes::NONE);
    summary.actor_rows = 1;
    summary.movement_rows = 3;
    summary.packets = 2;
    let mut b = Builder::new(EventMask::MECHANICS);
    b.visit(ReplayEvent::Metadata(&summary.metadata)).unwrap();
    let actors = [support::open(2, Agent::Sarge.character_class())];
    let sample = |packet_id, vel_x| MovementRecord {
        packet_id,
        time_ms: 500,
        character_net_guid: 2,
        vel_x,
        vel_y: 0.,
        vel_z: 0.,
        timestamp: 0,
        move_type: 1,
        movement_state: 0,
        pos_x: 0.,
        pos_y: 0.,
        pos_z: 0.,
        pitch: 0.,
        yaw: 0.,
    };
    b.visit(ReplayEvent::Records(ReplayRecords {
        actors: &actors,
        movement: &[sample(0, 0.), sample(0, 120.)],
        movement_count: 2,
        ..Default::default()
    }))
    .unwrap();
    b.visit(ReplayEvent::Records(ReplayRecords {
        movement: &[sample(1, 510.)],
        movement_count: 1,
        ..Default::default()
    }))
    .unwrap();
    let rows = b.finish(&summary).unwrap().events;
    assert_eq!(rows.len(), 2);
    assert_eq!((rows[0].packet_id, rows[1].packet_id), (0, 1));
}

struct CountFront<'a> {
    inner: Cursor<&'a [u8]>,
    starts: usize,
}
impl Read for CountFront<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.inner.position() == 0 && !buf.is_empty() {
            self.starts += 1;
        }
        self.inner.read(buf)
    }
}
impl Seek for CountFront<'_> {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.inner.seek(pos)
    }
}

#[test]
fn seek_reads_the_preamble_once_and_invalid_suffix_never_publishes() {
    let mut bytes = mixed();
    let mut input = CountFront {
        inner: Cursor::new(&bytes),
        starts: 0,
    };
    let report = read_timeline_reader(&mut input, EventMask::ALL).unwrap();
    assert_eq!(input.starts, 1);
    assert_eq!(report, read_timeline(&bytes, EventMask::ALL).unwrap());
    assert_eq!(
        report.to_json(),
        read_timeline(&bytes, EventMask::ALL).unwrap().to_json()
    );
    assert!(
        read_timeline(&bytes, EventMask::NONE)
            .unwrap()
            .events
            .is_empty()
    );
    bytes.extend_from_slice(&[1, 2, 3]);
    for mask in [EventMask::NONE, EventMask::ALL] {
        assert!(matches!(
            read_timeline(&bytes, mask),
            Err(ReadError::Replay(_))
        ));
    }
}

#[test]
fn manual_projection_rejects_unfinished_or_failed_visits() {
    let mut summary = support::summary(Routes::NONE);
    let mut builder = Builder::new(EventMask::GAMEPLAY);
    assert!(
        builder
            .visit(ReplayEvent::Records(ReplayRecords::default()))
            .is_err()
    );
    assert!(
        builder
            .visit(ReplayEvent::Metadata(&summary.metadata))
            .is_err()
    );
    assert!(builder.finish(&summary).is_err());

    let mut builder = Builder::new(EventMask::NONE);
    builder
        .visit(ReplayEvent::Metadata(&summary.metadata))
        .unwrap();
    summary.event_chunks = 1;
    assert!(builder.finish(&summary).is_err());

    let mut builder = Builder::new(EventMask::NONE);
    builder
        .visit(ReplayEvent::Metadata(&summary.metadata))
        .unwrap();
    summary.event_chunks = 0;
    summary.non_finite_frame_times = 1;
    assert!(matches!(
        builder.finish(&summary),
        Err(vrf_game::timeline::Error::Clock)
    ));
}

#[test]
fn crosshair_profile_and_subject_are_absent_even_from_owned_payloads() {
    use support::PLAYER;
    use vrf_testkit::{BitBuf, BitWrite};
    let group = Group::new(1, PLAYER, 215)
        .field(23, "Subject", 739_601_100)
        .field(38, "AFKDetectionComponent", 2_347_070_634)
        .field(39, "B", 379_198_054)
        .field(57, "bDisplayCenterDot", 712_020_688)
        .field(62, "LineThickness", 1_378_290_827)
        .field(63, "LineLength", 1_311_195_746)
        .field(197, "ProfileName", 668_889_843);
    let registry = support::schema(&Snapshot {
        groups: vec![group],
        guids: Vec::new(),
    });
    let mut name = BitBuf::new();
    name.fstring("PROFILE_MARKER");
    let (raw, bits) = name.finish();
    let mut profile = support::field(2, PLAYER, 197, "ProfileName", 668_889_843);
    profile.raw_bits = Some(raw.into());
    profile.bit_count = bits;
    let fields = [support::subject(2, 'b'), profile];
    let actors = [support::open(2, PLAYER)];
    let mut summary = support::summary(Routes::NONE);
    support::count(&mut summary, &fields, &actors, &[]);
    let rows = ReplayRecords {
        schema: registry.packet_schema(),
        actors: &actors,
        fields: &fields,
        ..Default::default()
    };
    let mut source = vrf_game::crosshair::Builder::default();
    let mut builder = Builder::new(EventMask::CROSSHAIR);
    for event in [
        ReplayEvent::Metadata(&summary.metadata),
        ReplayEvent::Records(rows),
    ] {
        source.observe(&event).unwrap();
        builder.visit(event).unwrap();
    }
    let source = source.finish(&summary).unwrap();
    assert!(source.updates[0].subject.is_some());
    assert_eq!(source.updates[0].settings.profile_name, "PROFILE_MARKER");
    let report = builder.finish(&summary).unwrap();
    let Payload::Crosshair(row) = &report.events[0].payload else {
        panic!("missing update")
    };
    assert!(row.subject.is_none());
    assert!(row.settings.profile_name.is_empty());
    let text = report.to_json();
    assert!(!text.contains("PROFILE_MARKER"));
    assert!(!text.contains(&"b".repeat(12)));
}
