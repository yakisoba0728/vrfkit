#![forbid(unsafe_code)]

//! Public contract tests share a single integration target.

#[path = "contract/bits.rs"]
mod bits;
#[path = "contract/numbers.rs"]
mod numbers;
#[path = "contract/text.rs"]
mod text;

use std::io;
use vrf_base::{BitCount, ByteCount, ByteLimit, Cause, Fault, ReadError};

#[test]
fn bounded_counts_and_units() {
    for n in [0, 1, 7, 8, 9, u64::MAX - 1, u64::MAX] {
        let bytes = BitCount(n).bytes();
        assert_eq!(bytes.0, n / 8 + u64::from(n % 8 != 0));
        assert_eq!(ByteCount(n).bits(), n.checked_mul(8).map(BitCount));
    }
    let max = ByteLimit::new(usize::MAX);
    assert_eq!(max.checked_add(usize::MAX, 1), None);
    assert_eq!(max.remaining(usize::MAX), Some(0));
    let small = ByteLimit::new(12);
    assert_eq!(small.checked_add(10, 2), Some(12));
    assert_eq!(small.checked_add(10, 3), None);
    assert_eq!(small.remaining(13), None);
    assert_eq!(ByteLimit::try_from(12u64), Ok(small));
}

#[test]
fn stop_causes_are_distinct_and_retain_the_original_details() {
    let quota = ReadError::<String>::InputLimit {
        limit: ByteLimit(0),
    };
    assert_eq!(quota.to_string(), "replay input exceeds the 0-byte limit");
    let fault: ReadError<String> = io::Error::from(io::ErrorKind::Interrupted).into();
    let ReadError::Replay(Fault::Io(io)) = fault else {
        panic!()
    };
    assert_eq!(io.kind(), io::ErrorKind::Interrupted);
    let original = io::Error::other("failure");
    let cause = Cause::new(original);
    assert_eq!(
        cause.downcast_ref::<io::Error>().unwrap().to_string(),
        "failure"
    );
    assert_eq!(Fault::Frame(cause).to_string(), "frame error: failure");
    let rejection = String::from("cancel");
    let ptr = rejection.as_ptr();
    let stop = ReadError::Consumer(rejection);
    assert_eq!(stop.to_string(), "replay consumer stopped: cancel");
    assert!(matches!(stop, ReadError::Consumer(s) if s.as_ptr() == ptr));
}

// Independent bit-by-bit fixture packing. This exposes wrong alignment and
// bit order without sharing the production window arithmetic.
fn pack(bits: impl IntoIterator<Item = bool>) -> Vec<u8> {
    let mut data = Vec::new();
    for (i, bit) in bits.into_iter().enumerate() {
        if i % 8 == 0 {
            data.push(0u8);
        }
        data[i / 8] |= (bit as u8) << (i % 8);
    }
    data
}

fn offset(bytes: &[u8], prefix: usize) -> Vec<u8> {
    let bits = bytes
        .iter()
        .flat_map(|byte| (0..8).map(move |bit| byte >> bit & 1 != 0));
    pack(
        std::iter::repeat_n(true, prefix)
            .chain(bits)
            .chain([true; 72]),
    )
}
