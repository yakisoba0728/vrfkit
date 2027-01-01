//! Exercise the same private modules as the cdylib without binding JS on host.
#![forbid(unsafe_code)]

#[path = "../src/output.rs"]
mod output;
#[path = "../src/reports.rs"]
mod reports;
#[path = "../src/window.rs"]
mod window;

use std::io::{self, Read, Seek, SeekFrom, Write};
use vrf_testkit::{
    BitBuf, BitWrite, Build, Header, Info, Replay,
    actor::{Actor, Spawn},
    frame::Frame,
    movement::{self, Move, Update},
    replication::guid,
};
use vrfkit::{
    ReplayEvent, ReplayReader,
    vrfview::{
        Bundle,
        browser::{MAX_INPUT_BYTES, MAX_WINDOW_BYTES},
    },
};
use window::{Failure, Window, convert_bounded_stream};

#[test]
fn failure_numbers_are_stable() {
    use Failure::*;
    let codes = [
        InputSize,
        Read,
        Container,
        Version,
        Encrypted,
        Decode,
        Roster,
        Movement,
        Timing,
        Budget,
        OrderLimit,
        OutputLimit,
        Privacy,
        Callback,
        Serialize,
    ];
    assert_eq!(
        codes.map(|f| f as u32),
        std::array::from_fn(|i| i as u32 + 1)
    );
}

#[test]
fn header_extent_and_format_limit_precede_the_browser_budget() {
    use vrfkit::{ContainerError, Fault, ReadError};
    let start = vrf_testkit::container::replay_info(&Info::default()).len() + 8;
    let budget = 1 << 20;
    let limit = vrfkit::MAX_HEADER_CHUNK_BYTES;
    let mut bytes = Replay::default().finish();
    for (size, missing, code) in [
        (budget, 0, 0),
        (budget + 1, 0, 10),
        (limit, 0, 10),
        (limit + 1, 0, 3),
        (limit + 1, 1, 3),
    ] {
        bytes[start - 4..start].copy_from_slice(&(size as u32).to_le_bytes());
        bytes.resize(start + size - missing, 0);
        let mut input = io::Cursor::new(&bytes);
        let result = ReplayReader::default().read_browser(
            &mut input,
            bytes.len() as u32,
            &mut |_: ReplayEvent<'_>| Ok::<_, Failure>(()),
            |_| Ok(()),
        );
        if code == 0 {
            assert_eq!(result.unwrap().metadata.remaining_offset, start + size);
            continue;
        }
        let error = result.unwrap_err();
        assert_eq!(input.position() as usize, start);
        if let ReadError::Replay(Fault::Container(cause)) = &error {
            let cause = cause.downcast_ref::<ContainerError>().unwrap();
            if missing == 0 {
                assert!(matches!(cause, ContainerError::CountOverflow { .. }));
            } else {
                assert!(matches!(cause, ContainerError::Truncated { .. }));
            }
        }
        assert_eq!(Failure::from(error) as u32, code);
    }
}

#[test]
fn plaintext_reservation_and_codec_failures_have_distinct_codes() {
    use vrfkit::{ContainerError, Fault, ReadError};
    let allocation = io::Error::from(io::ErrorKind::OutOfMemory);
    let codec = ContainerError::OodleDecompression("decode failed".into());
    for (error, code) in [(Fault::from(allocation), 10), (Fault::from(codec), 6)] {
        assert_eq!(Failure::from(ReadError::Replay(error)) as u32, code);
    }
}

#[test]
fn no_implicit_size_coercions() {
    assert_eq!(MAX_INPUT_BYTES, 256 << 20);
    assert_eq!(MAX_WINDOW_BYTES, 256 << 10);
    let max = f64::from(MAX_INPUT_BYTES);
    for size in [f64::NAN, -1., -0., 0.5, 1.1, max + 1., f64::INFINITY] {
        assert!(matches!(Window::new(size, ()), Err(Failure::InputSize)));
    }
    for size in [1., 50331648., max] {
        Window::new(size, ()).unwrap();
    }
}

#[test]
fn random_access_and_refill_after_partial_failure() {
    let width = MAX_WINDOW_BYTES as u32;
    let mut ranges = vec![];
    let mut reader = Window::new(f64::from(width * 3 + 3), |at: u32, out: &mut [u8]| {
        ranges.push((at, out.len()));
        out.fill(23);
        if at == width {
            out[0] = 0;
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(())
    })
    .unwrap();
    assert_eq!(reader.read(&mut []).unwrap(), 0);
    reader.read_exact(&mut [0]).unwrap();
    reader.seek(SeekFrom::Start(u64::from(width - 1))).unwrap();
    assert_eq!(reader.read(&mut [0; 2]).unwrap(), 1);
    for _ in 0..2 {
        assert!(reader.read(&mut [0]).is_err());
        assert_eq!(reader.stream_position().unwrap(), u64::from(width));
    }
    reader.rewind().unwrap();
    let mut byte = [0];
    reader.read_exact(&mut byte).unwrap();
    assert_eq!(byte, [23]);
    reader.seek(SeekFrom::End(-3)).unwrap();
    for bad in [
        SeekFrom::Current(i64::MIN),
        SeekFrom::End(1),
        SeekFrom::Start(u64::MAX),
    ] {
        assert!(reader.seek(bad).is_err());
    }
    assert_eq!(reader.read(&mut [0; 4]).unwrap(), 3);
    assert_eq!(reader.read(&mut byte).unwrap(), 0);
    assert_eq!(
        ranges,
        [
            (0, MAX_WINDOW_BYTES),
            (width, MAX_WINDOW_BYTES),
            (width, MAX_WINDOW_BYTES),
            (0, MAX_WINDOW_BYTES),
            (width * 3, 3)
        ]
    );
}

#[test]
fn exact_delivery_rejects_unexpected_lengths_and_partial_failures() {
    use output::write;
    use vrfkit::vrfview::browser::MAX_OUTPUT_BYTES as MAX_OUTPUT;
    assert_eq!(MAX_OUTPUT, 48 << 20);
    let block = vec![42; 65536];
    let fill = |sink: &mut dyn Write| {
        for _ in 0..MAX_OUTPUT as usize / block.len() {
            sink.write_all(&block)?;
        }
        Ok(())
    };
    let mut used = 0;
    write(fill, MAX_OUTPUT, |at, data| {
        assert_eq!(used, at);
        used += data.len() as u32;
    })
    .unwrap();
    assert_eq!(used, MAX_OUTPUT);
    assert_eq!(
        write(fill, MAX_OUTPUT + 1, |_, _| panic!()),
        Err(Failure::OutputLimit)
    );
    let json = serde_json::json!({"format":"vrfview","version":1});
    let encode =
        |sink: &mut dyn Write| serde_json::to_writer(sink, &json).map_err(io::Error::other);
    let expected = serde_json::to_vec(&json).unwrap();
    let size = expected.len() as u32;
    let mut bytes = vec![];
    write(encode, size, |_, part| bytes.extend_from_slice(part)).unwrap();
    assert_eq!(bytes, expected);
    for n in [size - 1, size + 1] {
        assert_eq!(write(encode, n, |_, _| {}), Err(Failure::Serialize));
    }
    assert_eq!(
        write(|_| Err(io::ErrorKind::Other.into()), 1, |_, _| panic!()),
        Err(Failure::Serialize)
    );
    assert_eq!(
        write(|_| Ok(()), 0, |_, _| panic!()),
        Err(Failure::Serialize)
    );
}

// Two poses per RPC at the same frame time. The roster arrives after both
// checkpoints, so a streaming projection cannot resolve the body eagerly.
fn fixture(stored: bool, updates: usize) -> Vec<u8> {
    let mut replay = Replay::from_parts(
        &Info {
            compressed: stored,
            friendly_name: "VRFKIT_PRIVATE_CANARY",
            ..Info::default()
        },
        &Header::default(),
    );
    let build = Build::V1210;
    let actor = Actor::new(build, 2, 4);
    let poses = [1., 2.].map(|x| Move {
        pitch: 8192,
        ..Move::new(500, [x, -2., 3.], 16384)
    });
    let args = movement::rpc(1, &[(0, Update::new(54, poses))], None);
    let mut frame = Frame::new(1.25);
    frame.schema(&movement::schema(7, 3));
    for fragment in movement::opening(actor, 3, args.clone()).fragments(48) {
        frame.packet(fragment.packet());
    }
    let correction = actor
        .update(actor.calls(movement::SLOTS, &[(0, args)]))
        .packet();
    for _ in 1..updates {
        frame.packet(correction.clone());
    }
    replay.data(1250, 1250, &frame.encode());
    for index in 0..2 {
        replay.checkpoint(index, 1250, &[]);
    }
    let state = Actor::new(build, 4, 12);
    let mut subject = BitBuf::new();
    subject.fstring(&[8, 4, 4, 4, 12].map(|n| "f".repeat(n)).join("-"));
    let properties = state.properties(&[(23, subject), (198, guid(54))]);
    let spawn = Spawn {
        archetype: 5,
        ..Spawn::default()
    };
    let late = Frame::new(1.5)
        .schema(&movement::player_schema(9, 5))
        .bunch(state.open(Some(spawn), &properties))
        .encode();
    replay.data(1500, 1500, &late);
    replay.finish()
}

fn convert(
    data: &[u8],
    progress: impl FnMut(u32, u32, u32) -> Result<(), Failure>,
) -> Result<(Bundle, u32), Failure> {
    let source = Window::new(data.len() as f64, |at: u32, out: &mut [u8]| {
        out.copy_from_slice(&data[at as usize..][..out.len()]);
        Ok(())
    })
    .unwrap();
    convert_bounded_stream(source, progress)
}

fn refusal(data: &[u8], progress: impl FnMut(u32, u32, u32) -> Result<(), Failure>) -> Failure {
    convert(data, progress).expect_err("input or callback must be rejected")
}

#[test]
fn early_failures_and_cancellation() {
    let noop = |_, _, _| Ok(());
    let data = fixture(false, 2);
    assert_eq!(refusal(&data[..data.len() - 1], noop), Failure::Container);
    assert_eq!(refusal(&[0], noop), Failure::Container);
    assert_eq!(refusal(&Replay::default().finish(), noop), Failure::Roster);
    let mut changed = data.clone();
    changed[4] ^= 1;
    assert_eq!(refusal(&changed, noop), Failure::Version);
    let encrypted = Replay::from_parts(
        &Info {
            encrypted: true,
            ..Info::default()
        },
        &Header::default(),
    );
    assert_eq!(refusal(&encrypted.finish(), noop), Failure::Encrypted);
    let mut timing = Replay::default();
    timing.data(0, 0, &Frame::new(-1.).encode());
    assert_eq!(refusal(&timing.finish(), noop), Failure::Timing);
    let mut corrupt = Replay::default();
    corrupt.data(0, 0, &[0]);
    assert_eq!(refusal(&corrupt.finish(), noop), Failure::Decode);
    for stop in 1..=3 {
        let mut stopped = false;
        let status = refusal(&data, |phase, _, _| {
            assert!(!stopped);
            stopped = phase == stop;
            if stopped {
                Err(Failure::Callback)
            } else {
                Ok(())
            }
        });
        assert_eq!(status, Failure::Callback);
    }
}

#[test]
fn emit_browser_fixture() {
    let directory = std::env::var_os("VRFKIT_SYNTH_DIR").map(std::path::PathBuf::from);
    for (label, stored, updates) in [
        ("plain", false, 2),
        ("stored", true, 2),
        ("at-limit", false, 4096),
        ("order-limit", false, 4097),
    ] {
        let data = fixture(stored, updates);
        let summary = ReplayReader::default()
            .read(&data, &mut |_: ReplayEvent<'_>| Ok::<_, ()>(()))
            .unwrap();
        assert_eq!(summary.movement_rows, 2 * updates as u64);
        assert_eq!(summary.skipped_checkpoint_chunks, 2);
        if updates <= 4096 {
            let mut calls = vec![];
            let (bundle, size) = convert(&data, |phase, done, total| {
                calls.push((phase, done, total));
                Ok(())
            })
            .unwrap();
            let mut actual = Vec::new();
            output::write(
                |out| bundle.write_json(out).map_err(io::Error::other),
                size,
                |_, slice| actual.extend_from_slice(slice),
            )
            .unwrap();
            let native = vrfkit::vrfview::Options::default().read(&data).unwrap();
            let mut expected = Vec::new();
            native.value.write_json(&mut expected).unwrap();
            assert_eq!(actual, expected);
            assert_eq!(calls.len(), 11);
            for (phase, steps) in (1..=2).zip(calls.chunks_exact(5)) {
                let end = data.len() as u32;
                assert_eq!(steps[0], (phase, 0, end));
                assert_eq!(steps[4], (phase, end, end));
                assert!(steps.windows(2).all(|s| s[0].1 < s[1].1));
            }
            assert_eq!(calls[10], (3, 0, 0));
        } else {
            assert_eq!(refusal(&data, |_, _, _| Ok(())), Failure::OrderLimit);
        }
        if let Some(dir) = &directory {
            let mut file = std::fs::File::create_new(dir.join(format!("{label}.bin"))).unwrap();
            file.write_all(&data).unwrap();
        }
    }
}

#[test]
fn reports_are_redacted_and_use_main_stream_verdict_and_gameplay() {
    use reports::{Report, run};
    use vrfkit::vrfview::browser::Phase;
    for data in [
        fixture(false, 2),
        fixture(true, 2),
        Replay::default().finish(),
    ] {
        let size = data.len() as u32;
        let input = || io::Cursor::new(&data);
        let inspect = run(Report::Inspect, input(), size, |_, _, _| panic!()).unwrap();
        let header: serde_json::Value = serde_json::from_str(&inspect).unwrap();
        assert_eq!(header["file_size_bytes"], size);
        assert_eq!(header["supported"], true);
        assert_eq!(
            header["header"]["replay_version"]["branch"],
            Header::default().branch
        );
        let mut steps = Vec::new();
        let validation = run(Report::Validate, input(), size, |phase, done, total| {
            steps.push((phase, done, total));
            Ok(())
        })
        .unwrap();
        assert_eq!(steps[0], (Phase::Evidence, 0, size));
        assert_eq!(steps[steps.len() - 2], (Phase::Evidence, size, size));
        assert_eq!(steps.last(), Some(&(Phase::Build, 0, 0)));
        let report: serde_json::Value = serde_json::from_str(&validation).unwrap();
        let native = ReplayReader::default().validate(&data).unwrap();
        assert_eq!(report["exit_code"], native.block_verdict().exit_code());
        assert_eq!(report["content_blocks"], native.network.content_blocks);
        assert_eq!(
            header["chunks"]["checkpoint"],
            native.skipped_checkpoint_chunks
        );
        let gameplay = run(Report::Gameplay, input(), size, |_, _, _| Ok(())).unwrap();
        let game = vrfkit::gameplay::read(&data).unwrap();
        assert_eq!(gameplay, game.value.to_json(&game.summary).unwrap());
        for json in [inspect, validation, gameplay] {
            assert!(!json.contains("VRFKIT_PRIVATE_CANARY"));
            assert!(!json.contains(&"f".repeat(12)));
        }
    }
}

#[test]
fn inspect_preserves_each_supported_regional_branch() {
    use reports::{Report, run};
    for &branch in vrfkit::SUPPORTED_BRANCHES {
        let column = vrfkit::BuildId::for_branch(branch).unwrap();
        let header = Header {
            branch,
            ..Header::for_build(Build::from_branch(column.branch()).unwrap())
        };
        let data = Replay::from_parts(&Info::default(), &header).finish();
        let size = data.len() as u32;
        let text = run(
            Report::Inspect,
            io::Cursor::new(data),
            size,
            |_, _, _| panic!(),
        )
        .unwrap();
        let doc: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(doc["supported"], true);
        assert_eq!(doc["header"]["replay_version"]["branch"], branch);
    }
}

#[test]
fn inspect_is_structural_and_reports_cancel_immediately() {
    use reports::{Report, run};
    let mut input = Replay::from_parts(
        &Info::default(),
        &Header {
            branch: "VRFKIT_PRIVATE_CANARY",
            ..Header::default()
        },
    );
    input.push_chunk(1, &[0]);
    let data = input.finish();
    let size = data.len() as u32;
    let inspect = run(
        Report::Inspect,
        io::Cursor::new(&data),
        size,
        |_, _, _| panic!(),
    )
    .unwrap();
    assert!(!inspect.contains("VRFKIT_PRIVATE_CANARY"));
    let doc: serde_json::Value = serde_json::from_str(&inspect).unwrap();
    assert_eq!(doc["supported"], false);
    assert!(doc["header"]["replay_version"]["branch"].is_null());
    assert_eq!(doc["chunks"]["replay_data"]["count"], 1);
    for report in [Report::Validate, Report::Gameplay] {
        assert_eq!(
            run(report, io::Cursor::new(&data), size, |_, _, _| Ok(())),
            Err(Failure::Version)
        );
    }
    for report in [Report::Validate, Report::Gameplay] {
        let source = Window::new(size.into(), |_: u32, _: &mut [u8]| -> io::Result<()> {
            panic!()
        })
        .unwrap();
        assert_eq!(
            run(report, source, size, |_, _, _| Err(Failure::Callback)),
            Err(Failure::Callback)
        );
    }
}

#[test]
fn gameplay_withholds_non_catalog_labels_and_limits_rows_before_serializing() {
    use vrfkit::gameplay::{self, PlayedRound};
    let mut game = gameplay::read(&Replay::default().finish()).unwrap().value;
    for label in ["AceCeremony_C", "VRFKIT_PRIVATE_CANARY"] {
        game.rounds.played.push(PlayedRound {
            ceremony: Some(label.into()),
            ..PlayedRound::default()
        });
    }
    reports::prepare_game(&mut game).unwrap();
    assert_eq!(
        game.rounds.played[0].ceremony.as_deref(),
        Some("AceCeremony_C")
    );
    assert!(game.rounds.played[1].ceremony.is_none());
    game.rounds.played.resize_with(257, PlayedRound::default);
    assert_eq!(reports::prepare_game(&mut game), Err(Failure::Budget));
}

#[test]
fn report_inspection_enforces_header_and_extent_budgets_before_reading_bodies() {
    use reports::{Report, run};
    let info = vrf_testkit::container::replay_info(&Info::default());
    let mut prefix = info;
    prefix.extend_from_slice(&0_u32.to_le_bytes());
    prefix.extend_from_slice(&((1_u32 << 20) + 1).to_le_bytes());
    let size = prefix.len() + (1 << 20) + 1;
    let mut reads = 0;
    let mut read = |offset, bytes: &mut [u8]| {
        assert_eq!(offset, 0);
        assert_eq!(bytes.len(), MAX_WINDOW_BYTES);
        reads += 1;
        bytes[..prefix.len()].copy_from_slice(&prefix);
        Ok(())
    };
    for (n, code) in [(size - 1, Failure::Container), (size, Failure::Budget)] {
        let source = Window::new(n as f64, &mut read).unwrap();
        assert_eq!(
            run(Report::Inspect, source, n as u32, |_, _, _| panic!()),
            Err(code)
        );
    }
    assert_eq!(reads, 2);
}
