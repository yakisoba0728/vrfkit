#![forbid(unsafe_code)]

use super::*;
use std::convert::Infallible;
use vrf_base::MAX_ACTIVE_CHANNELS;

fn fragment(index: u32, first: bool, last: bool) -> BunchHeader {
    BunchHeader {
        channel_index: index,
        partial: true,
        partial_initial: first,
        partial_final: last,
        ..BunchHeader::default()
    }
}

#[test]
fn active_assemblies_share_the_channel_limit_and_allow_replacement() {
    assert_eq!(MAX_ACTIVE_PARTIAL_BUNCHES, MAX_ACTIVE_CHANNELS);
    let mut fragments = Fragments::default();
    let mut channel = Channel::default();
    let mut stats = NetStats::default();
    let mut reasons = Vec::new();
    for index in 0..=MAX_ACTIVE_PARTIAL_BUNCHES as u32 {
        fragments
            .push(
                fragment(index, true, false),
                BitSpan::from(&[]),
                &mut channel,
                &mut stats,
                |row| {
                    reasons.push(row.reason);
                    Ok::<_, Infallible>(())
                },
            )
            .unwrap();
    }
    assert_eq!(fragments.pending.len(), MAX_ACTIVE_PARTIAL_BUNCHES);
    fragments
        .push(
            fragment(12, true, false),
            BitSpan::from(&[55]),
            &mut channel,
            &mut stats,
            |row| {
                reasons.push(row.reason);
                Ok::<_, Infallible>(())
            },
        )
        .unwrap();
    assert_eq!(
        reasons,
        [Reason::ActiveStateLimit, Reason::OverlappingInitial]
    );
    assert_eq!(stats.partial_resource_limit_failures, 1);
    assert_eq!(stats.partial_errors, 2);
    assert_eq!(fragments.bits, 8);
    assert_eq!(fragments.take(12).unwrap().bytes, [55]);
    assert_eq!(fragments.bits, 0);
}

#[test]
fn both_bit_limits_are_inclusive_and_fail_before_growing() {
    let mut assembly = Assembly {
        initial: fragment(3, true, false),
        sequence: Sequence::start(&BunchHeader::default()),
        bytes: Vec::new(),
        bits: 0,
    };
    let bytes = vec![0x59; MAX_SINGLE_PARTIAL_BITS / 8];
    let aggregate = MAX_BUFFERED_PARTIAL_BITS - MAX_SINGLE_PARTIAL_BITS;
    assert_eq!(
        assembly.append(BitSpan::from(&bytes), aggregate + 1, false),
        Err(Reason::BufferedBitsLimit)
    );
    assert_eq!(assembly.bytes.capacity(), 0);
    assembly
        .append(BitSpan::from(&bytes), aggregate, false)
        .unwrap();
    assert_eq!(assembly.bits, MAX_SINGLE_PARTIAL_BITS);
    let extra = BitSpan::with_bit_len(&[1], 1).unwrap();
    assert_eq!(
        assembly.append(extra, assembly.bits, true),
        Err(Reason::BufferedBitsLimit)
    );
    assert_eq!(assembly.bytes, bytes);
}

#[test]
fn complete_chains_reuse_storage_and_clear_dirty_padding() {
    let mut fragments = Fragments::default();
    let mut channel = Channel::default();
    let mut stats = NetStats::default();
    let mut address = None;
    for n in [8192, 129, 10, 1] {
        let bytes = [0xff; 1025];
        let span = BitSpan::new(&bytes, 3, n).unwrap();
        let chain = fragments
            .push(
                fragment(1, true, true),
                span,
                &mut channel,
                &mut stats,
                |_| Err(()),
            )
            .unwrap()
            .unwrap();
        assert_eq!(chain.bytes, span.to_vec());
        assert_eq!(
            *address.get_or_insert(chain.bytes.as_ptr()),
            chain.bytes.as_ptr()
        );
        fragments.recycle(chain);
        assert_eq!(fragments.bits, 0);
    }
    assert_eq!(stats.partial_fragments, 4);
    assert_eq!(stats.partial_completed, 4);
}

#[test]
fn tiny_pending_chains_do_not_capture_a_large_spare() {
    let mut fragments = Fragments::default();
    let mut channel = Channel::default();
    let mut stats = NetStats::default();
    let payload = vec![1; 16 * 1024];
    let full = fragments
        .push(
            fragment(3, true, true),
            BitSpan::from(&payload[..]),
            &mut channel,
            &mut stats,
            |_| Err(()),
        )
        .unwrap()
        .unwrap();
    let address = full.bytes.as_ptr();
    fragments.recycle(full);
    for id in 0..32 {
        fragments
            .push(
                fragment(id, true, false),
                BitSpan::from(&[]),
                &mut channel,
                &mut stats,
                |_| Err(()),
            )
            .unwrap();
        assert_eq!(fragments.pending[&id].bytes.capacity(), 0);
    }
    assert_eq!(fragments.spare.as_ptr(), address);
    assert_eq!(fragments.bits, 0);
    for id in 32..64 {
        fragments
            .push(
                fragment(id, true, false),
                BitSpan::from(&[7]),
                &mut channel,
                &mut stats,
                |_| Err(()),
            )
            .unwrap();
        assert!(fragments.pending[&id].bytes.capacity() < payload.len());
    }
    assert_eq!(fragments.spare.as_ptr(), address);
    assert_eq!(fragments.bits, 32 * 8);
}

#[test]
fn repeated_long_chains_reuse_the_final_buffer_from_the_first_byte() {
    let mut fragments = Fragments::default();
    let mut channel = Channel::default();
    let mut stats = NetStats::default();
    let bytes = [0x75; 1024];
    let mut base = None;
    for _ in 0..3 {
        for i in 0..64 {
            let part = fragment(4, i == 0, i == 63);
            let result = fragments
                .push(
                    part,
                    BitSpan::from(&bytes),
                    &mut channel,
                    &mut stats,
                    |_| Err(()),
                )
                .unwrap();
            if let Some(assembled) = result {
                assert_eq!(i, 63);
                assert_eq!(assembled.bytes.len(), 64 * bytes.len());
                assert_eq!(
                    *base.get_or_insert(assembled.bytes.as_ptr()),
                    assembled.bytes.as_ptr()
                );
                fragments.recycle(assembled);
            } else if let Some(addr) = base {
                assert_eq!(fragments.pending[&4].bytes.as_ptr(), addr);
            }
        }
    }
    assert_eq!(stats.partial_completed, 3);
}

#[test]
fn uneven_growth_stays_inside_the_single_chain_budget() {
    let mut chain = Assembly {
        initial: fragment(3, true, false),
        sequence: Sequence::start(&BunchHeader::default()),
        bytes: Vec::new(),
        bits: 0,
    };
    let bytes = [0xff; 2029];
    while chain.bits < MAX_SINGLE_PARTIAL_BITS {
        let n = (MAX_SINGLE_PARTIAL_BITS - chain.bits).min(bytes.len() * 8);
        let part = BitSpan::with_bit_len(&bytes, n as u64).unwrap();
        chain.append(part, chain.bits, false).unwrap();
        assert!(chain.bytes.capacity() <= MAX_SINGLE_PARTIAL_BITS / 8);
    }
    assert_eq!(chain.bytes.len(), MAX_SINGLE_PARTIAL_BITS / 8);
}
