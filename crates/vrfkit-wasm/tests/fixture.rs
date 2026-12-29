//! The optional export directory is only for local browser ABI tests.

#![forbid(unsafe_code)]

mod support;

use std::{fs, io::Cursor, path::PathBuf};
use vrfkit::{
    gameplay,
    vrfview::{
        Options,
        browser::{self, Failure, Phase},
    },
};

#[test]
fn emit_browser_fixture() {
    let export = std::env::var_os("VRFKIT_SYNTH_DIR").map(PathBuf::from);
    for (compressed, label) in [(false, "plain"), (true, "stored")] {
        let data = support::replay(compressed, true);
        let (native, summary) = Options::default().read(&data).unwrap();
        let (game, game_summary) = gameplay::read(&data).unwrap();
        assert_eq!(game.roster.players().count(), 1);
        assert_eq!(summary.movement_rows, 4);
        assert_eq!(game_summary.movement_rows, summary.movement_rows);
        assert_eq!(summary.skipped_checkpoint_chunks, 2);
        assert_eq!(native.diagnostics()["duplicateTimes"], 3);
        assert_eq!(native.counts()["movement"], 1);

        let mut progress = vec![];
        let imported = browser::read(&mut Cursor::new(&data), |phase, done, total| {
            progress.push((phase, done, total));
            Ok(())
        })
        .unwrap();
        let n = data.len() as u32;
        assert_eq!(progress.len(), 11);
        for (steps, phase) in progress
            .chunks_exact(5)
            .zip([Phase::Evidence, Phase::Motion])
        {
            assert_eq!(steps[0], (phase, 0, n));
            assert_eq!(steps[4], (phase, n, n));
            assert!(steps.windows(2).all(|pair| pair[0].1 < pair[1].1));
        }
        assert_eq!(progress[10], (Phase::Build, 0, 0));

        let expected = serde_json::to_vec(&native).unwrap();
        let mut actual = Vec::new();
        imported.write_json(&mut actual).unwrap();
        assert_eq!(actual, expected);
        let json = std::str::from_utf8(&actual).unwrap();
        assert!(!json.contains(support::PRIVATE));
        assert!(!json.contains(&support::subject()));
        let doc: serde_json::Value = serde_json::from_slice(&actual).unwrap();
        assert_eq!(doc["format"], "vrfview");
        assert_eq!(doc["version"], 1);
        assert_eq!(doc["players"][0]["label"], "Player 1");
        assert_eq!(
            doc["tracks"][0]["samples"],
            serde_json::json!([1250, 2.0, -2.0, 3.0, 90.0, 45.0])
        );
        assert_eq!(doc["provenance"]["source"], "vrfkit");
        assert_eq!(doc["provenance"]["redacted"], true);
        assert_eq!(doc["provenance"]["sampleHz"], 12);
        if let Some(dir) = &export {
            fs::write(dir.join(format!("{label}.bin")), data).unwrap();
            fs::write(dir.join(format!("{label}.json")), expected).unwrap();
        }
    }
}

#[test]
fn unbound_body_corruption_and_callbacks_only_return_categories() {
    let missing = support::replay(false, false);
    assert!(matches!(
        browser::read(&mut Cursor::new(&missing), |_, _, _| Ok(())),
        Err(Failure::Movement)
    ));
    let data = support::replay(true, true);
    for phase in [Phase::Evidence, Phase::Motion, Phase::Build] {
        let result = browser::read(&mut Cursor::new(&data), |at, _, _| {
            if at == phase {
                Err(Failure::Callback)
            } else {
                Ok(())
            }
        });
        assert!(matches!(result, Err(Failure::Callback)));
    }
    assert!(matches!(
        browser::read(&mut Cursor::new(&data[..data.len() - 1]), |_, _, _| Ok(())),
        Err(Failure::Container)
    ));
}

#[test]
fn equal_time_queue_accepts_the_limit_and_refuses_the_next_packet() {
    // Each full packet adds two updates at the common frame timestamp.
    let mut data = support::with_corrections(false, true, 4094);
    let at_limit = browser::read(&mut Cursor::new(&data), |_, _, _| Ok(())).unwrap();
    assert_eq!(at_limit.counts()["movement"], 1);
    assert_eq!(at_limit.diagnostics()["duplicateTimes"], 8191);
    data = support::with_corrections(false, true, 4095);
    let (native, _) = Options::default().read(&data).unwrap();
    assert_eq!(native.diagnostics()["duplicateTimes"], 8193);
    assert!(matches!(
        browser::read(&mut Cursor::new(&data), |_, _, _| Ok(())),
        Err(Failure::OrderLimit)
    ));
    if let Some(dir) = std::env::var_os("VRFKIT_SYNTH_DIR") {
        fs::write(PathBuf::from(dir).join("order-limit.bin"), data).unwrap();
    }
}
