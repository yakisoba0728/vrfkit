#![forbid(unsafe_code)]
//! Reproducible, invented replay streams. No external input is read by an encoder.
mod combat;
mod economy;
mod effects;
pub mod evidence;
mod flight;
mod ground;
mod rounds;
pub mod scale;
mod scenarios;
mod scene;

use flate2::{Compression, bufread::GzDecoder, write::GzEncoder};
use scene::{Lineup, Scene, body, snapshot};
use std::io::{Read, Write};
use vrf_testkit::{Build, Header, Info, Replay, event::EventKind};

pub const CASES: &[&str] = &[
    "s1",
    "s2",
    "s3",
    "s4",
    "s5",
    "s6",
    "s7",
    "s8",
    "rival-armor",
    "rays",
    "sparse-ray",
    "reuse",
    "duel",
    "lag",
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
pub const MARKER: &str = "synthetic-private-marker";
pub fn inventory() -> impl Iterator<Item = &'static str> {
    CASES.iter().chain(CONTROLS).copied()
}

/// Require one reproducible gzip member and a valid CRC and length. Bound
/// expansion by the independently obtained plain output plus one byte.
pub fn check_gzip(bytes: &[u8], expected: &[u8]) -> Result<(), &'static str> {
    if !bytes.starts_with(&[31, 139, 8, 0, 0, 0, 0, 0]) || bytes.get(9) != Some(&255) {
        return Err("unexpected gzip header");
    }
    let mut decoder = GzDecoder::new(bytes);
    let mut plain = Vec::new();
    decoder
        .by_ref()
        .take(expected.len() as u64 + 1)
        .read_to_end(&mut plain)
        .map_err(|_| "invalid gzip stream")?;
    if !decoder.into_inner().is_empty() || plain != expected {
        return Err("extra data or different gzip projection");
    }
    Ok(())
}

pub fn generate(case: &str) -> Vec<u8> {
    assert!(inventory().any(|name| name == case), "unknown recipe");
    let build = if case == "swift-cn" {
        Build::VChina1311
    } else {
        Build::V1311
    };
    let swift = matches!(case, "s7" | "swift-cn");
    let count = match case {
        "short-handed" => 10,
        "s2" | "lag" | "duel" | "reuse" => 6,
        _ => 2,
    };
    let active = count - u32::from(case == "short-handed");
    let mut s = Scene::new(build);
    s.game(500, swift, case == "bad-phase");
    let lineup = match case {
        "s2" => Lineup::ScoutOwner,
        _ if swift => Lineup::Swift,
        _ => Lineup::Standard,
    };
    s.roster(500, count, active, lineup);
    s.teams(500, count);
    s.rounds(case);
    if !swift && case != "overtime" {
        for p in 0..active {
            for ms in [1125, 2000, 6125, 7000]
                .into_iter()
                .take(if case == "switch-tie" { 4 } else { 2 })
            {
                s.movement(
                    ms,
                    body(p),
                    [100. * p as f32, 100., 0.],
                    case == "s1" && p == 0 && ms == 1125,
                );
            }
        }
    }
    match case {
        "s1" => s.motion(),
        "s2" | "duel" | "lag" | "reuse" => s.combat(case),
        "s3" | "reopen" | "section-invalid" => s.objective(case),
        "s4" | "rival-armor" => s.armor(case == "rival-armor"),
        "s5" => {
            s.casts();
            s.flights();
            s.effects();
            s.blinds();
            s.projectile();
            s.barriers();
            s.patches();
        }
        "rays" | "sparse-ray" => s.shots(case == "sparse-ray"),
        "s6" | "partial" | "schema-loss" => s.money(1500, 0, 800),
        "s7" | "swift-cn" | "no-reviver" => {
            if swift {
                s.reset(1800, 40, 55.);
                s.movement(2280, 40, [60., 100., 0.], false);
            }
            s.events.push((
                if swift { 2400 } else { 2600 },
                EventKind::CharacterDeath {
                    instigator: 40,
                    victim: 42,
                },
            ));
            s.revive(if swift { 2600 } else { 3000 }, if swift { 20 } else { 98 });
            if !swift {
                s.movement(3200, 42, [110., 100., 0.], false);
            }
        }
        "packet-cut" => {
            s.frame(9000).packet([0]);
        }
        _ => (),
    }
    let duration_ms = match case {
        "s7" | "swift-cn" => 17000,
        "overtime" => 81500,
        "s3" | "reopen" | "section-invalid" => 70000,
        "s4" => 16000,
        _ => 12000,
    };
    let info = Info {
        duration_ms,
        compressed: matches!(case, "s5" | "s6" | "partial" | "schema-loss"),
        friendly_name: MARKER,
        ..Info::default()
    };
    let mut header = Header::for_build(build);
    if swift {
        header.game_data = vec!["valorant", "swiftplay"];
    }
    if case == "future" {
        header.branch = "++Ares-Core+release-14.00";
        header.version = [14, 0, 0];
    }
    let mut replay = Replay::from_parts(&info, &header);
    s.write_events(&mut replay);
    s.write_main(&mut replay);
    if matches!(case, "s6" | "partial" | "schema-loss") {
        for index in 0..3 {
            snapshot(&mut replay, index, 3000 + 2000 * index, 2, case);
        }
    }
    if case == "s5" {
        let mut saved = Scene::new(build);
        saved.volume_schema();
        saved.roster(3000, 2, 2, Lineup::Standard);
        saved.money(3000, 1, 1200);
        let frame = saved.frame(3000).encode();
        replay.checkpoint(0, 3000, &saved.schema.encode(&frame));
    }
    let mut bytes = replay.finish();
    if case == "truncated" {
        bytes.truncate(bytes.len() - 5);
    }
    if case == "bad-gzip" {
        let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
        encoder.write_all(&bytes).unwrap();
        bytes = encoder.finish().unwrap();
        let trailer = bytes.len() - 8;
        bytes[trailer] ^= 1;
    }
    assert!(
        bytes.len() < 50000,
        "{case} exceeds the small fixture limit"
    );
    bytes
}
