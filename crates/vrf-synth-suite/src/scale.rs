#![forbid(unsafe_code)]
//! Fixed work per block. Consume at most 250 ticks of packet buffers before
//! flushing a data chunk, while the decoder keeps its main channel state.
use crate::scene::{Scene, body, movement_call, snapshot, word};
use serde::Serialize;
use vrf_engine::{
    CheckpointEvent, CheckpointMode, ReadOptions, ReplayEvent, ReplayReader, Route, Routes, Verdict,
};
use vrf_testkit::{Build, Header, Info, Replay, movement::SLOTS, replication::layout};

const PULSE: &str = "/Script/Synthetic.TickSource";
const TICKS: u32 = 1000;
pub const MAX_BLOCKS: u32 = 20;
fn ms(k: u32) -> u32 {
    1000 + (125 * k + 2) / 4
}
fn position(k: u32, p: u32) -> [f32; 3] {
    let wave = |i: u32| 64 - (i % 128).abs_diff(64);
    [
        (200 * p + 4 * wave(k + 7 * p)) as f32,
        (100 + 100 * (p % 5) + 2 * wave(k + 17 * p)) as f32,
        0.,
    ]
}

pub fn generate(blocks: u32) -> Vec<u8> {
    encode(blocks, position)
}

fn encode(blocks: u32, coordinates: impl Fn(u32, u32) -> [f32; 3]) -> Vec<u8> {
    assert!((1..=MAX_BLOCKS).contains(&blocks));
    let info = Info {
        duration_ms: ms(blocks * TICKS) as i32,
        compressed: true,
        ..Default::default()
    };
    let mut output = Replay::from_parts(&info, &Header::for_build(Build::V1311));
    let mut s = Scene::new(Build::V1311);
    s.game(1000, false, false);
    s.roster(1000, 10, 10, false);
    s.teams(1000, 10);
    s.combat_schema(10);
    s.path(17, 0, PULSE);
    s.cache(PULSE, 1, &[(0, "SyntheticTick", 1)]);
    s.declare(&format!("{PULSE}:SyntheticTick"), 2, &[(0, "Serial", 2)]);
    s.open(1000, 6, 17);
    let mut serial = 0;
    let mut chunk = vec![];
    for tick in 0..blocks * TICKS {
        let t = ms(tick);
        let block = tick / TICKS;
        let within = tick % TICKS;
        let moves = (0..10)
            .map(|p| {
                movement_call(
                    body(p),
                    tick + 1,
                    coordinates(tick, p),
                    ((p % 2) * 16384) as u16,
                )
            })
            .collect();
        s.rpc(t, 4, SLOTS, moves);
        let mut remaining = 7 + tick % 2;
        match within {
            0 | 4 | 64 | 960 => {
                let phase = match within {
                    0 => 2,
                    4 => 3,
                    64 => 4,
                    _ => 5,
                };
                s.phase(t, block, phase);
                remaining -= if phase == 5 { 1 } else { 2 };
                if phase == 2 {
                    for p in 0..10 {
                        s.money(t, p, 800 + 100 * block + p);
                    }
                }
                if phase == 5 {
                    s.result(t, block, block < 12, block >= 12, 3);
                }
            }
            1 | 2 => {
                let first = (within - 1) * 5;
                for p in first..first + 5 {
                    s.restore(t, p);
                }
                remaining -= 5;
            }
            96..=888 if within % 8 == 0 => {
                let hit = (within - 96) / 8;
                let target = hit % 10;
                s.damage(t, (target + 5) % 10, target, 1 + hit / 10, false);
                remaining -= 1;
            }
            992 if block == 11 => {
                s.switch(t, block, false);
                remaining -= 2;
            }
            _ => (),
        }
        let sequence = (0..remaining)
            .map(|_| {
                serial += 1;
                (0, layout(&[(0, word(serial))]))
            })
            .collect();
        s.rpc(t, 6, 1, sequence);
        let mut frame = s.frames.remove(&t).unwrap();
        frame.time_seconds = 1. + tick as f32 / 32.;
        if tick == 0 {
            frame.schema(&s.schema);
        }
        frame.write_to(&mut chunk);
        if tick % 250 == 249 {
            s.write_events(&mut output);
            output.data(ms(tick - 249), t, &chunk);
            chunk.clear();
            if within == 499 {
                snapshot(&mut output, block, t, 10, "scale");
            }
        }
    }
    output.finish()
}

#[test]
fn witness_rejects_one_changed_coordinate_in_an_otherwise_valid_stream() {
    let changed = encode(1, |tick, slot| {
        let mut xyz = position(tick, slot);
        if (tick, slot) == (500, 3) {
            xyz[0] += 1.;
        }
        xyz
    });
    let valid = ReplayReader::new(ReadOptions::default())
        .validate(&changed)
        .unwrap();
    assert_eq!(valid.block_verdict(), Verdict::Passed);
    assert_eq!(witness(&changed, 1), Err("movement mismatch"));
}

#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct Work {
    pub blocks: u32,
    pub ticks: u32,
    pub motion: u64,
    pub rpcs: u64,
    pub serials: u32,
    pub damage: u32,
    pub life: u32,
    pub fields: u64,
    pub actors: u64,
    pub chunks: u64,
    pub checkpoints: u64,
    pub saved_motion: u64,
    pub saved_fields: u64,
}

/// Independently check each coordinate, frame clock, typed call and serial.
/// Refuse a syntactically valid workload whose contents have changed.
pub fn witness(bytes: &[u8], blocks: u32) -> Result<Work, &'static str> {
    if !(1..=MAX_BLOCKS).contains(&blocks) {
        return Err("invalid block count");
    }
    let reader = ReplayReader::new(
        ReadOptions::default()
            .with_checkpoints(CheckpointMode::Include)
            .with_routes(Routes::only(&[
                Route::DamagePoint,
                Route::SectionLifeChange,
                Route::RoundResults,
            ])),
    );
    let mut serials = 0u32;
    let (mut damage, mut life, mut rounds) = (0, 0, 0);
    let (mut moves, mut saved) = (0u32, 0u32);
    let summary = reader
        .read(bytes, &mut |event: ReplayEvent<'_>| {
            match event {
                ReplayEvent::Records(rows) => {
                    for m in rows.movement {
                        let (k, p) = (moves / 10, moves % 10);
                        // Alternate derivation using the two half-periods.
                        let wave = |n: u32| {
                            let v = n % 128;
                            v.min(128 - v)
                        };
                        let x = 200 * p + 4 * wave(k + 7 * p);
                        let y = 100 * (1 + p % 5) + 2 * wave(k + 17 * p);
                        if (m.time_ms, m.timestamp, m.character_net_guid)
                            != (1000 + 31 * k + (k + 2) / 4, k + 1, 40 + 2 * p)
                            || [m.pos_x, m.pos_y, m.pos_z, m.yaw]
                                != [x as f32, y as f32, 0., 90. * (p % 2) as f32]
                        {
                            return Err("movement mismatch");
                        }
                        moves += 1;
                    }
                    for row in rows.fields {
                        if row.field_name.as_deref() == Some("SyntheticTick.Serial") {
                            serials += 1;
                            if row.raw_bits.as_deref() != Some(serials.to_le_bytes().as_slice())
                                || row.bit_count != 32
                            {
                                return Err("serial mismatch");
                            }
                        }
                    }
                    for obs in rows.wire_values.ok_or("capture disabled")? {
                        if obs.value.is_err() {
                            return Err("typed observation refused");
                        }
                        match obs.route {
                            Route::DamagePoint => damage += 1,
                            Route::SectionLifeChange => life += 1,
                            Route::RoundResults => rounds += 1,
                            _ => return Err("unexpected route"),
                        }
                    }
                }
                ReplayEvent::Checkpoint(CheckpointEvent::Records { records, .. }) => {
                    for m in records.movement {
                        let (b, p) = (saved / 10, saved % 10);
                        if (m.character_net_guid, m.time_ms, m.pos_x)
                            != (40 + 2 * p, ms(b * TICKS + 499), (2000 + 100 * b + p) as f32)
                        {
                            return Err("saved pose mismatch");
                        }
                        saved += 1;
                    }
                }
                _ => (),
            }
            Ok(())
        })
        .map_err(|e| match e {
            vrf_base::ReadError::Consumer(message) => message,
            _ => "workload read failed",
        })?;
    let b = u64::from(blocks);
    let cp = summary.checkpoints;
    if summary.block_verdict() != Verdict::Passed
        || summary.decode_error_count != 0
        || summary.frames != blocks * TICKS
        || summary.replay_data_chunks != 4 * b
        || cp.chunks != b
        || summary.network.rpcs != 17500 * b
        || summary.movement_rows != 10000 * b
        || cp.movement_rows != 10 * b
        || (moves, saved, life, damage, rounds)
            != (
                10000 * blocks,
                10 * blocks,
                10 * blocks,
                100 * blocks,
                blocks,
            )
        || serials != 7383 * blocks - 2 * u32::from(blocks >= 12)
        || summary.players.len() != 10
    {
        return Err("workload census mismatch");
    }
    Ok(Work {
        blocks,
        ticks: summary.frames,
        motion: summary.movement_rows,
        rpcs: summary.network.rpcs,
        serials,
        damage,
        life,
        fields: summary.field_rows,
        actors: summary.actor_rows,
        chunks: summary.replay_data_chunks,
        checkpoints: cp.chunks,
        saved_motion: cp.movement_rows,
        saved_fields: cp.field_rows,
    })
}
