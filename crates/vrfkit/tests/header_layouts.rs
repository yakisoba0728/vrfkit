//! Header layout family of every registered build.
//!
//! `vrf-container` picks the legacy header (no Valorant skip field) from a
//! branch list it cannot check against the transform registry, because it does
//! not depend on `vrf-transform`. This test does: every registered build must
//! be placed in one family here, so a new build is a conscious choice, and
//! each family must parse its own shape and refuse the other.

#![forbid(unsafe_code)]

use vrf_container::parse_preamble;
use vrf_testkit::{Info, chunk, header_payload_for_branch, replay_info};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Header {
    /// 11.06-12.05: `UE4Version` follows the branch directly.
    Legacy,
    /// 12.06 onward: a length-prefixed Valorant extension follows the branch.
    Modern,
}

/// Every registered build in `vrf_transform::ALL_VERSIONS` order.
const PINNED: &[(&str, Header)] = &[
    ("++Ares-Core+release-11.06", Header::Legacy),
    ("++Ares-Core+release-11.07", Header::Legacy),
    ("++Ares-Core+release-11.08", Header::Legacy),
    ("++Ares-Core+release-11.09", Header::Legacy),
    ("++Ares-Core+release-11.10", Header::Legacy),
    ("++Ares-Core+release-11.11", Header::Legacy),
    ("++Ares-Core+release-12.00", Header::Legacy),
    ("++Ares-Core+release-12.01", Header::Legacy),
    ("++Ares-Core+release-12.02", Header::Legacy),
    ("++Ares-Core+release-12.03", Header::Legacy),
    ("++Ares-Core+release-12.04", Header::Legacy),
    ("++Ares-Core+release-12.05", Header::Legacy),
    ("++Ares-Core+release-12.06", Header::Modern),
    ("++Ares-Core+release-12.07", Header::Modern),
    ("++Ares-Core+release-12.08", Header::Modern),
    ("++Ares-Core+release-12.09", Header::Modern),
    ("++Ares-Core+release-12.10", Header::Modern),
    ("++Ares-Core+release-12.11", Header::Modern),
    ("++Ares-Core+release-13.00", Header::Modern),
    ("++Ares-Core+release-13.01", Header::Modern),
    ("++Ares-Core+release-13.02", Header::Modern),
    ("++Ares-Core+release-13.04", Header::Modern),
    ("++Ares-Core+release-13.05", Header::Modern),
    ("++Ares-Core+release-13.06", Header::Modern),
    ("++Ares-Core+release-13.08", Header::Modern),
    ("++Ares-Core+release-13.09", Header::Modern),
    ("++Ares-Core+release-13.10", Header::Modern),
    ("++Ares-Core+release-13.11", Header::Modern),
    ("++Ares-Core+release-china-13.11", Header::Modern),
];

/// The extension shape measured on 12.11: a count of 3, then three bytes.
const SKIP: &[u8] = &[3, 0, 0, 0, 49, 56, 0];

/// Whether `branch` parses as a complete, correctly read header when its
/// payload has the given shape. "Correctly read" means `UE4Version` came out as
/// the 1001 the fixture wrote and no bytes were left over: a misread layout
/// can still parse, with a wrong version.
fn reads_cleanly(branch: &str, valorant_skip: &[u8]) -> bool {
    let mut file = replay_info(&Info::default());
    file.extend(chunk(
        0,
        &header_payload_for_branch(branch, 3, valorant_skip),
    ));
    match parse_preamble(&file) {
        Ok(preamble) => {
            let header = &preamble.header;
            header.replay_version.branch == branch
                && header.ue4_version == 1001
                && header.platform == "Windows"
                && header.trailing_bytes == 0
        }
        Err(_) => false,
    }
}

#[test]
fn every_registered_build_has_a_pinned_header_layout() {
    let supported: Vec<&str> = vrf_transform::ALL_VERSIONS
        .iter()
        .map(|version| version.branch())
        .collect();
    let pinned: Vec<&str> = PINNED.iter().map(|(branch, _)| *branch).collect();
    assert_eq!(
        pinned, supported,
        "place every registered build in a header family"
    );
    assert!(PINNED.iter().any(|(_, family)| *family == Header::Legacy));
    assert!(PINNED.iter().any(|(_, family)| *family == Header::Modern));
}

#[test]
fn each_registered_build_reads_its_own_header_shape_and_refuses_the_other() {
    for (branch, family) in PINNED {
        let (own, other): (&[u8], &[u8]) = match family {
            Header::Legacy => (&[], SKIP),
            Header::Modern => (SKIP, &[]),
        };
        assert!(
            reads_cleanly(branch, own),
            "{branch}: {family:?} shape must read cleanly"
        );
        assert!(
            !reads_cleanly(branch, other),
            "{branch}: the {family:?} header must not also accept the other shape"
        );
    }
}

#[test]
fn an_unregistered_future_build_reads_the_modern_header() {
    // The default for an unknown branch is the newest layout, and a legacy
    // shaped header fails loudly rather than being read as modern.
    for branch in [
        "++Ares-Core+release-13.12",
        "++Ares-Core+release-14.00",
        "++Ares-Core+release-china-13.12",
    ] {
        assert!(reads_cleanly(branch, SKIP), "{branch}");
        assert!(!reads_cleanly(branch, &[]), "{branch}");
    }
}
