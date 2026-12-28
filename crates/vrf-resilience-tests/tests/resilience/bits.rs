use vrf_bitio::{BitError, BitReader};
use vrf_net::field::{FieldSink, parse_rep_layout};
use vrf_testkit::{BitWrite, BitWriter, pack};

#[test]
fn unaligned_reads_respect_the_logical_end_and_do_not_consume_on_overrun() {
    for offset in 1..8 {
        let mut reader = BitReader::with_bit_len(&[0xff; 10], offset + 64).unwrap();
        reader.skip_bits(offset).unwrap();
        assert_eq!(reader.read_bits(0), Ok(0));
        assert_eq!(reader.read_signed_bits(0), Ok(0));
        for count in [65, u32::MAX] {
            assert_eq!(
                reader.read_bits(count),
                Err(BitError::InvalidReadWidth { count })
            );
            assert_eq!(
                reader.read_compressed_rotator(count),
                Err(BitError::InvalidRotatorWidth { width: count })
            );
        }
        assert_eq!(reader.position(), offset);
        assert_eq!(reader.clone().read_bits(64), Ok(u64::MAX));
        reader.read_bit().unwrap();
        assert!(matches!(reader.read_bits(64), Err(BitError::Eof { .. })));
        assert!(reader.sub_reader(u64::MAX).is_err());
        assert_eq!(reader.bits_remaining(), 63);
        assert_eq!(reader.read_signed_bits(63), Ok(-1));
        assert!(matches!(reader.read_bit(), Err(BitError::Eof { .. })));
    }
}

#[test]
fn packed_integer_prefixes_never_use_padding_as_a_terminator() {
    for value in [0, 127, 128, 1 << 14, 1 << 21, 1 << 28, u32::MAX] {
        for offset in 0..8 {
            let mut wire = vec![true; offset];
            wire.int_packed(value);
            let bytes = pack(&wire);
            for end in offset..=wire.len() {
                let mut reader = BitReader::with_bit_len(&bytes, end as u64).unwrap();
                reader.skip_bits(offset as u64).unwrap();
                if end == wire.len() {
                    assert_eq!(reader.read_int_packed(), Ok(value));
                } else {
                    assert!(matches!(
                        reader.read_int_packed(),
                        Err(BitError::Eof { .. })
                    ));
                }
                assert_eq!(reader.bits_remaining(), ((end - offset) % 8) as u64);
            }
        }
    }
    assert_eq!(
        BitReader::new(&[1; 5]).read_int_packed(),
        Err(BitError::MalformedIntPacked { position: 0 })
    );
    assert_eq!(
        BitReader::new(&[1, 1, 1, 1, 32]).read_int_packed(),
        Err(BitError::IntPackedOverflow { position: 0 })
    );
}

#[test]
fn allocating_and_streaming_string_checks_agree_on_errors_and_cursor() {
    for offset in 0..8 {
        let position = offset as u64;
        let check = |length: i32, body: &[u8], expected: BitError, consumed: u64| {
            let mut wire = vec![true; offset];
            wire.i32(length).bytes(body).u8(0x42);
            let bytes = pack(&wire);
            let mut read = BitReader::new(&bytes);
            read.skip_bits(position).unwrap();
            let mut validate = read.clone();
            assert_eq!(read.read_fstring(16), Err(expected.clone()));
            assert_eq!(validate.validate_fstring(16), Err(expected));
            assert_eq!(read.position(), position + 32 + consumed);
            assert_eq!(validate.position(), read.position());
            assert_eq!(read.read_u8(), Ok(0x42));
        };
        for length in [i32::MAX, i32::MIN, -9, 17, 2, -1] {
            check(
                length,
                &[],
                BitError::InvalidLength {
                    position,
                    length: i64::from(length),
                },
                0,
            );
        }
        check(2, &[0xff, 0], BitError::InvalidString { position }, 16);
        for surrogate in [0xd800u16, 0xdfff] {
            let [lo, hi] = surrogate.to_le_bytes();
            check(
                -2,
                &[lo, hi, 0, 0],
                BitError::InvalidString { position },
                32,
            );
        }
    }
}

#[derive(Default)]
struct Fields(Vec<u32>);

impl FieldSink for Fields {
    fn on_field(&mut self, handle: u32, bits: u32, r: BitReader<'_>) {
        assert_eq!(handle, 0);
        assert_eq!(r.len_bits(), u64::from(bits));
        self.0.push(bits);
    }

    fn on_rpc(&mut self, _: u32, _: u32, _: BitReader<'_>) {
        panic!("unexpected RPC in property stream");
    }
}

#[test]
fn property_widths_describe_windows_even_when_too_wide_for_a_scalar() {
    for width in [0, 65, u32::MAX] {
        let mut wire = BitWriter::new();
        wire.bit(false).int_packed(1).int_packed(width);
        if width <= 65 {
            wire.repeat(false, width as usize).int_packed(0);
        }
        let (bytes, bits) = wire.finish();
        let mut reader = BitReader::with_bit_len(&bytes, bits.into()).unwrap();
        let mut sink = Fields::default();
        let outcome = parse_rep_layout(&mut reader, &mut sink).unwrap();
        if width == u32::MAX {
            assert_eq!(outcome, (0, u64::from(bits) - 1));
            assert!(sink.0.is_empty());
        } else {
            assert_eq!(outcome, (1, 0));
            assert_eq!(sink.0, [width]);
        }
        assert!(reader.at_end());
    }
}
