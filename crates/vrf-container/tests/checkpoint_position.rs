#![cfg(feature = "checkpoint")]

use vrf_container::{parse_checkpoint_chunk, read_checkpoint_header_with_id};
use vrf_testkit::{add_fstring, add_i32, add_u32};

const FIRST: &str = "++Ares-Core+release-11.06";
const LAST: &str = "++Ares-Core+release-china-13.11";

fn body(suffix: &str, number: &str) -> Vec<u8> {
    let mut data = Vec::new();
    add_fstring(&mut data, &format!("checkpoint{suffix}"));
    add_fstring(&mut data, "checkpoint");
    add_fstring(&mut data, number);
    add_u32(&mut data, 23);
    add_u32(&mut data, 23);
    add_i32(&mut data, 6);
    data.extend_from_slice(&[1, 0, 0, 0, 1, 2]);
    data
}

#[test]
fn metadata_and_suffix_are_verified_separately_from_file_order() {
    let raw = body("15", "16");
    let chunk = parse_checkpoint_chunk(&raw).unwrap();
    let mut reader = raw.as_slice();
    let header = read_checkpoint_header_with_id(&mut reader, raw.len()).unwrap();
    assert_eq!(reader, chunk.archive);
    for build in [FIRST, LAST] {
        let p = header.position(build).unwrap();
        assert_eq!(Some(p), chunk.position(build));
        assert_eq!(
            (
                p.checkpoint_index,
                p.replay_data_count,
                p.time_ms,
                p.archive_size
            ),
            (15, 16, 23, 6)
        );
        assert!(p.matches_order(15, 16));
        assert!(!p.matches_order(16, 16));
        assert!(!p.matches_order(15, 15));
    }
    assert_eq!(chunk.position("++Ares-Core+release-13.03"), None);
    assert_eq!(header.position("china-13.11"), None);
}

#[test]
fn noncanonical_numbers_overflow_drift_and_trailers_are_local_refusals() {
    for (suffix, number) in [
        ("", "1"),
        ("00", "1"),
        ("0", "+1"),
        ("0", "01"),
        ("0", "0"),
        ("1", "1"),
        ("2", "1"),
        ("4294967295", "0"),
        ("4294967295", "4294967296"),
    ] {
        let raw = body(suffix, number);
        assert_eq!(parse_checkpoint_chunk(&raw).unwrap().position(FIRST), None);
        let header = read_checkpoint_header_with_id(&raw[..], raw.len()).unwrap();
        assert_eq!(header.position(FIRST), None);
    }
    let mut raw = body("0", "1");
    let mut chunk = parse_checkpoint_chunk(&raw).unwrap();
    assert!(chunk.position(FIRST).unwrap().matches_order(0, 1));
    chunk.time2 += 1;
    assert_eq!(chunk.position(FIRST), None);
    chunk.time2 -= 1;
    chunk.size_in_bytes -= 1;
    assert_eq!(chunk.position(FIRST), None);
    chunk.size_in_bytes += 1;
    chunk.group = "Checkpoint".into();
    assert_eq!(chunk.position(FIRST), None);
    raw.push(0);
    assert_eq!(parse_checkpoint_chunk(&raw).unwrap().position(FIRST), None);
}
