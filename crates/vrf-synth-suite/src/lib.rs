//! Generated fixtures only. No replay input, archive discovery, random seed or clock.
#![forbid(unsafe_code)]
mod combat;
mod core;
mod encoding;
mod gear;
mod ground;
pub mod scale;
mod shots;
mod utility;
mod wire;

use core::*;
use encoding::Build;
use vrf_testkit::BitWrite;
use wire::*;

pub const CASES: &[&str] = &[
    "s1",
    "rival-armor",
    "rays",
    "sparse-ray",
    "s2",
    "reuse",
    "duel",
    "lag",
    "s3",
    "s4",
    "s5",
    "s6",
    "s7",
    "s8",
    "swift-cn",
    "overtime",
    "short-handed",
    "award",
    "switch-tie",
];
pub const CONTROLS: &[&str] = &[
    "no-reviver",
    "future",
    "clip",
    "conflict",
    "reopen",
    "section-invalid",
    "partial",
    "schema-loss",
    "packet-cut",
    "truncated",
    "bad-phase",
    "bad-gzip",
];

fn one_round(s: &mut Stream, index: u32, start: u32, post: u32) {
    for (t, c) in [(start, 2), (start + 125, 3), (start + 1000, 4), (post, 5)] {
        phase(s, t, c, index);
    }
}
fn motion(s: &mut Stream) {
    for (t, x) in [
        (2500, 15.),
        (3500, 25.),
        (4500, 35.),
        (5500, 45.),
        (6500, 55.),
        (7500, 65.),
    ] {
        reset(s, t, 40, x);
    }
    for (t, x, z) in [
        (2980, 20., 0.),
        (3981, 30., 0.),
        (4510, -50000., -50000.),
        (4520, 40., 0.),
        (5510, 1e18, 0.),
        (5520, 50., 0.),
        (6500, 59., 0.),
        (6500, 60., 0.),
        (6510, 61., 0.),
        (6520, 62., 0.),
        (6530, 62., 500.),
        (6540, 62., 501.),
    ] {
        pose(s, t, 40, x, z, false);
    }
    s.close(7550, 40);
    s.open(7600, 60, HERO);
    s.props(7600, 20, vec![(198, guid(60))]);
    s.props(7600, 60, vec![(14, guid(20))]);
    pose(s, 7700, 60, 70., 0., false);
    // A closed second body must not supply an inserted sample.
    reset(s, 8500, 60, 80.);
    s.close(8510, 60);
    pose(s, 8600, 60, 82., 0., false);
    for (t, x) in [
        (3000, 110.),
        (3010, 111.),
        (4010, 112.),
        (4020, 113.),
        (5021, 114.),
        (5030, 115.),
    ] {
        pose(s, t, 42, x, 0., false);
    }
    // This clock has a packetless frame as well as a native event.
    s.packetless(9200);
    s.event(9200, "characterDeath", 8, &[42, 42], "CharacterDeath");
    revive(s, 9200, 22, 22);
    s.event(9200, "characterDeath", 8, &[42, 42], "CharacterDeath");
    revive(s, 11900, 22, 22);
    s.event(
        12000,
        "characterUltimateUsed",
        11,
        &[42],
        "CharacterUltimateUsed",
    );
    s.event(12000, "characterDeath", 8, &[42, 42], "CharacterDeath");
}
fn spike(s: &mut Stream, case: &str) {
    const BOMB: &str = "/Game/Equippables/Bomb/BombEquippable.BombEquippable_C";
    const PROXY: &str = "/Game/Characters/AggroBot/S0/Ability_Q/Pawn_Aggrobot_SeekerNade.Pawn_Aggrobot_SeekerNade_C";
    const TIMED: &str = "/Game/GameModes/Bomb/TimedBomb.TimedBomb_C";
    const EVENTS: &str = "/Game/GameModes/Components/Comp_BombEvents.Comp_BombEvents_C";
    s.schema.group(BOMB, 12, &[(11, "Owner", 1022089157)]);
    s.schema.group(PROXY, 14, &[(13, "Instigator", 220456479)]);
    s.schema.group(
        TIMED,
        23,
        &[
            (15, "TimeRemainingToExplode", 513457490),
            (16, "PlantedAtSite", 1767712565),
            (18, "BombDefuseState", 1734112453),
            (19, "CurrentDefuser", 199454979),
            (20, "DefuseProgress", 195753536),
            (22, "CurrentDefuseSection", 899085191),
        ],
    );
    s.schema
        .cache(EVENTS, 13, &[(12, "BombPlantStartRPC", 4239199107)]);
    s.schema.group(
        &format!("{EVENTS}:BombPlantStartRPC"),
        2,
        &[(0, "Planter", 3204108415), (1, "PlantSite", 2721616182)],
    );
    s.schema.path(306, 2, "Comp_BombEvents");
    s.open(3000, 60, BOMB);
    s.open(4000, 62, PROXY);
    s.props(4100, 60, vec![(11, guid(40))]);
    gear::equip(s, 4150, 0, 60);
    reset(s, 43500, 40, 15.);
    pose(s, 43980, 40, 16., 0., false);
    s.props(44100, 62, vec![(13, guid(40))]);
    s.props(44100, 60, vec![(11, guid(62))]);
    s.props(44100, 62, vec![(13, guid(42))]);
    reset(s, 44200, 42, 105.);
    pose(s, 44681, 42, 110., 0., false);
    s.calls(
        45000,
        2,
        Some((306, EVENTS)),
        13,
        vec![(12, layout(vec![(0, guid(42)), (1, uint(1, 2))]))],
        false,
    );
    s.close(45000, 60);
    let fresh = if case == "reopen" { 60 } else { 64 };
    s.open(46000, fresh, BOMB);
    s.props(46010, fresh, vec![(11, guid(40))]);
    s.calls(
        47000,
        2,
        Some((306, EVENTS)),
        13,
        vec![(12, layout(vec![(0, guid(40)), (1, uint(1, 2))]))],
        false,
    );
    s.open(48000, 66, TIMED);
    s.event(48000, "spikePlanted", 4, &[], "SpikePlanted");
    s.close(48001, fresh);
    s.props(
        48000,
        66,
        vec![
            (15, Bits::new().bits(45f64.to_bits(), 64).clone()),
            (16, uint(1, 2)),
        ],
    );
    s.props(
        49000,
        66,
        vec![(18, uint(1, 2)), (19, guid(42)), (22, uint(0, 32))],
    );
    s.props(
        50000,
        66,
        vec![(20, Bits::new().bits(1f64.to_bits(), 64).clone())],
    );
    s.props(
        52500,
        66,
        vec![(22, uint(if case == "section-invalid" { 3 } else { 1 }, 32))],
    );
    s.props(52600, 66, vec![(18, uint(0, 2)), (19, guid(0))]);
    s.props(54000, 66, vec![(18, uint(1, 2)), (19, guid(42))]);
    s.props(57500, 66, vec![(22, uint(2, 32))]);
    s.event(57500, "spikeDefused", 5, &[], "SpikeDefused");
}
fn snapshot(index: u32, t: u32, count: u32, variant: &str) -> Vec<u8> {
    let mut cp = Stream::default();
    roster(&mut cp, t, count, count, false, HERO);
    for p in 0..count {
        gear::money(&mut cp, t, p, 900 + index + p);
        pose(
            &mut cp,
            t,
            body(p),
            2000. + 100. * index as f32 + p as f32,
            0.,
            false,
        );
    }
    if variant == "schema-loss" {
        cp.schema.lose_movement();
    }
    if variant == "partial" {
        cp.unfinished(t);
    }
    cp.checkpoint(index, t)
}
fn mode(s: &mut Stream, case: &str, n: u32) {
    let swift = matches!(case, "s7" | "swift-cn");
    for i in 0..n {
        let t = 1000 + i * 2000;
        let attack = if swift {
            i < 4
        } else if i < 24 {
            i < 12
        } else {
            i % 2 == 0
        };
        if (swift && i == 4) || (!swift && (i == 12 || i >= 24)) {
            switch(s, t - 250, i, attack);
            for p in 0..2 {
                gear::money(s, t, p, 800);
            }
        }
        if i == 0 && n == 40 {
            phase(s, t, 2, i);
        }
        for (time, c) in [(t, 2), (t + 125, 3), (t + 500, 4), (t + 1500, 5)] {
            if i != 0 || n != 40 || c != 2 {
                phase(s, time, c, i);
            }
        }
        if i == 0 && n == 40 {
            s.calls(t, 2, None, GAME_SLOTS, vec![(13, vec![])], false);
        }
        result(s, t + 1500, i, attack, !attack, 3);
        for p in 0..2 {
            pose(s, t + 500, body(p), (100 * p + i) as f32, 0., false);
        }
    }
    if n == 40 {
        phase(s, 81000, 2, n);
    }
    if swift {
        reset(s, 1800, 40, 55.);
        pose(s, 2280, 40, 60., 0., false);
        s.event(2400, "characterDeath", 8, &[40, 42], "CharacterDeath");
        revive(s, 2600, 20, 22);
    }
}

/// Return one enumerated input. Every positive case is strictly below 50 KB.
pub fn generate(case: &str) -> Vec<u8> {
    assert!(CASES.contains(&case) || CONTROLS.contains(&case));
    let mut s = Stream::default();
    if case == "swift-cn" {
        s.build = Build::China;
    }
    let count = match case {
        "short-handed" => 10,
        "s2" | "lag" | "duel" | "reuse" => 6,
        _ => 2,
    };
    let active = if case == "short-handed" { 9 } else { count };
    roster(
        &mut s,
        500,
        count,
        active,
        matches!(case, "s7" | "swift-cn"),
        if case == "s2" { GUIDE } else { HERO },
    );
    let duration = match case {
        "s7" | "swift-cn" => {
            mode(&mut s, case, 8);
            17000
        }
        "overtime" => {
            mode(&mut s, case, 40);
            81500
        }
        "switch-tie" => {
            one_round(&mut s, 0, 1000, 5000);
            result(&mut s, 5000, 0, true, false, 3);
            phase(&mut s, 6000, 2, 1);
            switch(&mut s, 6125, 1, false);
            for (t, code) in [(6125, 3), (7000, 4), (11000, 5)] {
                phase(&mut s, t, code, 1);
            }
            result(&mut s, 11000, 1, false, true, 3);
            for p in 0..2 {
                for t in [1125, 2000, 6125, 7000] {
                    pose(&mut s, t, body(p), 100. * p as f32, 0., false);
                }
            }
            12000
        }
        _ => {
            for p in 0..active {
                for t in [1125, 2000] {
                    pose(
                        &mut s,
                        t,
                        body(p),
                        (p * 100) as f32,
                        0.,
                        case == "s1" && t == 1125 && p == 0,
                    );
                }
            }
            match case {
                "s3" | "reopen" | "section-invalid" => {
                    one_round(&mut s, 0, 1000, 58000);
                    spike(&mut s, case);
                    result(&mut s, 58000, 0, true, false, 1);
                    one_round(&mut s, 1, 59000, 69000);
                    result(&mut s, 69000, 1, true, false, 3);
                    70000
                }
                "s4" => {
                    utility::clocks(&mut s);
                    let mut prior = 1;
                    for i in 0..3 {
                        let start = 1000 + 5000 * i;
                        if i == 1 {
                            utility::transition(&mut s, 5750, prior, 6, i);
                            prior = 6;
                        }
                        for (delta, code) in [(0, 2), (125, 3), (1000, 4), (4000, 5)] {
                            utility::transition(&mut s, start + delta, prior, code, i);
                            prior = code;
                        }
                        result(
                            &mut s,
                            start + 4000,
                            i,
                            i == 0,
                            true,
                            if i == 0 { 0 } else { 3 },
                        );
                    }
                    gear::scenario(&mut s);
                    16000
                }
                _ => {
                    let index = if case == "clip" { 7 } else { 0 };
                    if case == "s5" {
                        utility::phases(&mut s);
                    } else {
                        one_round(&mut s, index, 1000, 11000);
                    }
                    result(
                        &mut s,
                        11000,
                        index,
                        true,
                        false,
                        if case == "award" { 5 } else { 3 },
                    );
                    match case {
                        "s1" => motion(&mut s),
                        "no-reviver" => {
                            s.event(2600, "characterDeath", 8, &[40, 42], "CharacterDeath");
                            revive(&mut s, 3000, 98, 22);
                            pose(&mut s, 3200, 42, 110., 0., false);
                        }
                        "rival-armor" => gear::rival(&mut s),
                        "rays" | "sparse-ray" => shots::scenario(&mut s, case == "sparse-ray"),
                        "s2" | "lag" | "duel" | "reuse" => combat::scenario(&mut s, case),
                        "s5" => {
                            utility::scenario(&mut s);
                            ground::scenario(&mut s);
                        }
                        "s6" | "schema-loss" | "partial" => gear::money(&mut s, 1500, 0, 800),
                        "conflict" => result(&mut s, 11001, 0, true, true, 0),
                        "award" => result(&mut s, 11000, 1, true, false, 5),
                        "s8" => result(&mut s, 11001, 0, true, false, 3),
                        _ => {}
                    }
                    12000
                }
            }
        }
    };
    let branch = if case == "future" {
        "++Ares-Core+release-14.00"
    } else {
        s.build.branch()
    };
    let mut out = preamble(branch, duration, matches!(case, "s7" | "swift-cn"));
    if case == "packet-cut" {
        s.cut_packet(9000);
    }
    if case == "bad-phase" {
        s.schema.bad_phase();
    }
    let first_chunk = out.len();
    s.flush(&mut out);
    if case == "s5" {
        out.extend(ground::checkpoint());
    }
    if matches!(case, "s6" | "schema-loss" | "partial") {
        for i in 0..3 {
            out.extend(snapshot(
                i,
                3000 + i * 2000,
                2,
                if i == 1 { case } else { "s6" },
            ));
        }
    }
    if case == "truncated" {
        let n =
            u32::from_le_bytes(out[first_chunk + 4..first_chunk + 8].try_into().unwrap()) as usize;
        out.truncate(first_chunk + 8 + n - 5);
    }
    if case == "bad-gzip" {
        // Deliberately invalid CRC on a complete stream. A separate test
        // exercises corruption and retry on the viewer gzip output.
        use std::io::Write;
        let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gzip.write_all(&out).unwrap();
        out = gzip.finish().unwrap();
        let crc = out.len() - 8;
        out[crc] ^= 1;
    }
    assert!(out.len() < 50000, "{case} is {} bytes", out.len());
    out
}
