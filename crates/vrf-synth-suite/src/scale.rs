//! Fixed-work benchmark. Each main tick has ten moves and 7 or 8 other RPCs.
use crate::{combat, core::*, gear, snapshot, wire::*};
use serde_json::{Value, json};
use vrfkit::{
    CheckpointEvent, ReadOptions, ReplayEvent, ReplayReader, ValidationVerdict,
    gameplay::MatchBuilder,
};

fn triangle(x: u32) -> u32 {
    64 - (x % 128).abs_diff(64)
}
fn clock(k: u32) -> u32 {
    1000 + (125 * k + 2) / 4
}

/// A block lasts 31.25 seconds. Chunk boundaries bound pending frame storage.
pub fn generate(blocks: u32) -> Vec<u8> {
    assert!((1..=20).contains(&blocks));
    let mut s = Stream::default();
    let mut out = preamble(s.build.branch(), clock(blocks * 1000), false);
    roster(&mut s, 500, 10, 10, false, HERO);
    combat::init(&mut s, 10);
    for p in 0..10 {
        gear::items(&mut s, p);
    }
    const CLOCK: &str = "/Script/Synthetic.TickSource";
    s.schema.cache(CLOCK, 1, &[(0, "SyntheticTick", 1)]);
    s.schema.group(
        "/Script/Synthetic.TickSource:SyntheticTick",
        2,
        &[(0, "Serial", 2)],
    );
    s.open(800, 6, CLOCK);
    s.setup_at(1000);
    let mut serial = 0;
    for k in 0..blocks * 1000 {
        let j = k % 1000;
        let index = k / 1000;
        let t = clock(k);
        s.exact_time(t, 1. + k as f32 / 32.);
        let moves = (0..10)
            .map(|p| {
                let x = 200 * p + 4 * triangle(k + 7 * p);
                let y = 100 + 100 * (p % 5) + 2 * triangle(k + 17 * p);
                (
                    0,
                    movement(
                        body(p),
                        k + 1,
                        [x as f32, y as f32, 0.],
                        (p % 2 * 16384) as u16,
                    ),
                )
            })
            .collect();
        s.calls(t, 4, None, CONTROLLER_SLOTS, moves, false);
        let mut budget = 7 + k % 2;
        match j {
            0 => {
                phase(&mut s, t, 2, index);
                budget -= 2;
                for p in 0..10 {
                    gear::money(&mut s, t, p, 800 + index * 100 + p);
                    gear::slots(&mut s, t, p);
                    combat::score(&mut s, t, p, index * 10);
                }
            }
            1 | 2 => {
                for p in (j - 1) * 5..j * 5 {
                    combat::life(&mut s, t, p, 100., 0.);
                }
                budget -= 5;
            }
            4 | 64 => {
                phase(&mut s, t, if j == 4 { 3 } else { 4 }, index);
                budget -= 2;
            }
            960 => {
                phase(&mut s, t, 5, index);
                result(&mut s, t, index, index < 12, index >= 12, 3);
                budget -= 1;
            }
            96..=888 if j % 8 == 0 => {
                let u = (j - 96) / 8;
                let p = u % 10;
                combat::Hit {
                    remaining: 99 - u / 10,
                    event_index: 1 + u / 10,
                    ..combat::Hit::new((p + 5) % 10, p)
                }
                .send(&mut s, t);
                budget -= 1;
            }
            _ => {}
        }
        if k == 11992 {
            switch(&mut s, t, 11, false);
            budget -= 2;
        }
        let calls = (0..budget)
            .map(|_| {
                serial += 1;
                (0, layout(vec![(0, uint(serial, 32))]))
            })
            .collect();
        s.calls(t, 6, None, 1, calls, false);
        if k % 250 == 249 {
            s.flush(&mut out);
        }
        if j == 499 {
            out.extend(snapshot(index, t, 10, "complete"));
        }
    }
    out
}

/// Read back each observation and check the budget before timing any producer.
pub fn witness(data: &[u8], blocks: u32) -> Value {
    let mut serial = 0u32;
    let mut saved = 0u32;
    let mut moves = 0u32;
    let mut hits = 0u32;
    let mut lives = 0u32;
    let mut builder = MatchBuilder::default();
    let options = ReadOptions::default()
        .with_checkpoints(true)
        .with_wire_values(true);
    let summary = ReplayReader
        .read_with_options(data, options, |event| {
            builder.observe(&event)?;
            match event {
                ReplayEvent::Records(rows) => {
                    for m in rows.movement {
                        let (tick, p) = (moves / 10, moves % 10);
                        assert_eq!(
                            (m.character_net_guid, m.timestamp, m.time_ms),
                            (40 + 2 * p, tick + 1, 1000 + (tick * 125 + 2) / 4)
                        );
                        moves += 1;
                    }
                    for row in rows.fields {
                        if row.field_name.as_deref() == Some("SyntheticTick.Serial") {
                            serial += 1;
                            assert_eq!(row.bit_count, 32);
                            assert_eq!(
                                row.raw_bits.as_deref(),
                                Some(serial.to_le_bytes().as_slice())
                            );
                        }
                    }
                    for obs in rows.wire_values.unwrap() {
                        use vrfkit::wire::Route;
                        match obs.route {
                            Route::DamagePoint | Route::SectionLifeChange => {
                                assert!(obs.value.is_ok(), "health call refused");
                                if obs.route == Route::DamagePoint {
                                    hits += 1;
                                } else {
                                    lives += 1;
                                }
                            }
                            _ => {}
                        }
                    }
                }
                ReplayEvent::Checkpoint(CheckpointEvent::Records { records, .. }) => {
                    for m in records.movement {
                        let (block, p) = (saved / 10, saved % 10);
                        assert_eq!(m.character_net_guid, 40 + 2 * p);
                        assert_eq!(m.pos_x, (2000 + 100 * block + p) as f32);
                        saved += 1;
                    }
                }
                _ => {}
            }
            Ok::<(), vrfkit::gameplay::MatchError>(())
        })
        .unwrap();
    let game = builder.finish(&summary).unwrap();
    let switches = u32::from(blocks >= 12);
    assert_eq!(summary.block_verdict(), ValidationVerdict::Passed);
    assert_eq!(summary.decode_error_count, 0);
    assert_eq!(summary.frames, 1000 * blocks);
    assert_eq!(summary.replay_data_chunks, u64::from(4 * blocks));
    assert_eq!(summary.checkpoints.chunks, u64::from(blocks));
    assert_eq!(summary.checkpoints.movement_rows, u64::from(saved));
    assert_eq!(game.rounds.played.len(), blocks as usize);
    assert_eq!(game.roster.players_with_team().count(), 10);
    assert_eq!(
        (moves, saved, hits, lives),
        (10000 * blocks, 10 * blocks, 100 * blocks, 10 * blocks)
    );
    assert_eq!(serial, 7383 * blocks - 2 * switches);
    assert_eq!(summary.network.rpcs, u64::from(blocks * 17500));
    json!({"blocks":blocks,"ticks":summary.frames,"motion":moves,"rpcs":summary.network.rpcs,
           "serials":serial,"damage":hits,"life":lives,"fields":summary.field_rows,
           "actors":summary.actor_rows,"chunks":summary.replay_data_chunks,
           "checkpoints":summary.checkpoints.chunks,"saved_motion":saved,"saved_fields":summary.checkpoints.field_rows})
}
