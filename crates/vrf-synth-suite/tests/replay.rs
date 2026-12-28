//! Consumer contracts on genuine container bytes. No parser fixture helpers
//! or parser-derived expectations are used by these tests.
use flate2::read::GzDecoder;
use serde_json::{Value, json};
use std::{
    convert::Infallible,
    fs,
    io::Read,
    path::PathBuf,
    sync::atomic::{AtomicU32, Ordering},
};
use vrf_synth_suite::{CASES, CONTROLS, generate};
use vrfkit::{
    CheckpointEvent, CheckpointReader, ReadError, ReadOptions, ReplayEvent, ReplayReader,
    ValidationVerdict,
    gameplay::{self, KillMatch, MatchBuilder, MatchError, MatchSummary},
    vrfview,
};

struct File(PathBuf);
impl File {
    fn new(bytes: &[u8]) -> Self {
        static SEQ: AtomicU32 = AtomicU32::new(0);
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        loop {
            let n = SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!("synth-{}-{n}", std::process::id()));
            match builder.create(&dir) {
                Ok(()) => {
                    let path = dir.join("test.vrf");
                    fs::write(&path, bytes).unwrap();
                    return Self(path);
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("cannot create private directory: {e}"),
            }
        }
    }
}
impl Drop for File {
    fn drop(&mut self) {
        fs::remove_file(&self.0).unwrap();
        fs::remove_dir(self.0.parent().unwrap()).unwrap();
    }
}

fn fold(bytes: &[u8]) -> Result<(MatchSummary, vrfkit::ReplaySummary), ReadError<MatchError>> {
    let options = ReadOptions::default()
        .with_checkpoints(true)
        .with_wire_values(true);
    let mut builder = MatchBuilder::default();
    let replay = ReplayReader.read_with_options(bytes, options, |e| builder.observe(&e))?;
    let game = builder.finish(&replay).map_err(ReadError::Consumer)?;
    Ok((game, replay))
}

fn bundle(data: &[u8], hz: u16) -> Value {
    let (bundle, _) = vrfview::Options::default()
        .with_sample_hz(hz)
        .unwrap()
        .read(data)
        .unwrap();
    let mut plain = vec![];
    let mut gzip = vec![];
    bundle.write_json(&mut plain).unwrap();
    bundle.write_gzip(&mut gzip).unwrap();
    let mut unpacked = vec![];
    GzDecoder::new(&gzip[..])
        .read_to_end(&mut unpacked)
        .unwrap();
    plain.push(b'\n'); // write_gzip includes exactly one final newline
    assert_eq!(plain, unpacked);
    serde_json::from_slice(&plain).unwrap()
}

#[test]
fn generators_are_deterministic_bounded_and_distinct() {
    let mut samples = std::collections::BTreeSet::new();
    for &case in CASES.iter().chain(CONTROLS) {
        let data = generate(case);
        assert_eq!(data, generate(case), "{case}");
        assert!(!data.is_empty() && data.len() < 50000, "{case}");
        assert!(samples.insert(data), "duplicate recipe {case}");
    }
}

// [players, played, awarded, native deaths, matched observations, motion,
//  main RPCs, checkpoints, saved motion]. RPCs include movement calls.
fn census(case: &str) -> [u64; 9] {
    match case {
        "s1" => [2, 1, 0, 3, 0, 24, 40, 0, 0],
        "rival-armor" => [2, 1, 0, 0, 0, 4, 19, 0, 0],
        "rays" => [2, 1, 0, 0, 0, 4, 12, 0, 0],
        "sparse-ray" => [2, 1, 0, 0, 0, 4, 13, 0, 0],
        "reuse" => [6, 1, 0, 7, 0, 12, 39, 0, 0],
        "s2" => [6, 1, 0, 11, 3, 12, 50, 0, 0],
        "lag" => [6, 1, 0, 5, 2, 12, 38, 0, 0],
        "duel" => [6, 1, 0, 2, 2, 12, 29, 0, 0],
        "s3" => [2, 2, 0, 0, 0, 6, 24, 0, 0],
        "s4" => [2, 3, 0, 0, 0, 4, 60, 0, 0],
        "s5" => [2, 1, 0, 0, 0, 4, 37, 1, 0],
        "s6" => [2, 1, 0, 0, 0, 4, 11, 3, 6],
        "s7" | "swift-cn" => [2, 8, 0, 1, 0, 17, 77, 0, 0],
        "overtime" => [2, 40, 0, 0, 0, 80, 397, 0, 0],
        "short-handed" => [10, 1, 0, 0, 0, 18, 25, 0, 0],
        "award" => [2, 1, 1, 0, 0, 4, 11, 0, 0],
        "switch-tie" => [2, 2, 0, 0, 0, 8, 24, 0, 0],
        "s8" => [2, 1, 0, 0, 0, 4, 11, 0, 0],
        _ => panic!("recipe without a census: {case}"),
    }
}

#[test]
fn every_positive_has_the_authored_census_from_memory_and_disk() {
    for &case in CASES {
        let bytes = generate(case);
        let file = File::new(&bytes);
        let pre = ReplayReader.read_metadata(&bytes).unwrap();
        let branch = if case == "swift-cn" {
            "++Ares-Core+release-china-13.11"
        } else {
            "++Ares-Core+release-13.11"
        };
        assert_eq!(pre.header.replay_version.branch, branch);
        assert_eq!(pre.info.friendly_name, "SynthFriendlyCanary");
        let (game, replay) = fold(&bytes).unwrap();
        let (streamed, main) = gameplay::read_path(&file.0).unwrap();
        assert_eq!(game, streamed, "checkpoints changed {case}");
        assert_eq!(main.skipped_checkpoint_chunks, replay.checkpoints.chunks);
        assert_eq!(main.field_rows, replay.field_rows);
        assert_eq!(replay.block_verdict(), ValidationVerdict::Passed);
        assert_eq!(
            (
                replay.partial_rows,
                replay.decode_error_count,
                replay.event_trailing_bytes
            ),
            (0, 0, 0),
            "{case}"
        );
        let observed = [
            game.roster.players_with_team().count() as u64,
            game.rounds.played.len() as u64,
            game.rounds.awarded.len() as u64,
            game.ledger.deaths.len() as u64,
            game.ledger.matched() as u64,
            replay.movement_rows,
            replay.network.rpcs,
            replay.checkpoints.chunks,
            replay.checkpoints.movement_rows,
        ];
        assert_eq!(observed, census(case), "{case}");
        for hz in [0, 12] {
            let value = bundle(&bytes, hz);
            let (disk, _) = vrfview::Options::default()
                .with_sample_hz(hz)
                .unwrap()
                .read_path(&file.0)
                .unwrap();
            assert_eq!(value, serde_json::to_value(disk).unwrap(), "{case} at {hz}");
            assert_eq!(value["provenance"]["redacted"], true);
            assert_eq!(value["provenance"]["sampleHz"], hz);
            assert_eq!(value["provenance"]["tables"]["movement"], observed[5]);
        }
    }
}

#[test]
fn s1_reset_cutoff_invalid_first_move_and_same_tick_replacement() {
    let bytes = generate("s1");
    let (_, summary) = fold(&bytes).unwrap();
    assert_eq!(summary.frames, 36);
    for hz in [0, 12] {
        let v = bundle(&bytes, hz);
        let actor = &v["tracks"][0];
        assert_eq!(actor["cuts"], json!([2500, 6500, 7700]));
        assert_eq!(actor["gaps"], json!([3500, 4500, 5500, 7500, 8500]));
        let diagnostics = &v["provenance"]["diagnostics"];
        for key in [
            "parked",
            "invalidPose",
            "duplicateTimes",
            "resetCorrections",
        ] {
            assert_eq!(diagnostics[key], 1);
        }
        let samples = actor["samples"]
            .as_array()
            .unwrap()
            .chunks_exact(6)
            .collect::<Vec<_>>();
        for (t, x) in [(2500, 15.), (6500, 60.), (6530, 62.)] {
            let rows = samples.iter().filter(|r| r[0] == t).collect::<Vec<_>>();
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0][1], x);
        }
        assert_eq!(v["rounds"][0]["end"], 12001);
        assert_eq!(v["events"].as_array().unwrap().last().unwrap()["t"], 12000);
    }
}

#[test]
fn s2_lag_is_directional_and_requires_mutual_uniqueness() {
    let (lag, _) = fold(&generate("lag")).unwrap();
    let matches = lag
        .ledger
        .deaths
        .iter()
        .map(|d| d.corroboration)
        .collect::<Vec<_>>();
    assert_eq!(
        matches,
        vec![
            KillMatch::Matched {
                observation_index: 0,
                replication_lag_ms: 0
            },
            KillMatch::Matched {
                observation_index: 1,
                replication_lag_ms: 50
            },
            KillMatch::NoCandidate,
            KillMatch::NoCandidate,
            KillMatch::NoCandidate
        ]
    );
    let (reuse, _) = fold(&generate("reuse")).unwrap();
    assert_eq!(reuse.ledger.observations[0].candidate_deaths, 2);
    assert!(reuse.ledger.observations[0].matched_death.is_none());
    for death in &reuse.ledger.deaths[..2] {
        assert_eq!(death.corroboration, KillMatch::Ambiguous { candidates: 1 });
    }
    let data = generate("s2");
    let (game, _) = fold(&data).unwrap();
    let ledger = game.ledger;
    assert_eq!(ledger.observations.len(), 12);
    assert_eq!(ledger.observations[8].revises, Some(7));
    assert_eq!(
        ledger.deaths[10].corroboration,
        KillMatch::Ambiguous { candidates: 2 }
    );
    assert!(
        ledger.observations[10..]
            .iter()
            .all(|k| k.candidate_deaths == 1 && k.matched_death.is_none())
    );
    let (health, _) = gameplay::health::read_path(&File::new(&data).0).unwrap();
    assert_eq!(health.coverage.rejected_calls, 0);
    assert_eq!(health.calls().len(), 18);
    assert_eq!(health.assists().len(), 6);
    assert_eq!(health.coverage.compared_amounts, 12);
    assert_eq!(health.coverage.different_amounts, 0);
}

#[test]
fn s3_packet_order_differs_from_an_ambiguous_event_lookup() {
    let (game, _) = fold(&generate("s3")).unwrap();
    let ownership = &game.custody;
    let carrier = |ms| {
        ownership
            .carrier_at(ms)
            .and_then(|i| i.holder.carrier())
            .map(|c| c.player_state_net_guid)
    };
    assert_eq!(ownership.intervals.len(), 4);
    assert!(ownership.intervals[0].ordered_in_hand());
    for (ms, who) in [
        (44101, Some(22)),
        (44100, None),
        (44099, Some(20)),
        (45000, None),
        (46011, Some(20)),
        (44100, None),
    ] {
        assert_eq!(carrier(ms), who, "{ms}");
    }
    assert!(ownership.intervals[1].packet_id < ownership.intervals[2].packet_id);
    let spike = &game.rounds.played[0].spike;
    assert_eq!(
        (spike.plant_ms, spike.defuse_ms, spike.defuse_reached_half),
        (Some(48000), Some(57500), Some(true))
    );
    assert_eq!(
        (spike.plant_attempts, spike.defuse_taps),
        (Some(2), Some(2))
    );
    assert_eq!(game.rounds.played[1].spike.plant_ms, None);
}

#[test]
fn s4_side_switch_and_paired_grant_are_distinct_credit_boundaries() {
    use gameplay::economy::{self, Credit, Reset};
    let data = generate("s4");
    let file = File::new(&data);
    let (economy, _) = economy::read_path(&file.0).unwrap();
    let resets = economy
        .writes()
        .filter_map(|w| Some((w.source.time_ms, w.value, w.credit, w.reset?)))
        .collect::<Vec<_>>();
    assert_eq!(
        resets,
        vec![
            (6000, 800, Credit::Money, Reset::SideSwitch),
            (10500, 0, Credit::StartOfRoundMoney, Reset::PairedGrant),
            (10500, 5000, Credit::TotalMoneyGranted, Reset::PairedGrant),
            (6000, 800, Credit::Money, Reset::SideSwitch)
        ]
    );
    for (t, n) in [
        (1149, None),
        (1150, Some(800)),
        (5000, Some(3800)),
        (6000, Some(800)),
        (10500, Some(800)),
        (11150, Some(5000)),
        (5999, Some(3800)),
    ] {
        assert_eq!(economy.balance_at(20, t).map(|w| w.value), n, "{t}");
    }
    let (game, _) = fold(&data).unwrap();
    let rewards = game.rewards.unwrap();
    assert_eq!(
        (
            rewards.windows,
            rewards.lives.len(),
            rewards.verified_player_state(8)
        ),
        (2, 1, Some(20))
    );
}

#[test]
fn s5_two_casts_empty_array_and_closed_refresh_remain_independent() {
    let file = File::new(&generate("s5"));
    let (casts, _) = gameplay::abilities::read_path(&file.0).unwrap();
    assert_eq!(
        (
            casts.casts().len(),
            casts.frames().len(),
            casts.updates().len()
        ),
        (2, 2, 2)
    );
    assert!(casts.updates()[1].frames.is_empty());
    for (i, frame) in casts.frames().iter().enumerate() {
        assert_eq!(frame.source.unwrap().player_state_net_guid, 20);
        assert_eq!(frame.values.cast_time.value, 0.25);
        assert_eq!(frame.values.location.value.x, [20., 25.][i]);
    }
    let (blind, _) = gameplay::blinds::read_path(&file.0).unwrap();
    assert_eq!(blind.lifetimes().len(), 6);
    assert_eq!(
        blind
            .updates()
            .iter()
            .map(|u| u.slots.len())
            .collect::<Vec<_>>(),
        [1, 2, 3, 4, 0, 1, 1, 1, 0]
    );
    assert_eq!(blind.lifetimes()[5].inherited_from, Some(4));
    for (t, ids) in [
        (2999, vec![]),
        (3000, vec![0]),
        (3375, vec![0, 1, 2, 3]),
        (4500, vec![]),
        (6094, vec![5]),
        (7600, vec![]),
        (6093, vec![4]),
        (3374, vec![0, 1, 2]),
        (3375, vec![0, 1, 2, 3]),
    ] {
        assert_eq!(
            blind
                .active_at(t)
                .map(|entry| entry.values.blind_id)
                .collect::<Vec<_>>(),
            ids,
            "{t}"
        );
    }
}

#[test]
fn s6_snapshots_are_self_contained_even_in_reverse_order() {
    let (original, _) = fold(&generate("s6")).unwrap();
    for case in ["s6", "schema-loss", "partial"] {
        let data = generate(case);
        let file = File::new(&data);
        let (game, summary) = fold(&data).unwrap();
        assert_eq!(game, original);
        assert_eq!(
            (
                summary.field_rows,
                summary.movement_rows,
                summary.partial_rows
            ),
            (51, 4, 0)
        );
        let cp = summary.checkpoints;
        assert_eq!((cp.chunks, cp.actor_rows, cp.field_rows), (3, 27, 84));
        assert_eq!(cp.movement_rows, if case == "schema-loss" { 4 } else { 6 });
        assert_eq!(cp.partial_rows, u64::from(case == "partial"));
        let mut reader = CheckpointReader::open(&file.0).unwrap();
        assert_eq!(reader.checkpoints().len(), 3);
        assert_eq!(reader.at_or_before(4999).unwrap().checkpoint_index, 0);
        assert_eq!(reader.at_or_after(4999).unwrap().checkpoint_index, 1);
        assert!(reader.at_or_before(2999).is_none());
        for i in [2, 1, 0, 1, 2] {
            let missing = case == "schema-loss" && i == 1;
            let partial = case == "partial" && i == 1;
            let mut poses = vec![];
            let mut balances = vec![];
            let mut groups = vec![];
            let mut actors = vec![];
            let cp = reader
                .read(i, ReadOptions::default().with_wire_values(true), |e| {
                    match e {
                        CheckpointEvent::ExportGroup(g) => groups.push(g.group_path.clone()),
                        CheckpointEvent::Records {
                            records,
                            checkpoint,
                            ..
                        } => {
                            assert_eq!(checkpoint.identity.checkpoint_index, i);
                            actors.extend(records.actors.iter().map(|a| a.actor_net_guid));
                            for m in records.movement {
                                poses.push((m.character_net_guid, m.pos_x));
                            }
                            for f in records.fields {
                                if f.field_name.as_deref() == Some("Money") {
                                    balances.push((f.actor_net_guid, f.value_i64().unwrap()));
                                }
                            }
                        }
                        _ => {}
                    }
                    Ok::<(), Infallible>(())
                })
                .unwrap();
            assert_eq!(cp.frame_time_ms(), Some(3000 + 2000 * i));
            assert_eq!(cp.partial_rows, u64::from(partial));
            assert_eq!(cp.network.unfinished_partials, u64::from(partial));
            assert_eq!(actors, [2, 4, 8, 10, 12, 20, 40, 22, 42]);
            assert_eq!(
                balances,
                [(20, 900 + i64::from(i)), (22, 901 + i64::from(i))]
            );
            assert_eq!(
                groups
                    .iter()
                    .filter(|s| s.contains("ReplayPlayerController:"))
                    .count(),
                usize::from(!missing)
            );
            let x = 2000. + 100. * i as f32;
            assert_eq!(
                poses,
                if missing {
                    vec![]
                } else {
                    vec![(40, x), (42, x + 1.)]
                }
            );
        }
        assert!(
            reader
                .read(3, ReadOptions::default(), |_| Ok::<(), Infallible>(()))
                .is_err()
        );
    }
}

#[test]
fn s7_a_partial_first_round_and_a_repeat_do_not_add_a_round() {
    let (game, _) = fold(&generate("clip")).unwrap();
    assert_eq!(game.rounds.played.len(), 1);
    assert_eq!(game.rounds.played[0].round_number(), Some(7));
    assert!(game.rounds.by_number(0).is_none());
    let (game, _) = fold(&generate("s8")).unwrap();
    assert_eq!(game.rounds.results().count(), 1);
    assert_eq!(
        game.rounds.played[0]
            .win
            .as_ref()
            .unwrap()
            .previous_sources
            .len(),
        1
    );
}

#[test]
fn s8_corruption_stops_at_the_right_layer() {
    let future = generate("future");
    assert_eq!(
        ReplayReader
            .read_metadata(&future)
            .unwrap()
            .header
            .replay_version
            .branch,
        "++Ares-Core+release-14.00"
    );
    assert!(matches!(
        fold(&future),
        Err(ReadError::Replay(
            vrfkit::ReplayError::UnsupportedBranch { .. }
        ))
    ));
    for case in ["truncated", "bad-gzip"] {
        assert!(matches!(fold(&generate(case)), Err(ReadError::Replay(_))));
    }
    let (_, cut) = fold(&generate("packet-cut")).unwrap();
    assert_eq!(cut.block_verdict(), ValidationVerdict::ValidationFailed);
    assert_eq!(cut.network.malformed_packets, 1);
    for case in ["conflict", "bad-phase", "reopen", "section-invalid"] {
        let Err(ReadError::Consumer(e)) = fold(&generate(case)) else {
            panic!("accepted {case}")
        };
        match case {
            "conflict" => assert!(matches!(e, MatchError::Result)),
            "bad-phase" => assert!(matches!(e, MatchError::Event(_))),
            "reopen" => assert!(matches!(e, MatchError::Custody)),
            _ => assert!(matches!(e, MatchError::Field("spike"))),
        }
    }
    for &case in CONTROLS {
        let bytes = generate(case);
        let mut streamed = 0;
        let result = ReplayReader.read(&bytes, |e| {
            if matches!(e, ReplayEvent::Records(_)) {
                streamed += 1;
            }
            Ok::<(), Infallible>(())
        });
        let unreadable = matches!(case, "future" | "truncated" | "bad-gzip");
        assert_eq!(result.is_err(), unreadable, "{case}");
        assert_eq!(streamed == 0, unreadable, "{case}");
        assert_eq!(
            vrfview::Options::default().read(&bytes).is_ok(),
            matches!(
                case,
                "partial" | "schema-loss" | "packet-cut" | "no-reviver"
            ),
            "{case}"
        );
    }
}
#[test]
fn a_missing_first_ray_refuses_only_its_call() {
    use gameplay::firing;
    for (case, refused) in [("rays", 0), ("sparse-ray", 1)] {
        let data = generate(case);
        let mut builder = firing::Builder::recording_refusals();
        let options = ReadOptions::default().with_wire_routes(firing::Builder::WIRE_ROUTES);
        let summary = ReplayReader
            .read_with_options(&data, options, |event| builder.observe(&event))
            .unwrap();
        let history = builder.finish(&summary).unwrap();
        assert_eq!(history.shots().len(), 1);
        assert_eq!(history.projectiles(), 2);
        assert_eq!(history.refusals().len(), refused);
        let shot = &history.shots()[0];
        assert_eq!(shot.position.source.time_ms, 3000);
        assert_eq!(shot.parameters.projectile_count, 2);
        assert_eq!(shot.parameters.ammo_remaining, Some(24));
        assert_eq!(shot.vectors.as_ref(), &[[1., 0., 0.], [0., -1., 0.]]);
        assert_eq!(history.in_window(3001..4001).count(), 0);
        assert_eq!(history.in_window(2999..3001).count(), 1);
    }
}

#[test]
fn smoke_workload_preflight_has_exact_counts() {
    use vrf_synth_suite::scale;
    let data = scale::generate(1);
    assert!(scale::generate(1) == data);
    assert_eq!(
        scale::witness(&data, 1),
        json!({
            "blocks":1, "ticks":1000, "motion":10000, "rpcs":17500, "serials":7383,
            "damage":100, "life":10, "actors":56,"fields":21795, "chunks":4,
            "checkpoints":1,"saved_motion":10,"saved_fields":100
        })
    );
}
#[test]
fn regional_life_gates_are_per_route_and_do_not_require_a_known_reviver() {
    use gameplay::lives::{self, Event};
    use vrfkit::wire::Route;
    for (case, admitted) in [("s7", 1), ("swift-cn", 0)] {
        let file = File::new(&generate(case));
        let (history, _) = lives::read_path(&file.0).unwrap();
        let reset = history.wire.get(Route::ResetForRespawn);
        let raise = history.wire.get(Route::Resurrect);
        assert_eq!((reset.observed, reset.decoded), (1, 1));
        assert_eq!((raise.observed, raise.decoded), (1, admitted));
        assert_eq!(history.in_window(1800..1801).count(), 1);
        assert_eq!(history.in_window(2600..2601).count(), admitted as usize);
    }
    let data = generate("no-reviver");
    let (game, _) = fold(&data).unwrap();
    assert_eq!(game.ledger.deaths.len(), 1);
    let (history, _) = lives::read_path(&File::new(&data).0).unwrap();
    assert_eq!(history.calls().len(), 1);
    let call = &history.calls()[0];
    assert_eq!(call.target.unwrap().player_state_net_guid, 22);
    let Event::Resurrect { value, caster } = call.event else {
        panic!("lost resurrection")
    };
    assert_eq!(
        (value.caster_player_state, value.target_player_state),
        (98, 22)
    );
    assert!(caster.is_none());
}
