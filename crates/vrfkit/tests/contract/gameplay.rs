#![forbid(unsafe_code)]

use super::*;
use std::convert::Infallible;
use vrf_testkit::{Build, movement::viewer_replay};
use vrfkit::{
    Decoded, ReadError, Routes,
    gameplay::{
        self as api, EventCounts, GameplayEvent, GameplayEventSink, GameplayKind, MatchSummary,
    },
};

#[test]
fn gameplay_remains_a_core_command_and_uses_the_facade_report() {
    let dir = TestDir::temp();
    let input = dir.join("private-label");
    let bytes = viewer_replay(Build::V1210);
    fs::write(&input, &bytes).unwrap();

    let decoded: Decoded<MatchSummary> = api::read(&bytes).unwrap();
    assert_eq!(api::read_path(&input).unwrap().value, decoded.value);
    assert_eq!(
        api::Options::default().requirements().routes(),
        Routes::GAMEPLAY
    );
    assert_eq!(api::doors::Map::Ascent.class_path(), api::doors::WINDOW);
    let mut expected = Vec::new();
    decoded
        .value
        .write_json(&decoded.summary, &mut expected)
        .unwrap();
    let run = invoke(&["gameplay", "--json", "--", name(&input)]);
    assert_eq!(run.code(0).out.as_bytes(), expected);
    assert_eq!(run.out, decoded.value.to_json(&decoded.summary).unwrap());
    assert!(run.err.is_empty());
    assert!(!run.out.contains("private-label"));
    assert!(!run.out.contains(&"a".repeat(12)));
    assert!(run.out.ends_with("}\n"));
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&run.out).unwrap()["schema_version"],
        1
    );

    let plain = invoke(&["gameplay", name(&input)]);
    assert_eq!(
        plain.code(0).out,
        concat!(
            "ReplayData blocks  Passed\n",
            "Players            1\n",
            "Players with team  0\n",
            "Played rounds      0\n",
            "Unplayed awards    0\n",
            "Native deaths      0\n",
            "KillData matches   0\n",
            "Reward lives       0\n",
            "Spike intervals    0\n",
            "KillData has no measured route on this build.\n",
        )
    );
    assert!(plain.err.is_empty());
}

#[test]
fn mutated_gameplay_coordinates_keep_valid_json_and_finite_display_bytes() {
    let mut game = api::read(&Replay::new(Build::V1311).finish()).unwrap();
    game.value.rounds.played.push(api::PlayedRound::default());
    for coordinates in [
        [f64::NAN, f64::INFINITY, f64::NEG_INFINITY],
        [-0.0, 42.125, -0.000_001],
    ] {
        game.value.rounds.played[0].spike.location = Some(coordinates);
        let json = game.value.to_json(&game.summary).unwrap();
        let mut bytes = Vec::new();
        game.value.write_json(&game.summary, &mut bytes).unwrap();
        assert_eq!(bytes, json.as_bytes());
        let parsed: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        for (key, value) in ["plant_x", "plant_y", "plant_z"]
            .into_iter()
            .zip(coordinates)
        {
            let scalar = if value.is_finite() {
                value.to_string()
            } else {
                "null".into()
            };
            assert!(json.contains(&format!("\"{key}\": {scalar},")));
            assert_eq!(
                parsed["rounds"][0][key].as_f64(),
                value.is_finite().then_some(value)
            );
        }
    }
}

#[derive(Default)]
struct Events(Vec<GameplayEvent>);

impl GameplayEventSink for Events {
    type Error = Infallible;

    fn on_event(&mut self, event: GameplayEvent) -> Result<(), Self::Error> {
        self.0.push(event);
        Ok(())
    }
}

#[test]
fn event_sink_and_closure_share_file_order_and_propagate_early_stop() {
    let mut replay = Replay::default();
    replay
        .event(&EventKind::RoundStarted(0).at(20))
        .event(&EventKind::Bookmark.at(30))
        .event(&EventKind::SpikePlanted.at(10))
        .event(&EventKind::SpikeDefused.at(25));
    let bytes = replay.finish();
    let root = TestDir::temp();
    let path = root.join("events");
    fs::write(&path, &bytes).unwrap();

    let mut owned = Events::default();
    let dynamic: &mut dyn GameplayEventSink<Error = Infallible> = &mut owned;
    let counts: EventCounts = api::stream(&bytes, dynamic).unwrap();
    let mut observed = vec![];
    let on_disk = api::stream_path(&path, &mut |e: GameplayEvent| {
        observed.push(e);
        Ok::<(), Infallible>(())
    })
    .unwrap();
    assert_eq!(on_disk, counts);
    assert_eq!((counts.emitted, counts.unknown_events), (3, 1));
    assert_eq!(observed, owned.0);
    assert_eq!(
        observed
            .iter()
            .map(|e| (e.ordinal, e.time_ms))
            .collect::<Vec<_>>(),
        [(0, 20), (1, 10), (2, 25)]
    );
    assert_eq!(observed[1].kind, GameplayKind::SpikePlanted);

    let mut seen = 0;
    let stopped = api::stream_path(path, &mut |e: GameplayEvent| {
        seen += 1;
        if e.ordinal == 1 { Err("stop") } else { Ok(()) }
    });
    assert_eq!(stopped, Err(ReadError::Consumer("stop")));
    assert_eq!(seen, 2);
}

#[test]
fn bad_event_reports_keep_evidence_details_out_of_json_mode() {
    let dir = TestDir::temp();
    let file = dir.join("private-label");
    let mut event = EventKind::RoundStarted(0).at(1);
    event.id = "hidden-marker".to_owned();
    event.payload.clear();
    let mut input = Replay::default();
    input.event(&event);
    fs::write(&file, input.finish()).unwrap();
    let public = invoke(&["gameplay", name(&file), "--json"]);
    assert!(public.out.is_empty() && public.err.is_empty());
    assert_eq!(public.error(), "gameplay evidence error");
    let text = invoke(&["gameplay", name(&file)]);
    assert!(
        text.error()
            .starts_with("gameplay evidence error: native Event")
    );
    assert!(!text.error().contains("hidden-marker"));
    let missing = dir.join("missing");
    assert!(
        invoke(&["gameplay", name(&missing)])
            .error()
            .contains(name(&missing))
    );
}

#[test]
fn timeline_is_available_via_the_existing_gameplay_facade() {
    use api::timeline::{EventMask, FullTimeline, read_timeline, read_timeline_path};
    let dir = TestDir::temp();
    let path = dir.join("timeline");
    let bytes = viewer_replay(Build::V1311);
    fs::write(&path, &bytes).unwrap();
    let report: FullTimeline = read_timeline(&bytes, EventMask::ALL).unwrap();
    assert_eq!(report, read_timeline_path(&path, EventMask::ALL).unwrap());
    let _: api::world::interactables::History = api::interactables::read(&bytes).unwrap().value;
    let text = report.to_json();
    assert!(text.is_ascii() && text.ends_with('\n'));
    assert!(!text.contains(&"a".repeat(12)));
    let json: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(json["enabled_mask"], EventMask::ALL.bits());
    assert_eq!(json["counts"]["gameplay"], 1);
    assert_eq!(json["events"][0]["payload"]["kind"], "round_started");
}
