#![forbid(unsafe_code)]

use super::*;
use std::{
    cell::Cell,
    io::{Cursor, Read, Seek, SeekFrom},
};
use vrf_testkit::{
    frame::Frame,
    schema::{Group, Snapshot},
};
use vrf_view::browser::{self, Failure, Phase, convert, convert_counted};

fn failure(bytes: &[u8]) -> Failure {
    convert(&mut Cursor::new(bytes), |_, _, _| Ok(())).unwrap_err()
}

#[test]
fn worker_codes_and_sizes_are_abi_one() {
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
    for (index, code) in codes.into_iter().enumerate() {
        assert_eq!(code as usize, index + 1);
    }
    assert_eq!(
        [Phase::Evidence, Phase::Motion, Phase::Build].map(|p| p as u32),
        [1, 2, 3]
    );
    assert_eq!(browser::MAX_WINDOW_BYTES, 256 << 10);
    assert_eq!(browser::CONFIRM_BYTES, 48 << 20);
    assert_eq!(browser::MAX_INPUT_BYTES, 256 << 20);
    assert_eq!(browser::MAX_OUTPUT_BYTES, 48 << 20);
}

struct Declared(u64);

impl Read for Declared {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
        panic!("the size check and initial callback must run first")
    }
}

impl Seek for Declared {
    fn seek(&mut self, command: SeekFrom) -> io::Result<u64> {
        assert_eq!(command, SeekFrom::End(0));
        Ok(self.0)
    }
}

#[test]
fn size_precedes_callbacks_which_precede_all_reads() {
    let limit = u64::from(browser::MAX_INPUT_BYTES);
    for n in [0, limit + 1, u64::MAX] {
        let error = convert(&mut Declared(n), |_, _, _| panic!("invalid size")).unwrap_err();
        assert_eq!(error, Failure::InputSize);
    }
    for n in [1, u64::from(browser::CONFIRM_BYTES), limit] {
        let error = convert(&mut Declared(n), |phase, done, total| {
            assert_eq!((phase, done, u64::from(total)), (Phase::Evidence, 0, n));
            Err(Failure::Callback)
        })
        .unwrap_err();
        assert_eq!(error, Failure::Callback);
    }
}

struct Source<'a> {
    bytes: Cursor<Vec<u8>>,
    change: &'a Cell<bool>,
    replacement: Option<Vec<u8>>,
    max_request: usize,
    transferred: usize,
}

impl Read for Source<'_> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        self.max_request = self.max_request.max(bytes.len());
        let actual = bytes.len().min(79);
        let n = self.bytes.read(&mut bytes[..actual])?;
        self.transferred += n;
        Ok(n)
    }
}

impl Seek for Source<'_> {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        if self.change.get() {
            if let Some(bytes) = self.replacement.take() {
                self.bytes = Cursor::new(bytes);
            }
        }
        self.bytes.seek(pos)
    }
}

#[test]
fn two_bounded_passes_skip_checkpoint_bodies_and_match_native_bytes() {
    let mut bytes = viewer_replay(Build::V1210);
    let preamble = Replay::default().finish();
    let mut extra = Replay::default();
    extra.checkpoint(0, 1200, &vec![0; 1024 * 1024]);
    bytes.extend_from_slice(&extra.finish()[preamble.len()..]);
    let total = bytes.len() as u32;
    let expected = Options::default().read(&bytes).unwrap();
    assert_eq!(expected.summary.skipped_checkpoint_chunks, 1);

    let change = Cell::new(false);
    let mut reader = Source {
        bytes: Cursor::new(bytes),
        change: &change,
        replacement: None,
        max_request: 0,
        transferred: 0,
    };
    let mut phases = vec![];
    let (bundle, size) = convert_counted(&mut reader, |phase, done, size| {
        phases.push((phase, done, size));
        Ok(())
    })
    .unwrap();
    let json = encode(&bundle);
    assert_eq!(size as usize, json.len());
    assert_eq!(json, encode(&expected.value));
    assert!(reader.max_request <= browser::MAX_WINDOW_BYTES);
    assert!(reader.transferred < total as usize);
    for pass in [Phase::Evidence, Phase::Motion] {
        let ticks: Vec<_> = phases
            .iter()
            .filter(|(p, ..)| *p == pass)
            .copied()
            .collect();
        assert_eq!(ticks.first(), Some(&(pass, 0, total)));
        assert_eq!(ticks.last(), Some(&(pass, total, total)));
        assert!(ticks.windows(2).all(|pair| pair[0].1 <= pair[1].1));
    }
    assert_eq!(phases.pop(), Some((Phase::Build, 0, 0)));
    assert!(phases.is_sorted_by_key(|&(phase, ..)| phase as u32));
}

#[test]
fn changing_metadata_between_passes_refuses_the_job_before_build() {
    let original = viewer_replay(Build::V1210);
    let different = header(
        &Info {
            duration_ms: 6,
            ..Info::default()
        },
        &Header::default(),
    );
    assert_eq!(original.len(), different.len());
    let change = Cell::new(false);
    let mut reader = Source {
        bytes: Cursor::new(original),
        change: &change,
        replacement: Some(different),
        max_request: 0,
        transferred: 0,
    };
    let status = browser::read(&mut reader, |phase, _, _| {
        assert_ne!(phase, Phase::Build);
        change.set(phase == Phase::Motion);
        Ok(())
    });
    assert!(matches!(status, Err(Failure::Read)));
}

#[test]
fn cancellation_preserves_the_callback_code_in_every_phase() {
    let data = viewer_replay(Build::V1210);
    for stop in [Phase::Evidence, Phase::Motion, Phase::Build] {
        let mut stopped = false;
        let status = convert(&mut Cursor::new(&data), |phase, done, _| {
            assert!(!stopped);
            stopped = phase == stop && (done > 0 || phase == Phase::Build);
            if stopped {
                Err(Failure::Callback)
            } else {
                Ok(())
            }
        });
        assert!(matches!(status, Err(Failure::Callback)));
        assert!(stopped);
    }
}

#[test]
fn one_more_correction_batch_exhausts_the_pending_queue() {
    use vrf_testkit::{
        actor::Actor,
        movement::{self, Move, Update},
    };
    let controller = Actor::new(Build::V1210, 2, 4);
    let poses = [12.0, 13.0].map(|x| Move::new(0, [x, 0.0, 3.0], 0));
    let args = movement::rpc(1, &[(0, Update::new(54, poses))], None);
    let extra = controller
        .update(controller.calls(movement::SLOTS, &[(0, args)]))
        .packet();
    let mut corrections = Frame::new(1.25);
    for _ in 0..4095 {
        corrections.packet(extra.clone());
    }
    let stream = |frame: &Frame| {
        let mut result = viewer_replay(Build::V1210);
        let mut tail = Replay::default();
        tail.data(1250, 1250, &frame.encode());
        result.extend_from_slice(&tail.finish()[Replay::default().finish().len()..]);
        result
    };
    let at_limit = stream(&corrections);
    let bundle = convert(&mut Cursor::new(&at_limit), |_, _, _| Ok(())).unwrap();
    assert_eq!(bundle.diagnostics()["duplicateTimes"], 8191);
    assert_eq!(bundle.counts()["movement"], 1);
    assert_eq!(
        encode(&bundle),
        encode(&Options::default().read(&at_limit).unwrap().value)
    );
    corrections.packet(extra);
    assert_eq!(failure(&stream(&corrections)), Failure::OrderLimit);
}

#[test]
fn untrusted_inputs_have_only_fixed_codes() {
    assert_eq!(failure(b"private-marker"), Failure::Container);
    let plain = Header::default();
    let empty = |info: Info<'_>| Replay::from_parts(&info, &plain).finish();
    assert_eq!(failure(&empty(Info::default())), Failure::Roster);
    for info in [
        Info {
            file_version: 8,
            ..Info::default()
        },
        Info {
            custom_versions: vec![],
            ..Info::default()
        },
        Info {
            custom_versions: vec![(vrf_testkit::LOCAL_REPLAY, 6)],
            ..Info::default()
        },
    ] {
        assert_eq!(failure(&empty(info)), Failure::Version);
    }
    for key in [&[][..], &[1, 2, 3]] {
        let info = Info {
            encrypted: true,
            encryption_key: key,
            ..Info::default()
        };
        assert_eq!(failure(&empty(info)), Failure::Encrypted);
    }
    let unknown = Replay::from_parts(
        &Info::default(),
        &Header {
            branch: "private-marker",
            ..plain
        },
    );
    assert_eq!(failure(&unknown.finish()), Failure::Version);

    let frame_error = |payload: &[u8]| {
        let mut replay = Replay::default();
        replay.data(0, 0, payload);
        failure(&replay.finish())
    };
    assert_eq!(frame_error(&[0]), Failure::Decode);
    assert_eq!(frame_error(&Frame::new(-1.0).encode()), Failure::Timing);
    let schema = Snapshot {
        guids: vec![],
        groups: (0..5)
            .map(|i| Group::new(i + 1, format!("Group{i}"), 65_536))
            .collect(),
    };
    assert_eq!(
        frame_error(&Frame::new(0.0).schema(&schema).encode()),
        Failure::Budget
    );
}
