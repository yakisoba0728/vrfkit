#![forbid(unsafe_code)]

//! Public projection contracts exercised exclusively with synthetic replays.

#[cfg(feature = "browser")]
#[path = "contract/browser.rs"]
mod browser;
#[cfg(all(feature = "gzip", not(target_arch = "wasm32")))]
#[path = "contract/gzip.rs"]
mod gzip;

use serde_json::{Value, json};
use std::io;
use vrf_engine::{CheckpointMode, Decoded, MovementMode, ReadError, ReplayReader, Route, Routes};
use vrf_testkit::{Build, Header, Info, Replay, movement::viewer_replay};
use vrf_view::{Builder, Bundle, Options, SampleRate, ViewError, read};

fn encode(bundle: &Bundle) -> Vec<u8> {
    let mut bytes = vec![];
    let sink: &mut dyn io::Write = &mut bytes;
    bundle.write_json(sink).unwrap();
    bytes
}

fn header(info: &Info<'_>, header: &Header<'_>) -> Vec<u8> {
    let original = viewer_replay(Build::V1210);
    let preamble = Replay::default().finish();
    let mut bytes = Replay::from_parts(info, header).finish();
    bytes.extend_from_slice(original.strip_prefix(preamble.as_slice()).unwrap());
    bytes
}

#[test]
fn policy_uses_only_required_companions_and_skips_checkpoints() {
    let options = Builder::default().requirements();
    assert_eq!(options.movement(), MovementMode::Rows);
    assert_eq!(options.checkpoints(), CheckpointMode::Skip);
    assert_eq!(
        options.routes(),
        Routes::only(&[
            Route::DamageBase,
            Route::DamagePoint,
            Route::Heal,
            Route::SectionLifeChange,
            Route::OverhealDecay,
            Route::MultiContents,
            Route::ActiveBlinds,
            Route::LocationPlay,
            Route::Resurrect,
            Route::ResetForRespawn,
            Route::RoundResults,
            Route::ArmorSetOwner,
            Route::ArmorClearOwner,
            Route::ArmorSetLife,
        ])
    );
}

#[test]
fn rate_validation_and_both_reader_interfaces_agree() {
    let bytes = viewer_replay(Build::V1210);
    assert_eq!(Options::default().sample_hz(), 12);
    assert_eq!(SampleRate::ALL.hz(), 0);
    for hz in [0, 1, 4, 12, 119, 999, 1000] {
        let options = Options::default().with_sample_rate(SampleRate::try_from(hz).unwrap());
        assert_eq!(options.with_sample_hz(hz).unwrap(), options);
        let projected: Decoded<Bundle> = options.read(&bytes).unwrap();
        let builder = Builder::new(options);
        let composed = ReplayReader::new(builder.requirements())
            .project(&bytes, builder)
            .unwrap();
        assert_eq!(encode(&projected.value), encode(&composed.value));
        assert_eq!(
            serde_json::to_value(&projected.value).unwrap()["provenance"]["sampleHz"],
            hz
        );
    }
    for hz in [1001, u16::MAX] {
        assert!(matches!(SampleRate::try_from(hz), Err(ViewError::Rate)));
    }
}

#[test]
fn v1_document_joins_a_late_roster_and_omits_absent_optional_fields() {
    let bytes = viewer_replay(Build::V1210);
    let decoded = read(&bytes, Options::default()).unwrap();
    let bundle = decoded.value;
    assert_eq!(decoded.summary.movement_rows, 2);
    assert_eq!(bundle.counts()["movement"], 1);
    assert_eq!(bundle.diagnostics()["duplicateTimes"], 1);
    assert_eq!(bundle.layers()["movement"], "present");
    assert_eq!(bundle.layers()["teams"], "unavailable");
    assert_eq!(bundle.layers()["rounds"], "partial");
    let bytes = encode(&bundle);
    assert_eq!(bytes, serde_json::to_vec(&bundle).unwrap());
    let text = std::str::from_utf8(&bytes).unwrap();
    assert!(text.starts_with(
        r#"{"format":"vrfview","version":1,"map":{"name":"Unknown map"},"players":["#
    ));
    assert!(text.ends_with('}') && !text.contains('\n'));
    assert!(!text.contains(&"a".repeat(12)));
    let doc: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(
        doc["players"],
        json!([{"id":1,"team":null,"label":"Player 1","agent":null}])
    );
    assert_eq!(
        doc["tracks"],
        json!([{"p":1,"samples":[1250,2.0,-2.0,3.0,180.0,0.0]}])
    );
    assert_eq!(doc["rounds"][0]["start"], 1000);
    assert_eq!(doc["rounds"][0]["end"], 60_000);
    assert!(doc["rounds"][0].get("live").is_none());
    assert_eq!(doc["provenance"]["redacted"], true);
    assert_eq!(doc["provenance"]["tables"]["movement"], 2);
    assert_eq!(doc["provenance"]["build"], Build::V1210.branch());
}

#[test]
fn only_an_exact_public_level_package_can_leave_the_header() {
    let mut header_fields = Header::default();
    let info = Info {
        friendly_name: "private-title",
        duration_ms: -1,
        ..Info::default()
    };
    header_fields.levels = vec![("/Game/Maps/Ascent/Ascent?private-option", 0)];
    header_fields.game_data.push("private-game");
    for public in [false, true] {
        if public {
            header_fields.levels.push(("/Game/Maps/Triad/Triad", 7));
        }
        let source = header(&info, &header_fields);
        let bundle = Options::default().read(&source).unwrap().value;
        let bytes = encode(&bundle);
        assert!(!std::str::from_utf8(&bytes).unwrap().contains("private-"));
        let doc: Value = serde_json::from_slice(&bytes).unwrap();
        if public {
            assert_eq!(
                doc["map"],
                json!({"name":"Triad","url":"/Game/Maps/Triad/Triad"})
            );
        } else {
            assert_eq!(doc["map"], json!({"name":"Unknown map"}));
        }
        assert_eq!(doc["rounds"][0]["end"], 1501);
        assert!(doc["provenance"]["manifest"].get("duration_ms").is_none());
    }
}

#[test]
fn parser_projection_and_writer_failures_remain_distinguishable() {
    assert!(matches!(
        Options::default().read(&[0]),
        Err(ReadError::Replay(_))
    ));
    assert!(matches!(
        Options::default().read(&Replay::default().finish()),
        Err(ReadError::Consumer(ViewError::Roster))
    ));
    struct Closed;
    impl io::Write for Closed {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::ErrorKind::BrokenPipe.into())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let doc = Options::default()
        .read(&viewer_replay(Build::V1210))
        .unwrap();
    let error = doc.value.write_json(&mut Closed).unwrap_err();
    assert_eq!(error.io_error_kind(), Some(io::ErrorKind::BrokenPipe));
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn standalone_paths_match_buffered_input() {
    let dir = vrf_testkit::TestDir::temp();
    let path = dir.join("fixture");
    let short = viewer_replay(Build::V1210);
    // A large skipped checkpoint must agree on the prefetched native
    // reader and the standalone seek reader.
    let mut long = short.clone();
    let mut extra = Replay::default();
    extra.checkpoint(0, 1600, &vec![0; 1 << 20]);
    long.extend_from_slice(&extra.finish()[Replay::default().finish().len()..]);
    let options = Options::default();
    for bytes in [short, long] {
        std::fs::write(&path, &bytes).unwrap();
        let expected = encode(&options.read(&bytes).unwrap().value);
        assert_eq!(encode(&options.read_path(&path).unwrap().value), expected);
        assert_eq!(
            encode(&vrf_view::read_path(&path, options).unwrap().value),
            expected
        );
    }
}
