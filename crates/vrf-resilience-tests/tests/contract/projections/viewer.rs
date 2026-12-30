#![forbid(unsafe_code)]

use serde_json::Value;
use std::io::Cursor;
use vrf_engine::ReplayReader;
use vrf_testkit::{
    Build,
    actor::Actor,
    chunk,
    container::replay_data_at,
    frame::Frame,
    movement::{self, Move, Update, viewer_replay},
};
use vrfkit::vrfview::{Builder, Bundle, Options, browser};

const BUILD: Build = Build::V1311;
const SAMPLES: u32 = 1030;

fn packet(moves: Vec<Move>) -> Vec<u8> {
    let actor = Actor::new(BUILD, 2, 4);
    let args = movement::rpc(1, &[(0, Update::new(54, moves))], None);
    actor
        .update(actor.calls(movement::SLOTS, &[(0, args)]))
        .packet()
}

fn corrections() -> Vec<u8> {
    let mut bytes = viewer_replay(BUILD);
    let mut order: Vec<_> = (0..SAMPLES).collect();
    // A late correction crosses both a chunk and the browser's order groups.
    // Retain a second, local regression to exercise page-local sorting.
    order.swap(260, 1025);
    order.swap(521, 522);
    for group in order.chunks(200) {
        let mut frames = Vec::new();
        for &i in group {
            let ms = 2000 + 125 * i;
            let mut frame = Frame::new(ms as f32 / 1000.);
            let wrong = Move::new(ms, [-1., 1., 1.], 0);
            let mut moves = Vec::new();
            match i {
                // With the two leading poses, these equal-key pairs straddle
                // the first native word page and the 256-move browser group.
                247 | 252 => moves.push(wrong),
                510 => {
                    frame.packet(packet(vec![wrong]));
                }
                _ => {}
            }
            let y = if i % 2 == 0 { -0. } else { 0. };
            moves.push(Move::new(ms, [i as f32, y, 1.], 0));
            if i == 762 {
                // Decode retains the valid prefix. NaN must never become a
                // sample or overwrite the earlier observation in this RPC.
                moves.push(Move::new(ms, [f32::NAN, 0., 1.], 0));
            }
            frame.packet(packet(moves)).write_to(&mut frames);
        }
        let lo = 2000 + 125 * group.iter().min().unwrap();
        let hi = 2000 + 125 * group.iter().max().unwrap();
        bytes.extend(chunk(1, &replay_data_at(lo, hi, &frames, frames.len())));
    }
    bytes
}

fn compact(view: &Bundle) -> Vec<u8> {
    let mut bytes = Vec::new();
    view.write_json(&mut bytes).unwrap();
    bytes
}

#[test]
fn stable_ties_and_signed_zero_survive_page_rollover_and_reordering() {
    let input = corrections();
    let options = Options::default();
    let (bundle, len) =
        browser::convert_counted(&mut Cursor::new(&input), |_, _, _| Ok(())).unwrap();
    let expected = compact(&bundle);
    assert_eq!(expected.len(), len as usize);
    assert_eq!(bundle.diagnostics()["duplicateTimes"], 4);
    assert_eq!(bundle.counts()["movement"], u64::from(SAMPLES + 1));
    for serial in [false, true] {
        let projected = ReplayReader::new(options.requirements().with_serial(serial))
            .project(&input, Builder::new(options))
            .unwrap();
        assert_eq!(projected.summary.movement_rows, u64::from(SAMPLES + 5));
        assert_eq!(projected.summary.decode.movement_component_errors, 1);
        assert!(compact(&projected.value) == expected, "serial={serial}");
    }

    // Equality between readers alone would miss a common ordering or
    // last-write-wins regression. Check every published pose independently.
    let doc: Value = serde_json::from_slice(&expected).unwrap();
    let samples = doc["tracks"][0]["samples"].as_array().unwrap();
    assert_eq!(samples.len(), 6 * (1 + SAMPLES as usize));
    assert_eq!(
        (samples[0].as_u64(), samples[1].as_f64()),
        (Some(1250), Some(2.))
    );
    for (i, pose) in samples[6..].chunks_exact(6).enumerate() {
        assert_eq!(pose[0], 2000 + 125 * i);
        assert_eq!(pose[1], i as f64);
        let y: f64 = if i % 2 == 0 { -0. } else { 0. };
        assert_eq!(pose[2].as_f64().unwrap().to_bits(), y.to_bits());
        assert_eq!(
            (pose[3].as_f64(), pose[4].as_f64(), pose[5].as_f64()),
            (Some(1.), Some(0.), Some(0.))
        );
    }
}
