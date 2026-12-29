use serde_json::Value;
use std::ffi::{CStr, CString, c_char};
use std::{fs, ptr, slice};
use vrf_testkit::{TestDir, replay_preamble};
use vrfkit_ffi::*;

// Consume an allocation once, including on failures of subsequent assertions.
fn bytes(call: impl FnOnce(&mut VrfkitBuffer) -> VrfkitStatus) -> Vec<u8> {
    let mut out = VrfkitBuffer::default();
    assert_eq!(call(&mut out), VRFKIT_STATUS_OK);
    assert!(!out.ptr.is_null() && out.len > 0);
    // SAFETY: A successful call returned a live, owned allocation.
    unsafe {
        let copy = slice::from_raw_parts(out.ptr, out.len).to_vec();
        vrfkit_buffer_free(out);
        copy
    }
}

fn report(call: impl FnOnce(&mut VrfkitBuffer) -> VrfkitStatus) -> Value {
    serde_json::from_slice(&bytes(call)).unwrap()
}

#[test]
#[ignore = "set VRFKIT_FFI_REPLAY to one small replay supporting vrfview"]
fn real_replay() {
    let path = std::env::var("VRFKIT_FFI_REPLAY").unwrap();
    let name = CString::new(path.as_str()).unwrap();
    let p = name.as_ptr();
    let Ok((bundle, replay)) = vrfkit::vrfview::Options::default().read_path(&path) else {
        panic!("direct bundle read failed");
    };
    // SAFETY: name lives for all calls. Each helper supplies exclusive output.
    unsafe {
        for gzip in [false, true] {
            let mut expected = Vec::new();
            if gzip {
                bundle.write_gzip(&mut expected).unwrap();
            } else {
                bundle.write_json(&mut expected).unwrap();
            }
            let actual = bytes(|out| vrfkit_vrfview_path(p, 12, gzip, out));
            // Avoid printing either document on mismatch.
            assert!(actual == expected);
        }
        let metadata = report(|out| vrfkit_inspect_path(p, true, out));
        assert_eq!(
            metadata["replay_info"]["length_in_ms"],
            replay.metadata.info.length_in_ms
        );
        let validation = report(|out| vrfkit_validate_path(p, out));
        assert_eq!(validation["frames"], replay.frames);
        assert_eq!(validation["packets"], replay.packets);
        let Ok((game, _)) = vrfkit::gameplay::read_path(path) else {
            panic!("direct gameplay read failed");
        };
        let summary = report(|out| vrfkit_gameplay_path(p, out));
        assert_eq!(
            summary["rounds"].as_array().unwrap().len(),
            game.rounds.played.len()
        );
        assert_eq!(
            summary["deaths"].as_array().unwrap().len(),
            game.ledger.deaths.len()
        );
        assert_eq!(
            summary["players"].as_array().unwrap().len(),
            game.roster.players().count()
        );
    }
}

#[test]
fn version_and_ownership() {
    assert_eq!(vrfkit_abi_version(), 1);
    // SAFETY: Null is supported, and all other slots are exclusive.
    unsafe {
        assert_eq!(vrfkit_version(ptr::null_mut()), VRFKIT_STATUS_NULL_POINTER);
        vrfkit_buffer_free(VrfkitBuffer::default());
        vrfkit_buffer_free(VrfkitBuffer {
            ptr: ptr::dangling_mut(),
            len: 0,
        });
        vrfkit_buffer_free(VrfkitBuffer {
            ptr: ptr::null_mut(),
            len: 1,
        });
        for _ in 0..32 {
            assert_eq!(
                bytes(|out| vrfkit_version(out)),
                env!("CARGO_PKG_VERSION").as_bytes()
            );
        }
    }
}

#[test]
fn static_messages_cover_every_code_and_unknown_values() {
    let cases = [
        (VRFKIT_STATUS_OK, "ok"),
        (VRFKIT_STATUS_NULL_POINTER, "null pointer"),
        (VRFKIT_STATUS_INVALID_UTF8, "invalid UTF-8"),
        (VRFKIT_STATUS_INVALID_RATE, "invalid sample rate"),
        (VRFKIT_STATUS_IO, "input error"),
        (VRFKIT_STATUS_REPLAY, "replay processing failed"),
        (VRFKIT_STATUS_SERIALIZATION, "serialization failed"),
        (VRFKIT_STATUS_INTERNAL_PANIC, "internal panic"),
        (u32::MAX, "unknown status"),
    ];
    for (code, message) in cases {
        let p = vrfkit_status_message(code);
        assert!(!p.is_null());
        // SAFETY: Static C string for every u32.
        assert_eq!(unsafe { CStr::from_ptr(p) }.to_bytes(), message.as_bytes());
    }
}

#[test]
fn path_guards_corruption_and_no_error_disclosure() {
    let dir = TestDir::temp();
    let file = dir.join("secret-\u{BE44}\u{ACF5}\u{AC1C}.vrf");
    let name = CString::new(file.to_str().unwrap()).unwrap();
    type Call = unsafe fn(*const c_char, *mut VrfkitBuffer) -> VrfkitStatus;
    // SAFETY: The test provides null or live C strings and exclusive slots.
    let calls: [Call; 4] = [
        |p, o| unsafe { vrfkit_inspect_path(p, false, o) },
        |p, o| unsafe { vrfkit_validate_path(p, o) },
        |p, o| unsafe { vrfkit_gameplay_path(p, o) },
        |p, o| unsafe { vrfkit_vrfview_path(p, 12, true, o) },
    ];
    let check = |p, expected| {
        for call in calls {
            let mut out = VrfkitBuffer {
                ptr: ptr::dangling_mut(),
                len: 123,
            };
            // SAFETY: Each p is null or backed by a live C string.
            unsafe {
                assert_eq!(call(p, ptr::null_mut()), VRFKIT_STATUS_NULL_POINTER);
                let status = call(p, &mut out);
                assert_eq!(status, expected);
                assert!(out.ptr.is_null() && out.len == 0);
                vrfkit_buffer_free(out);
                let msg = CStr::from_ptr(vrfkit_status_message(status))
                    .to_str()
                    .unwrap();
                assert!(msg.is_ascii() && !msg.contains("secret") && !msg.contains(['/', '\\']));
            }
        }
    };
    check(ptr::null(), VRFKIT_STATUS_NULL_POINTER);
    check(c"\xff".as_ptr(), VRFKIT_STATUS_INVALID_UTF8);
    check(name.as_ptr(), VRFKIT_STATUS_IO);
    fs::write(file, [0xab; 64]).unwrap();
    check(name.as_ptr(), VRFKIT_STATUS_REPLAY);
}

#[test]
fn sample_rate_bounds_precede_io() {
    for hz in [0, 1000, 1001, u16::MAX] {
        let mut out = VrfkitBuffer::default();
        // SAFETY: An empty C string and a writable output slot.
        let status = unsafe { vrfkit_vrfview_path(c"".as_ptr(), hz, false, &mut out) };
        let expected = if hz > 1000 {
            VRFKIT_STATUS_INVALID_RATE
        } else {
            VRFKIT_STATUS_IO
        };
        assert_eq!(status, expected);
        assert!(out.ptr.is_null() && out.len == 0);
    }
}

#[test]
fn synthetic_replay_redaction_and_no_content_verdict() {
    let dir = TestDir::temp();
    let file = dir.join("synthetic.vrf");
    fs::write(&file, replay_preamble()).unwrap();
    let name = CString::new(file.to_str().unwrap()).unwrap();
    let p = name.as_ptr();
    // SAFETY: name lives for all calls. Each helper supplies exclusive output.
    unsafe {
        let full = report(|out| vrfkit_inspect_path(p, false, out));
        assert_eq!(full["replay_info"]["friendly_name"], "Match");
        assert_eq!(full["replay_info"]["timestamp_ticks"], 42);
        let redacted = report(|out| vrfkit_inspect_path(p, true, out));
        assert_eq!(
            redacted["replay_info"].get("friendly_name"),
            Some(&Value::Null)
        );
        assert_eq!(
            redacted["replay_info"].get("timestamp_ticks"),
            Some(&Value::Null)
        );
        assert_eq!(
            redacted["header"]["replay_version"].get("branch"),
            Some(&Value::Null)
        );
        assert!(!redacted.to_string().contains("Match"));

        let validation = report(|out| vrfkit_validate_path(p, out));
        assert_eq!(validation["block_verdict"], "no_content_blocks");
        let game = report(|out| vrfkit_gameplay_path(p, out));
        assert!(game["rounds"].as_array().unwrap().is_empty());
        let mut out = VrfkitBuffer::default();
        assert_eq!(
            vrfkit_vrfview_path(p, 12, false, &mut out),
            VRFKIT_STATUS_REPLAY
        );
        assert!(out.ptr.is_null() && out.len == 0);
    }
}

#[test]
fn successful_reports_preserve_both_block_verdicts() {
    use vrf_testkit::replay::{frame, replay_data, unresolved_packet};

    let dir = TestDir::temp();
    let file = dir.join("blocks.vrf");
    let name = CString::new(file.to_str().unwrap()).unwrap();
    let packet = unresolved_packet();
    for expected in ["passed", "failed"] {
        let mut packets = vec![packet.as_slice()];
        if expected == "failed" {
            // A second packet with no termination bit fails framing.
            packets.push(&[0]);
        }
        let frames = frame(1.0, &[], 0, &packets);
        let mut data = replay_preamble();
        data.extend(vrf_testkit::chunk(1, &replay_data(&frames, frames.len())));
        fs::write(&file, data).unwrap();
        // SAFETY: name is a live C string and report supplies an exclusive slot.
        let doc = report(|out| unsafe { vrfkit_validate_path(name.as_ptr(), out) });
        assert_eq!(doc["block_verdict"], expected);
    }
}
