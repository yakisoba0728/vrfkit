#![forbid(unsafe_code)]

use super::*;

fn hex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
        .collect()
}

/// Synthetic staging samples in the public ab13d81f transform tests.
/// At 287 bits the four wide words are followed by three bytes and a tail.
#[test]
fn known_words_bytes_and_partial_tail_encode_to_the_same_wire_sample() {
    let input = hex("bfdf6f9ea1f27ba00000c66eafaf2e0000339c0dd34b0c45c48063038003562a43c0c949");
    for (build, plain) in [
        (
            Build::V1106,
            "9e33b8bf58f4bdd61f6ffd121c852d6a98c47a633bb6eabf3bf236889693397df4d96032",
        ),
        (
            Build::V1210,
            "100ca461300f080493400100000040394e5120000000b0792c626000000080fe7f3c2000",
        ),
        (
            Build::V1311,
            "be578e156929d5dfbad4f2bed5b3bdbece92bcc320c7f04abd0c38368877f97454e05535",
        ),
        (
            Build::VChina1311,
            "0b999a1dcd04b1c33baae4f5907af2471acb47d3e86870c342a25145edeab1b463bba81f",
        ),
    ] {
        let encoded = build.encode(2, &unpack(&hex(plain))[..287]);
        assert_eq!(encoded, unpack(&input)[..287], "{build:?}");
    }
}

#[test]
fn thirty_two_bit_word_and_partial_bytes_use_exact_actor_and_length() {
    for (build, actor, wire) in [
        (Build::V1311, 1971 ^ 47, "88d27f30551c"),
        (Build::VChina1311, 533 ^ 47, "ee3747a12e00"),
    ] {
        let plain = unpack(&hex("100ca2613000"));
        let bits = &plain[..47];
        let encoded = build.encode(actor, bits);
        assert_eq!(pack(&encoded), hex(wire));
        assert_ne!(build.encode(actor + 1, bits), encoded);
        assert_ne!(build.encode(actor, &plain)[..47], encoded);
    }
}

#[test]
fn profiles_are_exact_and_scratch_padding_stays_intact() {
    assert_eq!(Build::ALL.len(), 29);
    assert_eq!(Build::from_branch("++Ares-Core+release-13.03"), None);
    assert_eq!(Build::from_branch("13.11"), None);
    for &build in Build::ALL {
        assert_eq!(Build::from_branch(build.branch()), Some(build));
        let mut bytes = [0xff; 40];
        for n in 0..=288 {
            bytes.fill(0xff);
            build.scramble(0xffff_fffe, &mut bytes, n);
            assert!(unpack(&bytes)[n..].iter().all(|&bit| bit));
            assert_eq!(
                unpack(&bytes)[..n],
                build.encode(0xffff_fffe, &vec![true; n])
            );
        }
    }
}
