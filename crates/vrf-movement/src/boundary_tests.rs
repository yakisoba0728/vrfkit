//! Independent boundary reproductions for the updates and movement windows.
use vrf_bitio::BitReader;
use vrf_testkit::{BitWrite, BitWriter};

use crate::decode_movement_rpc;

#[test]
fn missing_array_terminator_is_counted_when_outer_rpc_is_complete() {
    // Capacity one, no inner terminator, complete outer RPC.
    let bytes = [0x08, 0x20, 0x04, 0, 0];
    let mut reader = BitReader::with_bit_len(&bytes, 33).unwrap();

    let result = decode_movement_rpc(&mut reader, |_| panic!("no update exists")).unwrap();

    assert_eq!(result.update_count, 1);
    assert_eq!(result.error_count, 1);
}

#[test]
fn unobserved_sized_window_is_refused_with_or_without_extra_bits() {
    for extra_bits in [0, 8] {
        let mut stream = BitWriter::new();
        stream.u16(11).u8(0x52).bits(0, 3).bits(0xff, extra_bits);
        let mut array = BitWriter::new();
        array.int_packed(1).int_packed(1);
        array.int_packed(3).int_packed(32).u32(77);
        array
            .int_packed(4)
            .int_packed(stream.bit_len())
            .extend_bits(&stream);
        array.int_packed(0).int_packed(0);
        let mut rpc = BitWriter::new();
        rpc.bit(false).int_packed(2).int_packed(array.bit_len());
        rpc.extend_bits(&array).int_packed(0);
        let (bytes, bits) = rpc.finish();
        let mut reader = BitReader::with_bit_len(&bytes, u64::from(bits)).unwrap();

        let result = decode_movement_rpc(&mut reader, |_| panic!("no move exists")).unwrap();

        assert_eq!(result.error_count, 1);
        assert_eq!(result.component_streams, 1);
        assert_eq!(result.component_errors, 1);
        assert_eq!(result.component_complete, 0);
    }
}

#[test]
fn sparse_array_is_clean_when_capacity_exceeds_changed_elements() {
    for changed in [false, true] {
        let mut array = BitWriter::new();
        array.int_packed(3);
        if changed {
            array.int_packed(3).int_packed(0);
        }
        array.int_packed(0);
        let mut rpc = BitWriter::new();
        rpc.bit(false).int_packed(2).int_packed(array.bit_len());
        rpc.extend_bits(&array).int_packed(0);
        let (bytes, bits) = rpc.finish();
        let mut reader = BitReader::with_bit_len(&bytes, u64::from(bits)).unwrap();

        let result = decode_movement_rpc(&mut reader, |_| panic!("no move exists")).unwrap();

        assert_eq!(result.update_count, 3);
        assert_eq!(result.error_count, 0);
    }
}
