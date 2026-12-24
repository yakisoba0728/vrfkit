use super::*;
use vrf_testkit::{BitWrite, BitWriter};

const SUBJECT: &str = concat!("11111111-", "2222-", "3333-", "4444-", "555555555555");

fn subject_window() -> Vec<u8> {
    let mut bytes = vec![0xf8];
    for value in ["Riot", SUBJECT] {
        bytes.extend_from_slice(&((value.len() + 1) as i32).to_le_bytes());
        bytes.extend_from_slice(value.as_bytes());
        bytes.push(0);
    }
    assert_eq!(bytes.len(), 51);
    bytes
}

#[derive(Clone, Copy)]
enum Member {
    Subject,
    Afk(bool),
    Status(u8),
}

impl Member {
    fn offset(self) -> u32 {
        match self {
            Member::Subject => 1,
            Member::Afk(_) => 2,
            Member::Status(_) => 3,
        }
    }

    fn width(self) -> u32 {
        match self {
            Member::Subject => SUBJECT_BITS,
            Member::Afk(_) => AFK_BITS,
            Member::Status(_) => STATUS_BITS,
        }
    }

    fn write(self, w: &mut BitWriter) {
        match self {
            Member::Subject => {
                w.bytes(&subject_window());
            }
            Member::Afk(value) => {
                w.bit(value);
            }
            Member::Status(code) => {
                w.bits(u64::from(code), STATUS_BITS);
            }
        }
    }
}

fn build(parent: u32, capacity: u32, elements: &[(u32, &[Member])]) -> (Vec<u8>, u32) {
    let mut w = BitWriter::new();
    w.int_packed(capacity);
    for &(index, members) in elements {
        w.int_packed(index + 1);
        for &member in members {
            w.int_packed(parent + member.offset() + 1);
            w.int_packed(member.width());
            member.write(&mut w);
        }
        w.int_packed(0);
    }
    w.int_packed(0);
    w.finish()
}

fn decode_fixture(parent: u32, fixture: (Vec<u8>, u32)) -> Result<Delta, Error> {
    decode(&fixture.0, fixture.1, parent)
}

fn nonminimal_packed(w: &mut BitWriter, value: u32) {
    let mut minimal = BitWriter::new();
    minimal.int_packed(value);
    let (mut raw, _) = minimal.finish();
    let last = raw.len() - 1;
    raw[last] |= 1;
    raw.push(0);
    w.bytes(&raw);
}

fn packed(w: &mut BitWriter, value: u32, nonminimal: bool) {
    if nonminimal {
        nonminimal_packed(w, value);
    } else {
        w.int_packed(value);
    }
}

fn afk_fixture(parent: u32, flags: [bool; 6]) -> (Vec<u8>, u32) {
    let mut w = BitWriter::new();
    packed(&mut w, 1, flags[0]);
    packed(&mut w, 1, flags[1]);
    packed(&mut w, parent + 2 + 1, flags[2]);
    packed(&mut w, 1, flags[3]);
    w.bit(true);
    packed(&mut w, 0, flags[4]);
    packed(&mut w, 0, flags[5]);
    w.finish()
}

fn manual_member(
    capacity: u32,
    index_encoded: u32,
    handle_encoded: u32,
    width: u32,
    payload_value: u64,
    payload_bits: u32,
) -> (Vec<u8>, u32) {
    let mut w = BitWriter::new();
    w.int_packed(capacity);
    w.int_packed(index_encoded);
    w.int_packed(handle_encoded);
    w.int_packed(width);
    let small = payload_bits.min(64);
    if small > 0 {
        w.bits(payload_value, small);
    }
    if payload_bits > small {
        w.repeat(false, (payload_bits - small) as usize);
    }
    w.int_packed(0);
    w.int_packed(0);
    w.finish()
}

#[test]
fn decodes_full_element_and_preserves_omissions() {
    for parent in [26, 29, 47, 50] {
        let (raw, bits) = build(
            parent,
            3,
            &[(1, &[Member::Subject, Member::Afk(true), Member::Status(4)])],
        );
        let delta = decode(&raw, bits, parent).unwrap();
        assert_eq!(delta.capacity, 3);
        assert_eq!(delta.changes.len(), 1);
        let change = &delta.changes[0];
        assert_eq!(change.index, 1);
        assert_eq!(change.subject.as_ref().map(Subject::as_str), Some(SUBJECT));
        assert_eq!(change.afk, Some(true));
        assert_eq!(change.status, Some(4));
    }

    let (raw, bits) = build(47, 2, &[(0, &[Member::Afk(false)])]);
    let delta = decode(&raw, bits, 47).unwrap();
    let change = &delta.changes[0];
    assert_eq!(change.index, 0);
    assert!(change.subject.is_none());
    assert_eq!(change.afk, Some(false));
    assert!(change.status.is_none());
}

#[test]
fn accepts_only_measured_routes_for_each_parent_class() {
    let routes: &[&[Member]] = &[
        &[Member::Subject, Member::Afk(true), Member::Status(1)],
        &[Member::Afk(false)],
        &[Member::Status(2)],
        &[Member::Afk(true), Member::Status(3)],
        &[Member::Subject],
        &[Member::Subject, Member::Status(4)],
    ];
    for parent in [26, 29, 47, 50] {
        for (route_index, route) in routes.iter().enumerate() {
            let base_only = route_index >= 4;
            let (raw, bits) = build(parent, 1, &[(0, route)]);
            let result = decode(&raw, bits, parent);
            if base_only && matches!(parent, 47 | 50) {
                assert!(result.is_err(), "parent {parent} route {route_index}");
                continue;
            }
            let delta = result.unwrap();
            let change = &delta.changes[0];
            assert_eq!(
                change.subject.is_some(),
                route.iter().any(|m| matches!(*m, Member::Subject))
            );
            assert_eq!(
                change.afk.is_some(),
                route.iter().any(|m| matches!(*m, Member::Afk(_)))
            );
            assert_eq!(
                change.status.is_some(),
                route.iter().any(|m| matches!(*m, Member::Status(_)))
            );
        }
    }
    for parent in [26, 29, 47, 50] {
        let (raw, bits) = build(parent, 1, &[(0, &[Member::Subject, Member::Afk(false)])]);
        let delta = decode(&raw, bits, parent);
        if parent == 29 {
            let change = &delta.unwrap().changes[0];
            assert!(change.subject.is_some());
            assert_eq!(change.afk, Some(false));
            assert_eq!(change.status, None);
        } else {
            assert!(delta.is_err(), "parent {parent}");
        }
    }
}

#[test]
fn decodes_sparse_unaligned_mixed_entries() {
    let (raw, bits) = build(
        26,
        10,
        &[
            (0, &[Member::Afk(false)]),
            (3, &[Member::Status(1)]),
            (7, &[Member::Subject, Member::Afk(true), Member::Status(4)]),
            (9, &[Member::Subject, Member::Status(2)]),
        ],
    );
    assert_ne!(bits % 8, 0);
    let delta = decode(&raw, bits, 26).unwrap();
    assert_eq!(delta.capacity, 10);
    assert_eq!(delta.changes.len(), 4);
    let indices: Vec<u8> = delta.changes.iter().map(|c| c.index).collect();
    assert_eq!(indices, [0, 3, 7, 9]);
    assert!(delta.changes[0].subject.is_none());
    assert_eq!(delta.changes[0].afk, Some(false));
    assert_eq!(delta.changes[1].status, Some(1));
    assert_eq!(delta.changes[2].subject.as_ref().unwrap().as_str(), SUBJECT);
    assert_eq!(delta.changes[2].afk, Some(true));
    assert_eq!(delta.changes[2].status, Some(4));
    assert_eq!(delta.changes[3].subject.as_ref().unwrap().as_str(), SUBJECT);
    assert!(delta.changes[3].afk.is_none());
    assert_eq!(delta.changes[3].status, Some(2));
}

#[test]
fn enforces_capacity_bounds_and_parent_handles() {
    for parent in [26, 29] {
        let one = build(parent, 1, &[(0, &[Member::Afk(true)])]);
        assert_eq!(decode_fixture(parent, one).unwrap().capacity, 1);
        let ten = build(parent, 10, &[(9, &[Member::Status(1)])]);
        assert_eq!(decode_fixture(parent, ten).unwrap().capacity, 10);
        let zero = build(parent, 0, &[(0, &[Member::Afk(true)])]);
        assert!(decode_fixture(parent, zero).is_err());
        let eleven = build(parent, 11, &[(0, &[Member::Afk(true)])]);
        assert!(decode_fixture(parent, eleven).is_err());
    }
    for parent in [47, 50] {
        let five = build(parent, 5, &[(4, &[Member::Status(1)])]);
        assert_eq!(decode_fixture(parent, five).unwrap().capacity, 5);
        let six = build(parent, 6, &[(0, &[Member::Afk(true)])]);
        assert!(decode_fixture(parent, six).is_err());
    }
    let (raw, bits) = build(26, 1, &[(0, &[Member::Afk(true)])]);
    for parent in [0, 25, 27, 28, 30, 46, 48, 49, 51, u32::MAX] {
        assert_eq!(decode(&raw, bits, parent), Err(Error::Parent));
    }
}

#[test]
fn rejects_nonminimal_int_packed_fields() {
    let parent = 26u32;
    assert!(decode_fixture(parent, afk_fixture(parent, [false; 6])).is_ok());
    for slot in 0..6 {
        let mut flags = [false; 6];
        flags[slot] = true;
        let fixture = afk_fixture(parent, flags);
        assert!(decode_fixture(parent, fixture).is_err(), "slot {slot}");
    }
}

#[test]
fn rejects_bad_indices_handles_and_empty_elements() {
    let parent = 26u32;
    let duplicate_index = build(
        parent,
        2,
        &[(0, &[Member::Afk(true)]), (0, &[Member::Status(1)])],
    );
    assert!(decode_fixture(parent, duplicate_index).is_err());
    let reversed_index = build(
        parent,
        2,
        &[(1, &[Member::Afk(true)]), (0, &[Member::Status(1)])],
    );
    assert!(decode_fixture(parent, reversed_index).is_err());
    let out_of_range = build(parent, 2, &[(2, &[Member::Afk(true)])]);
    assert!(decode_fixture(parent, out_of_range).is_err());
    let duplicate_handle = build(parent, 1, &[(0, &[Member::Afk(true), Member::Afk(false)])]);
    assert!(decode_fixture(parent, duplicate_handle).is_err());
    let reversed_handle = build(parent, 1, &[(0, &[Member::Status(1), Member::Afk(true)])]);
    assert!(decode_fixture(parent, reversed_handle).is_err());
    let empty_members = build(parent, 1, &[(0, &[])]);
    assert!(decode_fixture(parent, empty_members).is_err());
    let empty_array = build(parent, 1, &[]);
    assert!(decode_fixture(parent, empty_array).is_err());
}

#[test]
fn rejects_unknown_handles_and_wrong_widths() {
    let parent = 26u32;
    for handle_encoded in [parent, parent + 1, parent + 5, parent + 9] {
        let fixture = manual_member(1, 1, handle_encoded, 1, 0, 0);
        assert!(
            decode_fixture(parent, fixture).is_err(),
            "handle {handle_encoded}"
        );
    }
    let cases = [
        (parent + 2, 407),
        (parent + 2, 409),
        (parent + 3, 0),
        (parent + 3, 2),
        (parent + 3, 408),
        (parent + 4, 0),
        (parent + 4, 2),
        (parent + 4, 4),
    ];
    for (handle_encoded, width) in cases {
        let fixture = manual_member(1, 1, handle_encoded, width, 0, 0);
        assert!(
            decode_fixture(parent, fixture).is_err(),
            "handle {handle_encoded} width {width}"
        );
    }
}

#[test]
fn extra_slot_requires_the_measured_observer() {
    use Member::{Afk, Status, Subject};
    let branch = "++Ares-Core+release-13.04";
    let bytes = subject_window();
    let identity = unique_net_id::decode(&bytes, SUBJECT_BITS).unwrap();
    let mut other = bytes.clone();
    other[14] = b'9';
    let different = unique_net_id::decode(&other, SUBJECT_BITS).unwrap();
    for (parent, cap) in [(29, 11), (47, 6)] {
        let last = cap - 1;
        let (raw, n) = build(parent, cap, &[(last, &[Subject, Afk(false), Status(4)])]);
        assert_eq!(decode(&raw, n, parent), Err(Error::Layout));
        let result = decode_with_observer(&raw, n, parent, branch, identity).unwrap();
        assert_eq!(u32::from(result.capacity), cap);
        assert_eq!(
            result.changes[0].subject.as_ref().unwrap().as_str(),
            SUBJECT
        );
        assert!(decode_with_observer(&raw, n, parent, branch, different).is_err());
        for wrong in ["13.04", "++Ares-Core+release-13.05"] {
            assert!(decode_with_observer(&raw, n, parent, wrong, identity).is_err());
        }
        for (idx, members) in [
            (0, vec![Subject, Afk(false), Status(4)]),
            (last, vec![Subject, Afk(false), Status(1)]),
            (last, vec![Subject, Afk(true), Status(4)]),
            (last, vec![Status(4)]),
        ] {
            let (bad, bits) = build(parent, cap, &[(idx, &members)]);
            assert!(decode_with_observer(&bad, bits, parent, branch, identity).is_err());
        }
        let (raw, n) = build(parent, cap, &[(last, &[Subject, Afk(false), Status(3)])]);
        assert_eq!(
            decode_with_observer(&raw, n, parent, branch, identity).is_ok(),
            parent == 47
        );
        for size in [cap, cap + 1] {
            let (raw, n) = build(parent, size, &[(0, &[Status(2)])]);
            assert_eq!(
                decode_with_observer(&raw, n, parent, branch, identity).is_ok(),
                size == cap
            );
        }
    }
    for parent in [26, 50] {
        let (raw, n) = build(parent, 1, &[(0, &[Status(4)])]);
        assert!(decode_with_observer(&raw, n, parent, branch, identity).is_err());
    }
}

#[test]
fn extra_slot_with_eleven_distinct_players() {
    use Member::{Afk, Status, Subject};
    let branch = "++Ares-Core+release-13.02";
    let windows: Vec<_> = b"123456789abc"
        .iter()
        .map(|digit| {
            let mut raw = subject_window();
            raw[14] = *digit;
            raw
        })
        .collect();
    let ids: Vec<_> = windows
        .iter()
        .map(|raw| unique_net_id::decode(raw, SUBJECT_BITS).unwrap())
        .collect();
    let roster = &ids[..11];
    let mut duplicate = roster.to_vec();
    duplicate[1] = duplicate[0];
    for (parent, cap) in [(29, 11), (47, 6)] {
        let full = &[Subject, Afk(false), Status(4)];
        let (raw, n) = build(parent, cap, &[(cap - 1, full)]);
        assert_eq!(decode(&raw, n, parent), Err(Error::Layout));
        let result = decode_with_roster(&raw, n, parent, branch, roster).unwrap();
        let later = "++Ares-Core+release-13.05";
        assert_eq!(
            decode_with_roster(&raw, n, parent, later, roster).unwrap(),
            result
        );
        assert_eq!(u32::from(result.capacity), cap);
        assert_eq!(
            result.changes[0].subject.as_ref().unwrap().as_str(),
            SUBJECT
        );
        for invalid in [&ids[..10], &ids[..], &ids[1..], &duplicate] {
            assert!(decode_with_roster(&raw, n, parent, branch, invalid).is_err());
        }
        for build in ["13.02", "++Ares-Core+release-13.04"] {
            assert!(decode_with_roster(&raw, n, parent, build, roster).is_err());
        }
        let (raw, n) = build(parent, cap, &[(0, full), (cap - 1, full)]);
        assert!(decode_with_roster(&raw, n, parent, branch, roster).is_err());
        for size in [cap, cap + 1] {
            let (raw, n) = build(parent, size, &[(0, &[Status(2)])]);
            assert_eq!(
                decode_with_roster(&raw, n, parent, branch, roster).is_ok(),
                size == cap
            );
        }
    }
    for parent in [26, 50] {
        let (raw, n) = build(parent, 1, &[(0, &[Status(4)])]);
        assert!(decode_with_roster(&raw, n, parent, branch, roster).is_err());
    }
}

#[test]
fn rejects_width_only_changes_with_valid_payloads_and_terminators() {
    // With a one-slot delta, the low width group follows the capacity,
    // index and handle. Changing only its value leaves the data intact.
    for member in [Member::Subject, Member::Afk(true), Member::Status(4)] {
        let (mut raw, bits) = build(26, 1, &[(0, &[member])]);
        assert!(decode(&raw, bits, 26).is_ok());
        raw[3] ^= 2;
        assert_eq!(decode(&raw, bits, 26), Err(Error::Layout));
    }
}

#[test]
fn status_codes_must_be_in_observed_range() {
    for parent in [26, 29, 47, 50] {
        for code in 0..=7u8 {
            let (raw, bits) = build(parent, 1, &[(0, &[Member::Status(code)])]);
            let result = decode(&raw, bits, parent);
            if (1..=4).contains(&code) {
                assert_eq!(result.unwrap().changes[0].status, Some(code));
            } else {
                assert!(result.is_err(), "parent {parent} code {code}");
            }
        }
    }
}

#[test]
fn rejects_malformed_subject_payloads_and_overruns() {
    let parent = 26u32;
    let (raw, bits) = build(parent, 1, &[(0, &[Member::Subject])]);
    assert_eq!(bits, 464);
    let start = 5;
    assert_eq!(&raw[start..start + 51], subject_window().as_slice());
    for (offset, replacement) in [(0usize, 0u8), (14, b'G'), (50, 1)] {
        let mut broken = raw.clone();
        broken[start + offset] = replacement;
        assert!(decode(&broken, bits, parent).is_err(), "offset {offset}");
    }

    let mut w = BitWriter::new();
    w.int_packed(1);
    w.int_packed(1);
    w.int_packed(parent + 1 + 1);
    w.int_packed(408);
    w.repeat(false, 100);
    let (short, short_bits) = w.finish();
    assert!(decode(&short, short_bits, parent).is_err());

    let mut broken = raw.clone();
    broken[start + 14] = b'G';
    let err = decode(&broken, bits, parent).unwrap_err();
    let rendered = format!("{err:?}");
    assert!(!rendered.contains(SUBJECT));
    assert!(!rendered.contains("11111111"));
}

#[test]
fn redacts_subject_values_from_debug_output() {
    let (raw, bits) = build(26, 1, &[(0, &[Member::Subject])]);
    let delta = decode(&raw, bits, 26).unwrap();
    let subject = delta.changes[0].subject.as_ref().unwrap();
    assert_eq!(subject.as_str(), SUBJECT);
    assert_eq!(format!("{subject:?}"), "Subject(<redacted>)");
    let rendered = format!("{delta:?}");
    assert!(rendered.contains("redacted"));
    assert!(!rendered.contains(SUBJECT));
    assert!(!rendered.contains("11111111"));
    assert!(!rendered.contains("2222"));
    assert!(!rendered.contains("Riot"));
}

#[test]
fn rejects_high_padding_residual_and_length_mismatch() {
    let (raw, bits) = build(47, 1, &[(0, &[Member::Afk(true)])]);
    assert_eq!(bits % 8, 1);
    assert!(decode(&raw, bits, 47).is_ok());

    let last = raw.len() - 1;
    for shift in (bits % 8)..8 {
        let mut padded = raw.clone();
        padded[last] |= 1 << shift;
        assert_eq!(decode(&padded, bits, 47), Err(Error::Window));
    }

    assert_eq!(decode(&raw, bits + 1, 47), Err(Error::Window));
    assert_eq!(decode(&raw, bits + 7, 47), Err(Error::Window));
    assert_eq!(decode(&raw, bits - 1, 47), Err(Error::Window));
    assert_eq!(decode(&raw, 0, 47), Err(Error::Window));
    let mut longer = raw.clone();
    longer.push(0);
    assert_eq!(decode(&longer, bits, 47), Err(Error::Window));
    assert_eq!(decode(&raw[..raw.len() - 1], bits, 47), Err(Error::Window));
}

#[test]
fn rejects_every_truncation() {
    let (raw, bits) = build(47, 2, &[(0, &[Member::Afk(true)])]);
    for n in 0..bits {
        let len = (n as usize).div_ceil(8);
        assert!(
            decode(&raw[..len], n, 47).is_err(),
            "truncated to {n} of {bits} bits"
        );
    }
    let (raw, bits) = build(26, 1, &[(0, &[Member::Subject])]);
    for n in 0..bits {
        let len = (n as usize).div_ceil(8);
        assert!(
            decode(&raw[..len], n, 26).is_err(),
            "truncated to {n} of {bits} bits"
        );
    }
}
