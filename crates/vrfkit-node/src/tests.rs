#![forbid(unsafe_code)]

use super::*;
use std::fs;
use vrf_testkit::{Build, TestDir, movement::viewer_replay, replay_preamble};

#[test]
fn byte_budget_is_inclusive_before_allocation() {
    const LIMIT: u32 = 256 << 20;
    assert_eq!(check_size(0), Err(Failure::Empty));
    assert_eq!(check_size(u64::from(LIMIT)), Ok(()));
    for size in [LIMIT + 1, u32::MAX] {
        let Err(error) = Request::new(Either::B(size)) else {
            panic!("accepted an oversized input");
        };
        assert_eq!(error.reason, "ERR_VRF_TOO_LARGE");
    }
    assert_eq!(check_size(u64::MAX), Err(Failure::TooLarge));
}

#[test]
fn incomplete_and_reused_requests_refuse_work() {
    let mut request = Request::new(Either::B(3)).unwrap();
    assert!(request.append(&[0; 4]).is_err());
    request.append(&[0; 2]).unwrap();
    assert!(request.inspect(true).is_err());
    assert!(request.append(&[0]).is_err());

    let mut request = Request::new(Either::B(3)).unwrap();
    request.append(&[0; 3]).unwrap();
    assert!(request.validate(true).is_ok());
    assert!(request.gameplay().is_err());
    assert!(request.timeline("all".into(), 1_000).is_err());
}

#[test]
fn gameplay_and_view_match_the_facade() {
    let bytes = viewer_replay(Build::V1311);
    let dir = TestDir::temp();
    let file = dir.join("fixture");
    fs::write(&file, &bytes).unwrap();
    let path = file.to_str().unwrap();
    let decoded = vrfkit::gameplay::read(&bytes).unwrap();
    let expected = decoded.value.to_json(&decoded.summary).unwrap();
    assert_eq!(Replay::path(path).unwrap().gameplay().unwrap(), expected);
    assert_eq!(Replay::bytes(&bytes).unwrap().gameplay().unwrap(), expected);

    let options = vrfview::Options::default().with_sample_hz(0).unwrap();
    let bundle = options.read(&bytes).unwrap().value;
    let mut plain = Vec::new();
    bundle.write_json(&mut plain).unwrap();
    plain.push(b'\n');
    let mut compressed = Vec::new();
    bundle.write_gzip(&mut compressed).unwrap();
    for (gzip, expected) in [(true, compressed), (false, plain)] {
        assert_eq!(
            Replay::path(path).unwrap().view(options, gzip).unwrap(),
            expected
        );
        assert_eq!(
            Replay::bytes(&bytes).unwrap().view(options, gzip).unwrap(),
            expected
        );
    }
}

#[test]
fn identical_header_ceiling_for_memory_and_file() {
    let mut bytes = replay_preamble();
    let offset = vrf_testkit::replay_info(&vrf_testkit::Info::default()).len() + 4;
    let size = vrfkit::MAX_HEADER_CHUNK_BYTES + 1;
    bytes[offset..offset + 4].copy_from_slice(&(size as u32).to_le_bytes());
    bytes.resize(offset + 4 + size, 0);
    let dir = TestDir::temp();
    let file = dir.join("large-header");
    fs::write(&file, &bytes).unwrap();
    assert!(matches!(
        Replay::path(file.to_str().unwrap()),
        Err(Failure::Container)
    ));
    assert_eq!(
        Replay::bytes(&bytes).unwrap().inspect(true),
        Err(Failure::Container)
    );
    assert!(matches!(
        Replay::bytes(&bytes).unwrap().validate(true),
        Err(Failure::Container)
    ));
    assert_eq!(
        Replay::bytes(&bytes).unwrap().gameplay(),
        Err(Failure::Container)
    );
    assert_eq!(
        Replay::bytes(&bytes)
            .unwrap()
            .timeline(EventMask::EVERYTHING, usize::MAX),
        Err(Failure::Container)
    );
}

#[test]
fn panic_and_panicking_payload_stay_inside_the_boundary() {
    struct Payload;
    impl Drop for Payload {
        fn drop(&mut self) {
            panic!("synthetic drop");
        }
    }
    let first = guard::<()>(|| panic!("synthetic message")).unwrap_err();
    let second = guard::<()>(|| std::panic::panic_any(Payload)).unwrap_err();
    for error in [first, second] {
        assert_eq!(error.reason, "ERR_VRF_INTERNAL");
    }
    assert_eq!(guard(|| Ok(1)).unwrap(), 1);
}

#[test]
fn timelines_match_the_facade_and_reject_conflicting_categories() {
    let bytes = viewer_replay(Build::V1311);
    let dir = TestDir::temp();
    let file = dir.join("fixture");
    fs::write(&file, &bytes).unwrap();
    for mask in [
        EventMask::ALL,
        EventMask::EVERYTHING,
        EventMask::GAMEPLAY | EventMask::RANDOM_STATE,
    ] {
        let expected = vrfkit::gameplay::timeline::read_timeline(&bytes, mask)
            .unwrap()
            .to_json();
        assert_eq!(
            Replay::bytes(&bytes)
                .unwrap()
                .timeline(mask, expected.len())
                .unwrap(),
            expected
        );
        assert_eq!(
            Replay::bytes(&bytes)
                .unwrap()
                .timeline(mask, expected.len() - 1),
            Err(Failure::Limit)
        );
        assert_eq!(
            Replay::path(file.to_str().unwrap())
                .unwrap()
                .timeline(mask, expected.len())
                .unwrap(),
            expected
        );
    }
    let mut request = Request::new(Either::A(file.to_str().unwrap().into())).unwrap();
    let Err(error) = request.timeline("all,melee".into(), 1_000) else {
        panic!("conflicting selection was accepted");
    };
    assert_eq!(error.reason, "ERR_VRF_ARGUMENT");
    assert!(request.timeline("everything".into(), 1_000).is_ok());
}
