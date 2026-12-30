#![forbid(unsafe_code)]
//! Fixed work per block. Consume at most 250 ticks of packet buffers before
//! flushing a data chunk, while the decoder keeps its main channel state.

mod projection;
mod verify;

use crate::scene::{GAME, MONEY, OWNER, Scene, TEAM, body, movement_call, player, word};
pub use projection::{check_gameplay, check_viewer};
use serde::Serialize;
pub use verify::witness;
#[cfg(test)]
use vrf_engine::{ReadOptions, ReplayReader, Verdict};
use vrf_testkit::{
    Build, Header, Info, Replay,
    movement::{PLAYER_STATE, SLOTS},
    replication::{guid, layout},
};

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

/// Both namespaces carry complete team, game and economy declarations,
/// including slots for values that this particular match never changes.
fn match_roster(t: u32) -> Scene {
    let mut scene = Scene::new(Build::V1311);
    scene.game(t, false, false);
    scene.roster(t, 10, 10, false);
    // Both native classes belong to the same script package. Keep one
    // parent GUID in each namespace as in the fixed-work reference.
    let (package, leaf) = OWNER.rsplit_once('.').unwrap();
    assert_eq!(TEAM.rsplit_once('.').unwrap().0, package);
    let team = scene.schema.guids.iter().find(|g| g.id == 9).unwrap();
    scene.path(43, team.outer, leaf);
    scene.team_report(t, 10, 43);
    scene.extend_group(TEAM, &[(20, "Wins", 1645329855), (21, "Points", 438473869)]);
    scene.extend_group(
        MONEY,
        &[
            (3, "StartOfRoundMoney", 920301311),
            (4, "TotalMoneyGranted", 3974878511),
        ],
    );
    scene.extend_group(
        GAME,
        &[
            (50, "WinningTeam", 2491438094),
            (51, "WinningTeamPoints", 4138790570),
            (52, "CompletionState", 1086860633),
            (114, "PenalizedPlayers", 2079537864),
            (115, "PenalizedPlayers", 955739231),
        ],
    );
    scene
}

fn score(s: &mut Scene, t: u32, p: u32, points: u32) {
    s.component(
        t,
        player(p),
        380 + 2 * p,
        49,
        true,
        layout(&[(2, word(points))]),
    );
}

// The score pointer, its initial value, and the three combat counters
// precede the first reset. Later resets reuse those component identities.
fn scoreboard(s: &mut Scene) {
    let stats = "/Script/ShooterGame.BasicCombatStatsComponent";
    let scores = "/Script/ShooterGame.PlayerScoreComponent";
    s.extend_group(PLAYER_STATE, &[(37, "PlayerScoreComponent", 2775027286)]);
    s.path(41, 0, stats);
    s.path(49, 0, scores);
    s.declare(
        stats,
        5,
        &[
            (2, "AggregateKills", 1809942570),
            (3, "AggregateDeaths", 2265733878),
            (4, "AggregateAssists", 4072814933),
        ],
    );
    s.declare(scores, 3, &[(2, "Score", 2734335126)]);
    for p in 0..10 {
        let counters = 360 + 2 * p;
        let points = 380 + 2 * p;
        s.path(counters, player(p), "BasicCombatStatsComponent");
        s.path(points, player(p), "PlayerScoreComponent");
        s.props(1000, player(p), vec![(37, guid(points))]);
        score(s, 1000, p, 0);
        s.component(
            1000,
            player(p),
            counters,
            41,
            true,
            layout(&[(2, word(0)), (3, word(0)), (4, word(0))]),
        );
    }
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
    let mut s = match_roster(1000);
    s.combat_schema(10);
    s.archetype(
        507,
        "/Game/DamageTypesShared/DmgType_FallDamage.DmgType_FallDamage_C",
    );
    scoreboard(&mut s);
    s.full_inventories(1000, 10);
    s.archetype(17, PULSE);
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
                        s.loadout(t, p, true);
                        score(&mut s, t, p, block * 10);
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
                s.damage(
                    t,
                    (target + 5) % 10,
                    target,
                    1 + hit / 10,
                    false,
                    [120, 100, 70],
                );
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
                let mut saved = match_roster(t);
                saved.saved_players(block, t, 10);
                let frame = saved.frame(t).encode();
                output.checkpoint(block, t, &saved.schema.encode(&frame));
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
