use std::io::Read;

use flate2::bufread::GzDecoder;
use vrf_decode::reset_pose;
use vrfkit::{ReplayReader, vrfview::Options};

use super::fixtures::{EVENT, FRIENDLY, SUBJECT, match_summary, viewer_replay};

pub fn assert_private(text: &str) {
    for token in [
        SUBJECT,
        FRIENDLY,
        EVENT,
        "PrivateDir392",
        "PrivateFile169",
        "PrivateBranch744",
    ] {
        assert!(!text.contains(token), "private marker in output: {token}");
    }
}

#[test]
fn non_finite_translation_and_rotation_refuse_the_whole_pose() {
    let decode = |rotation: [f64; 3], position: [f64; 3]| {
        reset_pose::decode(
            "++Ares-Core+release-12.10",
            [
                (&[4], 8),
                (&rotation.map(f64::to_le_bytes).concat(), 192),
                (&position.map(f64::to_le_bytes).concat(), 192),
                (&[1f64.to_le_bytes(); 3].concat(), 192),
            ],
        )
    };
    let rotation = [0., 0., 0.5];
    let position = [1., 2., 3.];
    assert!((decode(rotation, position).unwrap().yaw_degrees - 60.).abs() < 1e-10);
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        for axis in 0..3 {
            let mut angles = rotation;
            angles[axis] = bad;
            let mut coordinates = position;
            coordinates[axis] = bad;
            assert_eq!(decode(angles, position), Err(reset_pose::Error::Value));
            assert_eq!(decode(rotation, coordinates), Err(reset_pose::Error::Value));
        }
    }
}

#[test]
fn sample_rate_accepts_endpoints_and_refuses_out_of_range_values() {
    let options = Options::default();
    for hz in [0, 1, 1000] {
        assert_eq!(options.with_sample_hz(hz).unwrap().sample_hz(), hz);
    }
    for hz in [1001, u16::MAX] {
        assert!(matches!(
            options.with_sample_hz(hz),
            Err(vrfkit::vrfview::Error::Rate)
        ));
    }
}

#[test]
fn viewer_redacts_account_and_metadata_in_json_and_gzip() {
    let data = viewer_replay();
    let game = match_summary(&data).unwrap();
    let player = game.roster.players().next().unwrap();
    assert_eq!(player.subject.as_ref().unwrap().as_str(), SUBJECT);
    assert_private(&format!("{player:?}"));
    let (bundle, summary) = Options::default().read(&data).unwrap();
    assert_eq!(summary.metadata.info.friendly_name, FRIENDLY);
    assert_eq!(summary.event_chunks, 1);
    assert_eq!(summary.movement_rows, 2);
    let mut json = Vec::new();
    bundle.write_json(&mut json).unwrap();
    assert_private(std::str::from_utf8(&json).unwrap());
    let parsed: serde_json::Value = serde_json::from_slice(&json).unwrap();
    assert_eq!(parsed["players"][0]["label"], "Player 1");
    assert_eq!(parsed["provenance"]["redacted"], true);
    assert_eq!(parsed["tracks"][0]["samples"][0], 1250);

    // gzip is a viewer output format. The replay reader accepts no gzip wrapper.
    let mut gzip = Vec::new();
    bundle.write_gzip(&mut gzip).unwrap();
    let mut decoder = GzDecoder::new(gzip.as_slice());
    let header = decoder.header().unwrap();
    assert!(header.filename().is_none() && header.comment().is_none());
    let mut plain = Vec::new();
    decoder.read_to_end(&mut plain).unwrap();
    json.push(b'\n');
    assert_eq!(plain, json);
    assert!(decoder.into_inner().is_empty());
    let mut bad_trailer = gzip.clone();
    *bad_trailer.last_mut().unwrap() ^= 1;
    for malformed in [&gzip[..3], &gzip[..gzip.len() - 1], &bad_trailer] {
        assert!(
            GzDecoder::new(malformed)
                .read_to_end(&mut Vec::new())
                .is_err()
        );
        assert!(ReplayReader.read_metadata(malformed).is_err());
        assert!(Options::default().read(malformed).is_err());
    }
}
