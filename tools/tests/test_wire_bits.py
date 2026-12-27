"""wire_bits.py: the bit reader and array parsers every research extractor shares.

Windows are built by wire_fixtures.py from the format, never by the module under
test, so a reader that is wrong in the same way as its writer would still fail.
"""
import struct
import unittest
import unittest.mock
import weakref

import numpy as np
import pyarrow as pa
import pyarrow.parquet as pq

from support import TempDirTestCase, retained_parquet_readers
from wire_fixtures import BitWriter, CHECKPOINT_FIELD_SCHEMA, FIELD_SCHEMA, array, field_row, pack_bits, packed
import wire_bits as wire


def bits_of(*fields):
    raw, count = pack_bits(*fields)
    return wire.Bits(raw, count)


class BitsConstructionTests(unittest.TestCase):
    def test_a_window_must_be_bytes_of_exactly_the_declared_length(self):
        for raw, count in ((b"\x00", 9), (b"\x00\x00", 8), (bytearray(1), 8), (None, 8),
                           (b"", -1), (b"\x00", True), (b"\x00", 8.0)):
            with self.subTest(raw=raw, count=count):
                with self.assertRaises(wire.WireError) as raised:
                    wire.Bits(raw, count)
                self.assertEqual(str(raised.exception), "invalid_window")

    def test_an_empty_window_is_valid_and_has_nothing_to_read(self):
        bits = wire.Bits(b"", 0)
        self.assertEqual(bits.remaining(), 0)
        with self.assertRaises(wire.WireError):
            bits.read(1)

    def test_wire_errors_are_input_errors(self):
        self.assertTrue(issubclass(wire.WireError, wire.InputError))
        self.assertTrue(issubclass(wire.InputError, ValueError))


class ReadTests(unittest.TestCase):
    def test_widths_and_integer_ranges_must_be_plain_integers_before_consuming_bits(self):
        for method in ("read", "take", "take_bytes", "take_int", "serialize_int"):
            for width in (True, False, 1.0, float("nan"), None, "2"):
                with self.subTest(method=method, width=width):
                    bits = wire.Bits(b"\xff", 8)
                    with self.assertRaises(wire.WireError):
                        getattr(bits, method)(width)
                    self.assertEqual(bits.remaining(), 8)
                    self.assertEqual(bits.read(8), 255)

    def test_array_indices_read_each_one_based_index_and_the_terminator_only(self):
        data = BitWriter().packed(1).write(3, 2).packed(2).write(0, 2).packed(0).write(1, 1)
        bits = wire.ExactBits(*data.to_bytes())
        self.assertEqual([(i, bits.read(2)) for i in bits.array_indices(2)], [(0, 3), (1, 0)])
        self.assertEqual(bits.read(1), 1)
        bits.finish()
        for entries, count, error in (((0,), 1, "bad_index"), ((1, 1, 0), 2, "bad_index"),
                                      ((2, 1, 0), 2, "bad_index"), ((1, 2), 1, "bad_end"),
                                      ((1,), 0, "bad_end"), ((1,), 1, "truncated")):
            bits = wire.ExactBits(packed(*entries), len(entries) * 8)
            with self.subTest(entries=entries, count=count), self.assertRaisesRegex(wire.WireError, error):
                list(bits.array_indices(count, index_error="bad_index", end_error="bad_end"))

    def test_array_headers_do_not_coerce_counts_or_the_expected_member_handle(self):
        raw, count = BitWriter().packed(1).packed(1).write(1, 1).packed(0).to_bytes()
        for value in (False, 0.0, None, -1):
            with self.subTest(value=value):
                bits = wire.ExactBits(raw, count)
                with self.assertRaisesRegex(wire.WireError, "array_count"):
                    list(bits.array_indices(value))
                with self.assertRaisesRegex(wire.WireError, "route_member"):
                    bits.member(value, "route_member")
                self.assertEqual(bits.remaining(), count)
                field = bits.member(0)
                self.assertEqual(field.read(1), 1)
                field.finish()
                self.assertEqual(bits.packed(), 0)

    def test_padding_is_checked_only_on_routes_that_require_it(self):
        for value, width in ((b"", 0), (b"\xff", 8), (b"\x07", 3)):
            wire.ExactBits(value, width).check_padding("domain_padding")
        bits = wire.ExactBits(b"\x87", 3)
        with self.assertRaisesRegex(wire.WireError, "domain_padding"):
            bits.check_padding("domain_padding")
        self.assertEqual(bits.read(3), 7)

    def test_bits_are_read_lsb_first_across_byte_boundaries(self):
        bits = wire.Bits(bytes([0b10110101, 0b00000011]), 16)
        self.assertEqual(bits.read(3), 0b101)
        # The two bytes are the little-endian integer 0x03B5; bits 3..9 of it.
        self.assertEqual(bits.read(7), (0x03B5 >> 3) & 0x7F)
        self.assertEqual(bits.remaining(), 6)

    def test_reads_round_trip_every_width_up_to_64(self):
        for width in (1, 7, 8, 9, 31, 32, 33, 63, 64):
            value = ((1 << width) - 1) ^ (0b101 & ((1 << width) - 1))
            with self.subTest(width=width):
                bits = bits_of((1, 3), (value, width), (0b11, 2))
                self.assertEqual(bits.read(3), 1)
                self.assertEqual(bits.read(width), value)
                self.assertEqual(bits.read(2), 0b11)
                self.assertEqual(bits.remaining(), 0)

    def test_a_read_past_the_end_or_over_64_bits_or_negative_fails(self):
        for width in (9, 65, -1):
            with self.subTest(width=width):
                bits = bits_of((0xFF, 8))
                with self.assertRaises(wire.WireError) as raised:
                    bits.read(width)
                self.assertEqual(str(raised.exception), wire.Bits.TRUNCATED)
                self.assertEqual(bits.remaining(), 8, "a failed read must not move the cursor")

    def test_a_read_wider_than_64_bits_fails_even_when_the_bits_exist(self):
        bits = wire.Bits(bytes(9), 72)
        with self.assertRaises(wire.WireError):
            bits.read(65)
        self.assertEqual(bits.read(64), 0)

    def test_a_zero_width_read_is_zero_and_free(self):
        bits = bits_of((0xFF, 8))
        self.assertEqual(bits.read(0), 0)
        self.assertEqual(bits.remaining(), 8)

    def test_i32_is_twos_complement(self):
        for value in (0, 1, -1, 2**31 - 1, -2**31, 123456, -123456):
            with self.subTest(value=value):
                self.assertEqual(bits_of((value & 0xFFFFFFFF, 32)).i32(), value)

    def test_a_short_i32_is_truncated(self):
        with self.assertRaises(wire.WireError):
            bits_of((1, 31)).i32()


class TakeTests(unittest.TestCase):
    def test_large_byte_windows_keep_their_edges_and_the_following_bits(self):
        whole = bytes(range(256)) * 257
        for offset in range(8):
            for tail in (0, 3):
                width = len(whole) * 8 + tail
                expected = whole + (b"\x05" if tail else b"")
                wire_value = ((int.from_bytes(expected, "little") << offset)
                              | (0b11101 << (offset + width)) | ((1 << offset) - 1))
                length = offset + width + 5
                raw = wire_value.to_bytes((length + 7) // 8, "little")
                with self.subTest(offset=offset, tail=tail):
                    bits = wire.Bits(raw, length)
                    bits.read(offset)
                    self.assertEqual(bits.take_bytes(width), expected)
                    self.assertEqual(bits.read(5), 0b11101)

    def test_take_returns_a_bounded_reader_and_skips_the_parent(self):
        parent = bits_of((0b1011, 4), (0xAB, 8), (0b1, 1))
        parent.read(4)
        child = parent.take(8)
        self.assertEqual(parent.remaining(), 1)
        self.assertEqual(child.remaining(), 8)
        self.assertEqual(child.read(8), 0xAB)
        with self.assertRaises(wire.WireError):
            child.read(1)  # the child cannot see the parent's last bit
        self.assertEqual(parent.read(1), 1)

    def test_take_keeps_the_subclass_and_its_reasons(self):
        bits = wire.ArrayBits(*pack_bits((0, 8)))
        self.assertIsInstance(bits.take(4), wire.ArrayBits)
        with self.assertRaises(wire.WireError) as raised:
            bits.take(5)
        self.assertEqual(str(raised.exception), wire.ArrayBits.OVERRUN)

    def test_take_beyond_the_window_or_negative_is_an_overrun(self):
        for width in (9, -1):
            with self.subTest(width=width), self.assertRaises(wire.WireError) as raised:
                bits_of((0, 8)).take(width)
            self.assertEqual(str(raised.exception), wire.Bits.OVERRUN)

    def test_take_bytes_is_lsb_first_and_pads_the_last_byte_with_zero(self):
        bits = bits_of((0b101, 3), (0x1FF, 9))
        bits.read(3)
        self.assertEqual(bits.take_bytes(9), b"\xff\x01")
        bits = bits_of((0x3FF, 10))
        self.assertEqual(bits.take_bytes(10), b"\xff\x03")
        self.assertEqual(bits_of((0, 8)).take_bytes(0), b"")
        with self.assertRaises(wire.WireError):
            bits_of((0, 8)).take_bytes(9)

    def test_take_int_reads_wide_bits_lsb_first_with_the_overrun_reason(self):
        bits = bits_of((0b101, 3), (0x1FF, 9))
        bits.read(3)
        self.assertEqual(bits.take_int(9), 0x1FF)
        self.assertEqual(bits_of((0, 8)).take_int(0), 0)
        with self.assertRaises(wire.WireError) as raised:
            bits_of((0, 8)).take_int(9)
        self.assertEqual(str(raised.exception), wire.Bits.OVERRUN)


class PackedTests(unittest.TestCase):
    def test_an_unaligned_packed_int_ends_at_the_child_window(self):
        for offset in range(8):
            with self.subTest(offset=offset):
                parent = bits_of((0, offset), (0xff, 8), (0x02, 8), (0x7f, 7))
                parent.read(offset)
                self.assertEqual(parent.take(16).packed(), 255)
                self.assertEqual(parent.read(7), 0x7f)
                parent = bits_of((0, offset), (0xff, 8), (0x02, 8))
                parent.read(offset)
                child = parent.take(15)
                with self.assertRaisesRegex(wire.WireError, "truncated"):
                    child.packed()
                self.assertEqual(child.remaining(), 7)

    def test_guid_selection_uses_minimal_uint32_windows(self):
        for v in (0, 1, 127, 128, 129, 16383, 16384, 2**21 - 1, 2**21, 2**28 - 1, 2**28, 0xFFFFFFFF):
            self.assertEqual(wire.packed_guid(v), packed(v))
        for v in (-1, 2**32, True, None, 128.0):
            with self.assertRaises(wire.WireError):
                wire.packed_guid(v)

    def test_int_packed_round_trips_across_byte_counts(self):
        for value in (0, 1, 127, 128, 16383, 16384, 2**21, 2**28 - 1, 2**28, 2**32 - 1):
            with self.subTest(value=value):
                raw = packed(value)
                bits = wire.Bits(raw, len(raw) * 8)
                self.assertEqual(bits.packed(), value)
                self.assertEqual(bits.remaining(), 0)

    def test_a_fifth_byte_over_u32_overflows(self):
        # Four continuing bytes, then a fifth carrying 5 value bits (> 4 allowed).
        raw = bytes([0xFF, 0xFF, 0xFF, 0xFF, 0x20])
        with self.assertRaises(wire.WireError) as raised:
            wire.Bits(raw, 40).packed()
        self.assertEqual(str(raised.exception), wire.Bits.PACKED_OVERFLOW)
        # The largest legal fifth byte is accepted.
        self.assertEqual(wire.Bits(bytes([0xFF] * 4 + [0x1E]), 40).packed(), 2**32 - 1)

    def test_five_continuing_bytes_are_unterminated(self):
        with self.assertRaises(wire.WireError) as raised:
            wire.Bits(bytes([0x01] * 5), 40).packed()
        self.assertEqual(str(raised.exception), wire.Bits.PACKED_UNTERMINATED)

    def test_a_truncated_packed_int_is_truncated(self):
        with self.assertRaises(wire.WireError) as raised:
            wire.Bits(bytes([0x01]), 8).packed()
        self.assertEqual(str(raised.exception), wire.Bits.TRUNCATED)

    def test_nonminimal_termination_and_fifth_byte_error_precedence(self):
        for n in range(1, 5):
            raw = b"\x03" * n + b"\x00"
            exact = wire.ExactBits(raw, len(raw) * 8)
            with self.subTest(length=n + 1), self.assertRaisesRegex(wire.WireError, "nonminimal_packed"):
                exact.packed()
            self.assertEqual(exact.remaining(), 0)
            self.assertEqual(wire.Bits(raw, len(raw) * 8).packed(), sum(1 << (i * 7) for i in range(n)))
        for runaway, reason in ((False, "packed_overflow"), (True, "packed_unterminated")):
            bits = wire.Bits(b"\xff" * 5 + b"\0", 48)
            with self.assertRaisesRegex(wire.WireError, reason):
                bits.packed(runaway_first=runaway)
            self.assertEqual(bits.remaining(), 8)

    def test_array_bits_name_the_array_reasons(self):
        for reason, build in (
                (wire.ArrayBits.TRUNCATED, lambda: wire.ArrayBits(b"\x01", 8)),
                (wire.ArrayBits.PACKED_UNTERMINATED, lambda: wire.ArrayBits(bytes([1] * 5), 40)),
                (wire.ArrayBits.PACKED_OVERFLOW, lambda: wire.ArrayBits(bytes([0xFF] * 4 + [0x20]), 40))):
            with self.subTest(reason=reason), self.assertRaises(wire.WireError) as raised:
                build().packed()
            self.assertEqual(str(raised.exception), reason)
        self.assertEqual(wire.ArrayBits.OVERRUN, "invalid leaf width")


class SerializeIntTests(unittest.TestCase):
    def test_short_read_consumes_only_the_child_window(self):
        for n in range(8):
            parent = bits_of((3, 2), (0, n), (1, 1))
            parent.read(2)
            child = parent.take(n)
            with self.subTest(length=n), self.assertRaisesRegex(wire.WireError, "truncated"):
                child.serialize_int(129)
            self.assertEqual(child.remaining(), 0)
            self.assertEqual(parent.read(1), 1)

    def test_width_depends_on_the_bits_read(self):
        # max 5: bit 1, bit 2, then value+mask(4) < 5 only when value is 0.
        self.assertEqual(bits_of((0b0, 1), (0b0, 1), (0b0, 1)).serialize_int(5), 0)
        bits = bits_of((0b1, 1), (0b1, 1), (0b1, 1))
        self.assertEqual(bits.serialize_int(5), 3)
        self.assertEqual(bits.remaining(), 1, "value 3 + mask 4 >= 5 stops after two bits")

    def test_every_value_below_the_maximum_round_trips(self):
        for value_max in (1, 2, 3, 5, 8, 100):
            for value in range(value_max):
                with self.subTest(max=value_max, value=value):
                    writer, mask = BitWriter(), 1
                    seen = 0
                    while seen + mask < value_max:
                        writer.write((value >> (mask.bit_length() - 1)) & 1, 1)
                        if (value >> (mask.bit_length() - 1)) & 1:
                            seen |= mask
                        mask <<= 1
                    raw, count = writer.to_bytes()
                    raw = raw or b""
                    self.assertEqual(wire.Bits(raw, count).serialize_int(value_max), value)

    def test_max_one_is_zero_and_leaves_the_next_bit_unread(self):
        reader = bits_of((1, 1))
        self.assertEqual(reader.serialize_int(1), 0)
        self.assertEqual(reader.read(1), 1)

    def test_a_nonpositive_maximum_is_refused(self):
        for value_max in (0, -3):
            with self.subTest(value_max=value_max), self.assertRaises(wire.WireError) as raised:
                bits_of((0, 8)).serialize_int(value_max)
            self.assertEqual(str(raised.exception), "serialize_int_max")


class FastArrayHeaderTests(unittest.TestCase):
    def header(self, deletes, changed, *, support=1, array_key=7, base_key=3, tail_bits=0):
        writer = BitWriter().write(support, 1)
        for value in (array_key, base_key, len(deletes), changed):
            writer.write(value & 0xFFFFFFFF, 32)
        for item in deletes:
            writer.write(item & 0xFFFFFFFF, 32)
        writer.write(0, tail_bits)
        raw, count = writer.to_bytes()
        return wire.Bits(raw, count)

    def test_the_header_reads_keys_deleted_ids_and_the_changed_count(self):
        bits = self.header([5, 9], 1, tail_bits=40)
        self.assertEqual(wire.fastarray_header(bits), (7, 3, [5, 9], 1))
        self.assertEqual(bits.remaining(), 40)

    def test_an_unsupported_support_bit_is_refused(self):
        with self.assertRaisesRegex(wire.WireError, "unsupported_support_bit"):
            wire.fastarray_header(self.header([], 0, support=0))

    def test_negative_counts_are_refused(self):
        with self.assertRaises(wire.WireError):
            wire.fastarray_header(self.header([], -1))

    def test_counts_that_cannot_fit_the_window_are_refused_before_reading(self):
        with self.assertRaisesRegex(wire.WireError, "count_bounds"):
            wire.fastarray_header(self.header([], 2, tail_bits=79))
        self.assertEqual(wire.fastarray_header(self.header([], 2, tail_bits=80))[3], 2)


class ParseArrayTests(unittest.TestCase):
    def test_elements_and_leaves_come_back_in_wire_order(self):
        raw, count = array([(0, [(1, 8, b"\x2a"), (4, 3, b"\x05")]), (2, [(0, 16, b"\x34\x12")])])
        capacity, elements, leaves = wire.parse_array(raw, count)
        self.assertEqual((capacity, elements), (3, 2))
        self.assertEqual(leaves, [(0, 1, 8, b"\x2a"), (0, 4, 3, b"\x05"), (2, 0, 16, b"\x34\x12")])

    def test_an_empty_array_has_capacity_zero_and_no_leaves(self):
        raw, count = array([])
        self.assertEqual(wire.parse_array(raw, count), (0, 0, []))

    def test_allowed_handles_gate_the_nested_fields(self):
        raw, count = array([(0, [(3, 8, b"\x01")])])
        self.assertEqual(wire.parse_array(raw, count, allowed={3})[2], [(0, 3, 8, b"\x01")])
        with self.assertRaisesRegex(wire.InputError, "unexpected nested handle 3"):
            wire.parse_array(raw, count, allowed={4})

    def test_a_window_that_disagrees_with_its_bit_count_is_refused(self):
        raw, count = array([])
        for args in ((None, 8), (raw, 0), (raw, count + 8), (raw, str(count)), (1, 8),
                     (bytearray(raw), count), (memoryview(raw), count), ("x", 8)):
            with self.subTest(args=args), self.assertRaisesRegex(wire.InputError, "invalid raw array window"):
                wire.parse_array(*args)

    def test_residual_root_bits_are_refused(self):
        writer = BitWriter().packed(1).packed(0).write(1, 3)
        with self.assertRaisesRegex(wire.InputError, "residual root bits"):
            wire.parse_array(*writer.to_bytes())

    def test_capacity_and_index_bounds(self):
        raw = BitWriter().packed(wire.MAX_ELEMENTS + 1).packed(0).to_bytes()
        with self.assertRaisesRegex(wire.InputError, "capacity exceeds limit"):
            wire.parse_array(*raw)
        beyond = BitWriter().packed(1).packed(2).packed(0).packed(0).to_bytes()
        with self.assertRaisesRegex(wire.InputError, "duplicate or exceeds bound"):
            wire.parse_array(*beyond)
        twice = BitWriter().packed(2).packed(1).packed(0).packed(1).packed(0).packed(0).to_bytes()
        with self.assertRaisesRegex(wire.InputError, "duplicate or exceeds bound"):
            wire.parse_array(*twice)

    def test_a_repeated_handle_is_refused(self):
        dup = BitWriter().packed(1).packed(1)
        for _ in range(2):
            dup.packed(1).packed(8).write(0, 8)
        with self.assertRaisesRegex(wire.InputError, "duplicate array handle 0"):
            wire.parse_array(*dup.packed(0).packed(0).to_bytes())
    def test_a_zero_width_leaf_preserves_presence_and_the_next_field(self):
        zero = BitWriter().packed(1).packed(1).packed(1).packed(0)
        with self.assertRaises(wire.WireError):
            wire.parse_array(*zero.to_bytes())  # still requires both terminators
        for canonical in (False, True):
            self.assertEqual(wire.parse_array(bytes([2, 2, 2, 0, 0, 0]), 48, canonical=canonical),
                             (1, 1, [(0, 0, 0, b"")]))
        together = zero.packed(2).packed(3).write(5, 3).packed(0).packed(0)
        self.assertEqual(wire.parse_array(*together.to_bytes(), allowed={0, 1}),
                         (1, 1, [(0, 0, 0, b""), (0, 1, 3, bytes([5]))]))
        with self.assertRaisesRegex(wire.InputError, "unexpected nested handle 0"):
            wire.parse_array(*together.to_bytes(), allowed={1})

    def test_only_a_single_zero_byte_can_be_an_optional_array_trailer(self):
        for extra in (0, 1, 2):
            writer = BitWriter().packed(0).packed(0)
            for _ in range(extra):
                writer.packed(0)
            if extra <= 1:
                self.assertEqual(wire.array_window(*writer.to_bytes()), ((0, 0, []), bool(extra)))
            else:
                with self.assertRaisesRegex(wire.InputError, "residual root bits"):
                    wire.array_window(*writer.to_bytes())
            if extra:
                with self.assertRaisesRegex(wire.InputError, "residual root bits"):
                    wire.parse_array(*writer.to_bytes())

    def test_a_truncated_leaf_is_a_wire_error(self):
        short = BitWriter().packed(1).packed(1).packed(1).packed(16).write(0, 8)
        with self.assertRaises(wire.WireError):
            wire.parse_array(*short.to_bytes())

    def test_too_many_fields_in_one_element_are_refused(self):
        writer = BitWriter().packed(1).packed(1)
        for handle in range(wire.MAX_FIELDS + 1):
            writer.packed(handle + 1).packed(1).write(1, 1)
        with self.assertRaisesRegex(wire.InputError, "field count exceeds limit"):
            wire.parse_array(*writer.packed(0).packed(0).to_bytes())


class LeafDecoderTests(unittest.TestCase):
    def test_fstring_keeps_the_following_bits_aligned_for_both_text_widths(self):
        for length, payload, text in ((0, b"", ""), (3, b"hi\0", "hi"),
                                      (-2, "x\0".encode("utf-16-le"), "x")):
            body = struct.pack("<i", length) + payload
            width = len(body) * 8 + 6
            data = 5 | int.from_bytes(body, "little") << 3 | 6 << (width - 3)
            bits = wire.ExactBits(data.to_bytes((width + 7) // 8, "little"), width)
            self.assertEqual((bits.read(3), bits.fstring(), bits.read(3)), (5, text, 6))
            bits.finish()
        for length in (-2**31, 2**31 - 1):
            bits = wire.Bits(struct.pack("<i", length), 32)
            with self.assertRaisesRegex(wire.WireError, "truncated"):
                bits.fstring()

    def test_signed_effect_ids_need_the_entire_64_bit_window(self):
        for ident in (-(1 << 63), -1, 0, 1, (1 << 63) - 1):
            row = dict(value_i64=ident, value_bool=None, value_str=None, value_f64=None,
                       raw_bits=struct.pack("<q", ident), bit_count=64)
            self.assertEqual(wire.optional_scalar(row, "i64"), (ident, False))
            self.assertEqual(wire.optional_scalar(dict(row, value_i64=None), "i64"), (ident, True))
            for edit in (dict(value_i64=ident + 1), dict(bit_count=63), dict(bit_count=64.),
                         dict(value_i64=True), dict(value_str=""), dict(raw_bits=None, value_i64=1 << 63)):
                with self.subTest(ident=ident, edit=edit), self.assertRaises(wire.InputError):
                    wire.optional_scalar(dict(row, **edit), "i64")

    def test_cached_reference_never_licenses_an_equal_value_of_a_different_type(self):
        for guid in (0, 1, 128, 0xffffffff):
            data = packed(guid)
            source = dict(value_i64=guid, value_bool=None, value_str=None, value_f64=None,
                          raw_bits=data, bit_count=len(data) * 8)
            self.assertEqual(wire.optional_scalar(source, "ref"), (guid, False))
            self.assertEqual(wire.optional_scalar(dict(source, value_i64=None), "ref"), (guid, True))
            for edit in (dict(value_i64=float(guid)), dict(value_i64=bool(guid)),
                         dict(bit_count=float(len(data) * 8)), dict(value_bool=False),
                         dict(value_str=""), dict(value_f64=0.)):
                with self.subTest(guid=guid, edit=edit), self.assertRaises(wire.InputError):
                    wire.optional_scalar(dict(source, **edit), "ref")

    def test_all_field_coordinates_are_unsigned_and_only_object_can_be_missing(self):
        valid = dict(time_ms=0, actor_net_guid=1, object_net_guid=None, packet_id=0xffffffff)
        wire.require_field_keys(11, valid)
        for key in valid:
            for value in (None, -1, 1 << 32, True, 0.):
                if key != "object_net_guid" or value is not None:
                    with self.subTest(key=key, value=value), self.assertRaisesRegex(
                            wire.InputError, f"fields row 11 has invalid {key}"):
                        wire.require_field_keys(11, dict(valid, **{key: value}))

    def test_the_actor_guid_cannot_identify_its_own_subobject(self):
        for guid in (1, 20, 0xffffffff):
            row = dict(time_ms=1, packet_id=0, channel_index=3, group_path="/G",
                       actor_net_guid=guid, object_net_guid=guid, handle=1, compatible_checksum=None)
            with self.subTest(guid=guid):
                self.assertFalse(wire.same_coordinates(row, row))
            with self.subTest(guid=guid, keys=True), self.assertRaisesRegex(wire.InputError, "object_net_guid"):
                wire.require_field_keys(2, row)
            for other in (None, 0, guid - 1):
                valid = dict(row, object_net_guid=other)
                wire.require_field_keys(2, valid)
                self.assertTrue(wire.same_coordinates(valid, valid))

    def test_required_and_optional_vectors_preserve_zero_sign_and_failure_reasons(self):
        raw = struct.pack("<3d", -0., 2., 3.)
        point = wire.require_vector_double(raw, 192, "width", "value")
        self.assertEqual(struct.pack("<3d", *point), raw)
        self.assertEqual(wire.vector_double(None, raw, 192), (point, "raw"))
        self.assertEqual(wire.vector_double("(0,2,3)", raw, 192), (None, "disagree"))
        self.assertEqual(wire.vector_double("(-0,2,3)", None, None), (point, "typed"))
        for data, width in ((raw, 191), (raw, 192.), (raw[:-1], 192), (None, 192)):
            with self.subTest(width=width, data=data), self.assertRaisesRegex(wire.WireError, "^width$"):
                wire.require_vector_double(data, width, "width", "value")
        for x in (float("nan"), float("inf"), float("-inf")):
            data = struct.pack("<3d", 1., x, 0.)
            self.assertEqual(wire.vector_double(None, data, 192), (None, "nonfinite"))
            with self.assertRaisesRegex(wire.WireError, "^value$"):
                wire.require_vector_double(data, 192, "width", "value")

    def test_exact_ref_does_not_accept_a_nonminimal_guid(self):
        for raw in (b"\x01\x00", b"\x03\x01\x00"):
            with self.subTest(raw=raw), self.assertRaises(wire.InputError):
                wire.exact_ref(raw, len(raw) * 8)

    def test_exact_ref_must_fill_its_leaf(self):
        raw = packed(300)
        self.assertEqual(wire.exact_ref(raw, len(raw) * 8), 300)
        with self.assertRaisesRegex(wire.InputError, "did not consume"):
            wire.exact_ref(raw + b"\x00", (len(raw) + 1) * 8)

    def weapon(self, text, *, utf16=False, lead=1, terminate=True):
        encoded = text.encode("utf-16-le" if utf16 else "utf-8") + (
            (b"\0\0" if utf16 else b"\0") if terminate else b"")
        units = len(encoded) // (2 if utf16 else 1)
        length = -units if utf16 else units
        writer = BitWriter().write(lead, 1).write(length & 0xFFFFFFFF, 32)
        for byte in encoded:
            writer.write(byte, 8)
        raw, count = writer.to_bytes()
        return raw, count

    def test_weapon_theme_decodes_both_encodings(self):
        self.assertEqual(wire.weapon_theme(*self.weapon("Prime")), "Prime")
        self.assertEqual(wire.weapon_theme(*self.weapon("Prime", utf16=True)), "Prime")
        self.assertEqual(wire.weapon_theme(*self.weapon("\uac00\ub098", utf16=True)), "\uac00\ub098")
        self.assertEqual(wire.weapon_theme(*self.weapon("")), "")

    def test_weapon_theme_reports_bad_unicode_as_an_input_error(self):
        # Invalid UTF-8 lead byte and an unpaired high surrogate.
        for length, payload in ((2, b"\xff\0"), (-2, b"\0\xd8\0\0")):
            window = BitWriter().write(1, 1).write(length & 0xFFFFFFFF, 32).raw(payload, 8 * len(payload))
            with self.subTest(length=length), self.assertRaisesRegex(wire.InputError, "WeaponTheme encoding"):
                wire.weapon_theme(*window.to_bytes())

    def test_weapon_theme_rejects_each_framing_difference(self):
        cases = {
            "leading bit": self.weapon("Prime", lead=0),
            "unterminated utf-8": self.weapon("Prime", terminate=False),
            "unterminated utf-16": self.weapon("Prime", utf16=True, terminate=False),
        }
        for name, (raw, count) in cases.items():
            with self.subTest(name=name), self.assertRaises(wire.InputError):
                wire.weapon_theme(raw, count)
        raw, count = self.weapon("Prime")
        with self.assertRaisesRegex(wire.InputError, "length/framing"):
            wire.weapon_theme(raw + b"\x00", count + 8)
        with self.assertRaisesRegex(wire.InputError, "framing differs"):
            wire.weapon_theme(b"\x01\x00\x00\x00", 32)


class ParquetHelperTests(TempDirTestCase):
    def test_missing_optional_projection_is_null_for_the_mask_and_the_tuple(self):
        path = self.tmp() / "legacy.parquet"
        pq.write_table(pa.table({"x": [3, 1, 4], "present": [2, 0, None]}), path)
        columns = ["x", "absent", "present"]
        mask = lambda batch: wire.pc.and_(batch["absent"].is_null(), wire.pc.greater(batch["x"], 1))
        kwargs = dict(fill_missing=("absent", "present"), require_columns=["x"], batch_size=1)
        result = list(wire.iter_selected(path, columns, mask, as_tuple=True, **kwargs))
        self.assertEqual(result, [(0, (3, None, 2)), (2, (4, None, None))])
        with self.assertRaisesRegex(KeyError, "missing"):
            list(wire.iter_selected(path, columns, mask, fill_missing=("present",), require_columns=True))

    def test_main_and_checkpoint_field_projections_preserve_tuple_positions(self):
        path = self.tmp() / "fields.parquet"
        row = field_row(time_ms=17, packet_id=8, channel_index=4, actor_net_guid=26,
                        object_net_guid=28, group_path="group", handle=7, field_name="test",
                        compatible_checksum=42, bit_count=8, raw_bits=b"\x03", value_i64=3)
        for schema, scope, columns in (
                (FIELD_SCHEMA, {}, wire.FIELDS),
                (CHECKPOINT_FIELD_SCHEMA, {"checkpoint_index": 0, "checkpoint_id": "first"}, wire.CP_FIELDS)):
            expected = {**scope, **row}
            table = pa.Table.from_pylist([expected], schema=schema)
            pq.write_table(table.select(schema.names[::-1]), path)
            rows = wire.iter_selected(path, columns, lambda b: b.column("handle").is_valid(), as_tuple=True)
            self.assertEqual(list(rows), [(0, tuple(expected.values()))])
        self.assertEqual(wire.RAW_FIELDS + list(wire.VALUE_COLUMNS), FIELD_SCHEMA.names)

    def test_shared_filters_keep_overlap_nulls_and_original_ordinals(self):
        path = self.tmp() / "rows.parquet"
        table = pa.table({"a": [False, None, True, None, True, False],
                          "b": [False, False, None, True, True, False],
                          "name": pa.array(["z", "a", None, "b", "c", "c"]).dictionary_encode()})
        pq.write_table(table, path, row_group_size=3)
        second = wire.PendingRows(lambda batch: batch.column("b"))
        disabled = wire.PendingRows(None)
        named = wire.PendingRows(lambda batch: wire.text_mask(batch, "name", pa.compute.equal, "c"))
        tuples = wire.PendingTuples(
            lambda batch: wire.text_mask(batch, "name", pa.compute.equal, "c"), ["name", "a"],
            limit_bytes=1 << 20)
        with retained_parquet_readers() as readers:
            rows = list(wire.iter_selected(path, table.column_names, lambda batch: batch.column("a"),
                                           batch_size=2, collect=(second, disabled, named, tuples)))
            self.assertEqual(len(readers), 1)
            self.assertTrue(readers[0].closed)
        other, labels = list(second), list(named)
        self.assertEqual([[(i, r["name"]) for i, r in group] for group in (rows, other, labels)],
                         [[(2, None), (4, "c")], [(3, "b"), (4, "c")], [(4, "c"), (5, "c")]])
        self.assertIs(rows[-1][1], other[-1][1])
        self.assertIs(rows[-1][1], labels[0][1])
        self.assertEqual(list(tuples), [(4, ("c", True)), (5, ("c", False))])
        self.assertEqual(list(disabled), [])
        self.assertEqual(list(second), [])

    def test_pending_tuples_projects_ordered_rows_across_batches_nulls_and_unlinked_file(self):
        path = self.tmp() / "tuples.parquet"
        pq.write_table(pa.table({
            "i": [0, 1, 2, 3, 4, 5, 6],
            # A large unselected dictionary entry must not force a rescan.
            "v": pa.array(["a", "b" * 8192, None, "c", None, "d", "e"]).dictionary_encode(),
            "flag": [True, None, False, True, True, None, True],
            "extra": list("ABCDEFG"),
        }), path, row_group_size=4)
        pending = wire.PendingTuples(lambda batch: batch.column("flag"), ["v", "i"],
                                     limit_bytes=512)
        with retained_parquet_readers() as readers:
            rows = list(wire.iter_selected(path, ["extra", "i", "flag", "v"],
                                           lambda batch: wire.pc.equal(batch["i"], -1),
                                           batch_size=4, collect=[pending]))
            self.assertTrue(readers and all(reader.closed for reader in readers))
        path.unlink()
        self.assertEqual(rows, [])
        self.assertFalse(pending.overflow)
        rows = iter(pending)
        self.assertEqual(next(rows), (0, ("a", 0)))
        rows.close()
        self.assertEqual(list(pending), [(3, ("c", 3)), (4, (None, 4)), (6, ("e", 6))])
        self.assertEqual(list(pending), [])

    def test_presence_keeps_false_zero_and_empty_strings_across_pending_and_fallback(self):
        path = self.tmp() / "rows.parquet"
        pq.write_table(pa.table({"keep": [True, False, True, True, True],
                                 "n": [None, None, 0., None, None],
                                 "b": [False, True, None, None, None],
                                 "s": pa.array([None, None, None, "", None]).dictionary_encode()}),
                       path, row_group_size=3)
        mask = lambda batch: batch["keep"]
        check = ("extra", ("missing", "s", "n", "b"))
        expected = [(0, True), (2, True), (3, True), (4, False)]
        rows = wire.iter_selected(path, ["keep"], mask, presence=check, as_tuple=True)
        self.assertEqual(list(rows), [(i, (True, flag)) for i, flag in expected])
        for budget in (512, 0):
            with self.subTest(budget=budget):
                pending = wire.PendingTuples(mask, ["keep"], limit_bytes=budget, presence=check)
                rows = wire.iter_selected(path, ["keep"], mask, collect=[pending], batch_size=2)
                self.assertEqual(list(rows), [(i, {"keep": True}) for i, _ in expected])
                self.assertEqual(pending.overflow, budget == 0)
                self.assertEqual(list(pending.dict_rows(path)),
                                 [(i, {"keep": True, "extra": flag}) for i, flag in expected])

    def test_presence_omits_missing_dict_keys_and_needs_no_schema_prescan(self):
        path = self.tmp() / "rows.parquet"
        pq.write_table(pa.table({"keep": [True]}), path)
        mask = lambda batch: batch["keep"]
        check = ("extra", ("absent",))
        columns = ["keep", "legacy"]
        pending = wire.PendingTuples(mask, columns, limit_bytes=512, presence=check)
        expected = [(0, {"keep": True, "extra": False})]
        with retained_parquet_readers() as readers:
            primary = wire.iter_selected(path, ["keep"], mask, collect=[pending])
            self.assertEqual(list(primary), [(0, {"keep": True})])
            self.assertEqual(len(readers), 1)
            self.assertEqual(list(pending.dict_rows(path)), expected)
            self.assertEqual(len(readers), 2)
            self.assertTrue(all(reader.closed for reader in readers))
        with self.assertRaises(KeyError):
            list(wire.iter_selected(path, columns, mask, as_tuple=True, presence=check))

    def test_tuple_presence_and_deferred_wider_projection_share_a_full_scan(self):
        path = self.tmp() / "rows.parquet"
        pq.write_table(pa.table({"keep": [True, False, True, True, False],
                                 "value": [None, 2, 0, None, None],
                                 "extra": [1, 2, 3, 4, 5]}), path, row_group_size=2)
        primary = lambda b: b["keep"]
        secondary = lambda b: wire.pc.greater(b["extra"], 2)
        for cap in (1, 4096):
            pending = wire.PendingTuples(secondary, ["extra", "value"], limit_bytes=cap)
            with retained_parquet_readers() as readers:
                rows = wire.iter_selected(path, ["keep"], primary, as_tuple=True, collect=(pending,),
                                          presence=("other", ("missing", "value")), batch_size=2)
                self.assertEqual(list(rows), [(0, (True, False)), (2, (True, True)), (3, (True, False))])
                self.assertEqual(list(pending.dict_rows(path)), [
                    (2, dict(extra=3, value=0)), (3, dict(extra=4, value=None)), (4, dict(extra=5, value=None))])
                self.assertEqual(len(readers), 2 if cap == 1 else 1)
                self.assertTrue(all(reader.closed for reader in readers))

    def test_empty_primary_uses_no_tuple_values_and_keeps_the_secondary_projection(self):
        path = self.tmp() / "rows.parquet"
        pq.write_table(pa.table({"keep": [False], "value": [3]}), path)

        def select(collector, **opts):
            return list(wire.iter_selected(path, ["keep", "absent"], lambda b: b["keep"],
                                            collect=(collector,), **opts))

        for opts in ({"as_tuple": True}, {"presence": ("flag", ("value",))},
                     {"as_tuple": True, "presence": ("flag", ("value",))}):
            with self.subTest(opts=opts):
                pending = wire.PendingTuples(lambda b: wire.pc.is_valid(b["value"]),
                                             ["value"], limit_bytes=128)
                self.assertEqual(select(pending, **opts), [])
                self.assertEqual(list(pending), [(0, (3,))])
                with self.assertRaisesRegex(ValueError, "PendingTuples"):
                    select(wire.PendingRows(lambda b: b["keep"]), **opts)

    def test_partial_primary_read_closes_the_file_and_retains_only_inspected_batches(self):
        path = self.tmp() / "rows.parquet"
        pq.write_table(pa.table({"n": range(5)}), path)
        keep = lambda b: wire.pc.is_valid(b["n"])
        pending = wire.PendingTuples(keep, ["n"], limit_bytes=256)
        with retained_parquet_readers() as readers:
            rows = wire.iter_selected(path, ["n"], keep, as_tuple=True, collect=(pending,), batch_size=2)
            self.assertEqual(next(rows), (0, (0,)))
            rows.close()
            self.assertTrue(readers[0].closed)
        self.assertEqual(list(pending), [(0, (0,)), (1, (1,))])

    def test_pending_dicts_replay_only_incomplete_selections(self):
        path = self.tmp() / "rows.parquet"
        pq.write_table(pa.table({"keep": [False, True], "value": ["x", "y"]}), path)
        mask = lambda batch: batch["keep"]
        columns = ["value", "keep"]
        good, full, legacy = (wire.PendingTuples(mask, names, limit_bytes=limit) for names, limit in (
            (columns, 1024), (columns, 1), ([*columns, "optional"], 1024)))
        primary = wire.iter_selected(path, ["keep"], mask, require_columns=True,
                                     collect=(good, full, legacy))
        self.assertEqual(list(primary), [(1, {"keep": True})])
        with retained_parquet_readers() as readers:
            for pending, count in ((good, 0), (full, 1), (legacy, 2)):
                self.assertEqual(list(pending.dict_rows(path)), [(1, {"value": "y", "keep": True})])
                self.assertEqual(len(readers), count)
                self.assertTrue(all(reader.closed for reader in readers))

    def test_pending_tuples_defers_secondary_errors_and_keeps_primary_first(self):
        path = self.tmp() / "errors.parquet"
        pq.write_table(pa.table({"a": [True, False, True], "v": ["x", "y", "z"]}), path)
        primary = lambda batch: batch.column("a")
        missing_mask = wire.PendingTuples(lambda batch: batch.column("absent"), ["v"],
                                          limit_bytes=1 << 20)
        rows = list(wire.iter_selected(path, ["a", "v"], primary, batch_size=1, collect=[missing_mask]))
        self.assertEqual([(i, r["a"], r["v"]) for i, r in rows], [(0, True, "x"), (2, True, "z")])
        with self.assertRaisesRegex(KeyError, "absent"):
            list(missing_mask)
        missing_column = wire.PendingTuples(lambda batch: batch.column("a"), ["v", "missing"],
                                            limit_bytes=1 << 20)
        rows = list(wire.iter_selected(path, ["a", "v", "missing"], primary,
                                       batch_size=1, collect=[missing_column]))
        self.assertEqual([i for i, _ in rows], [0, 2])
        with self.assertRaisesRegex(KeyError, "missing"):
            next(iter(missing_column))
        deferred = wire.PendingTuples(lambda batch: batch.column("secondary_absent"), ["v"],
                                      limit_bytes=1 << 20)
        with self.assertRaisesRegex(KeyError, "primary_absent"):
            list(wire.iter_selected(path, ["a", "v"], lambda batch: batch.column("primary_absent"),
                                    collect=[deferred]))
        with self.assertRaisesRegex(ValueError, "one boolean per input row"):
            list(wire.iter_selected(path, ["a", "v"], lambda batch: pa.array([True]),
                                    collect=[wire.PendingTuples(lambda batch: batch.column("absent"), ["v"],
                                                                limit_bytes=1 << 20)]))

    def test_pending_tuples_overflow_flag_and_bounded_fallback(self):
        path = self.tmp() / "bounded.parquet"
        table = pa.table({"i": list(range(6)), "v": pa.array(list("abcdef")).dictionary_encode()})
        pq.write_table(table, path, row_group_size=2)
        mask = lambda batch: wire.pc.equal(wire.pc.bit_wise_and(batch["i"], 1), 1)
        expected = [(1, ("b", 1)), (3, ("d", 3)), (5, ("f", 5))]
        for limit, overflows in ((1 << 20, False), (0, True), (1, True)):
            with self.subTest(limit=limit):
                pending = wire.PendingTuples(mask, ["v", "i"], limit_bytes=limit)
                rows = list(wire.iter_selected(path, ["i", "v"], mask, batch_size=2, collect=[pending]))
                self.assertEqual([(i, r["v"]) for i, r in rows], [(1, "b"), (3, "d"), (5, "f")])
                self.assertEqual(pending.overflow, overflows)
                if overflows:
                    with self.assertRaises(RuntimeError):
                        list(pending)
                    self.assertEqual(list(wire.iter_selected(path, ["v", "i"], mask, as_tuple=True)),
                                     expected)
                else:
                    self.assertEqual(list(pending), expected)

    def test_secondary_filter_errors_are_raised_when_drained(self):
        path = self.tmp() / "rows.parquet"
        pq.write_table(pa.table({"a": [True, False, True]}), path)
        primary = lambda batch: batch.column("a")
        missing = wire.PendingRows(lambda batch: batch.column("absent"))
        rows = list(wire.iter_selected(path, ["a"], primary, batch_size=1, collect=(missing,)))
        self.assertEqual([i for i, _ in rows], [0, 2])
        with self.assertRaisesRegex(KeyError, "absent"):
            list(missing)
        for malformed in (pa.scalar(True), pa.array([False]), pa.array([1, 2, 3])):
            with self.assertRaisesRegex(ValueError, "one boolean per input row"):
                bad = wire.PendingRows(lambda batch: malformed)
                list(wire.iter_selected(path, ["a"], primary, collect=(bad,)))
        with self.assertRaisesRegex(ValueError, "full scan"):
            list(wire.iter_selected(path, ["a"], primary, collect=(missing,), probe_columns=["a"]))

    def test_sparse_labels_probe_without_renumbering_or_losing_projection(self):
        path = self.tmp() / "rows.parquet"
        table = pa.table({"label": pa.array(["skip", "skip", "x", None, "y", "x"]).dictionary_encode(),
                          "event": ["open", "open", "open", "open", "open", "close"],
                          "value": [0, 1, 2, 3, 4, 5], "other": [True] * 6})
        pq.write_table(table, path, row_group_size=2)
        matches = wire.iter_text_matches(path, ["value", "label"], event="open", label=("x", "y"))
        self.assertEqual(list(matches), [
            (2, {"value": 2, "label": "x", "event": "open"}),
            (4, {"value": 4, "label": "y", "event": "open"})])
        self.assertEqual(list(wire.iter_text_matches(path, [], label=[])), [])
        rows = list(wire.iter_text_matches(path, ["value"], optional=("other", "absent"), label="y"))
        self.assertEqual(rows, [(4, {"value": 4, "other": True, "label": "y"})])
        with self.assertRaisesRegex(KeyError, "missing"):
            list(wire.iter_text_matches(path, ["missing"], optional=("other",), event="never"))
        with self.assertRaisesRegex(ValueError, "string"):
            list(wire.iter_text_matches(path, ["label"], value="2"))
        with self.assertRaisesRegex(KeyError, "missing"):
            list(wire.iter_text_matches(path, ["missing"], event="never"))
        with self.assertRaisesRegex(ValueError, "text filter"):
            list(wire.iter_text_matches(path, ["value"]))

    def export(self):
        root = self.tmp()
        pq.write_table(pa.table({"net_guid": pa.array([1, 2, 3], pa.uint32()),
                                 "path": ["/a", "/b", "/c"], "outer": [0, 1, 1]}),
                       root / "net_guids.parquet")
        return root

    def test_load_net_guids_maps_one_column_to_its_value_and_several_to_tuples(self):
        root = self.export()
        self.assertEqual(wire.load_net_guids(root, "path"), {1: "/a", 2: "/b", 3: "/c"})
        self.assertEqual(wire.load_net_guids(root, "path", "outer"),
                         {1: ("/a", 0), 2: ("/b", 1), 3: ("/c", 1)})

    def test_read_net_guids_keeps_every_physical_row_in_file_order(self):
        root = self.tmp()
        pq.write_table(pa.table({"net_guid": pa.array([7, 7, 3], pa.uint32()),
                                 "path": ["/a", "/b", "/c"], "outer": [0, 1, 2]}),
                       root / "net_guids.parquet")
        guids, (paths, outer) = wire.read_net_guids(root, "path", "outer")
        self.assertEqual((guids, paths, outer), ([7, 7, 3], ["/a", "/b", "/c"], [0, 1, 2]))
        self.assertEqual(wire.read_net_guids(root), ([7, 7, 3], []))

    def test_a_repeated_net_guid_raises_instead_of_keeping_one(self):
        root = self.tmp()
        pq.write_table(pa.table({"net_guid": pa.array([1, 1], pa.uint32()), "path": ["/a", "/b"]}),
                       root / "net_guids.parquet")
        with self.assertRaisesRegex(wire.InputError, "repeats a NetGUID"):
            wire.load_net_guids(root, "path")

    def test_registry_keys_cannot_be_coerced_to_integers(self):
        root = self.tmp()
        path = root / "net_guids.parquet"
        for name in ("net_guid", "outer_net_guid"):
            for value in (True, "1", 1.0, -1, 2**32, None):
                with self.subTest(name=name, value=value):
                    data = {"net_guid": [1], "outer_net_guid": [None]}
                    data[name] = [value]
                    pq.write_table(pa.table(data), path)
                    if name == "outer_net_guid" and value is None:
                        self.assertEqual(wire.load_net_guids(root, name), {1: None})
                    else:
                        with self.assertRaisesRegex(ValueError, name):
                            wire.read_net_guids(root, "outer_net_guid")

    def test_registry_accepts_alternate_integer_widths_without_losing_nulls(self):
        root = self.tmp()
        table = pa.table({"net_guid": pa.array([1, 2**32 - 1], pa.uint64()),
                          "outer_net_guid": pa.array([None, 0], pa.int16())})
        for size in (0, 2):
            with self.subTest(size=size):
                pq.write_table(table.slice(0, size), root / "net_guids.parquet")
                self.assertEqual(wire.read_net_guids(root, "outer_net_guid"),
                                 ([1, 2**32 - 1][:size], [[None, 0][:size]]))

    def test_registry_paths_must_be_text_only_when_requested(self):
        root = self.tmp()
        for paths in (pa.nulls(2), pa.array(["/a", None], pa.large_string()).dictionary_encode(),
                      pa.array([1, None]), pa.array([None, None], pa.int32())):
            with self.subTest(kind=paths.type):
                pq.write_table(pa.table({"net_guid": [1, 2], "path": paths}), root / "net_guids.parquet")
                self.assertEqual(wire.read_net_guids(root), ([1, 2], []))
                if pa.types.is_integer(paths.type):
                    with self.assertRaisesRegex(ValueError, "path"):
                        wire.read_net_guids(root, "path")
                else:
                    self.assertEqual(wire.read_net_guids(root, "path"), ([1, 2], [paths.to_pylist()]))

    def test_read_parquet_closes_its_input_before_returning(self):
        root = self.export()
        with retained_parquet_readers() as readers:
            table = wire.read_parquet(root / "net_guids.parquet", columns=["net_guid"])
            self.assertTrue(readers)
            self.assertTrue(all(reader.closed for reader in readers))
        self.assertEqual(table.column("net_guid").to_pylist(), [1, 2, 3])
        # The file is free to be replaced at once (the Windows failure this prevents).
        (root / "net_guids.parquet").unlink()

    def test_iter_selected_yields_physical_ordinals_across_batches(self):
        root = self.tmp()
        values = list(range(70000))
        pq.write_table(pa.table({"v": pa.array(values, pa.int64())}), root / "t.parquet",
                       row_group_size=65536)
        rows = list(wire.iter_selected(
            root / "t.parquet", ["v"],
            lambda batch: wire.pc.equal(wire.pc.bit_wise_and(batch.column("v"), 32767), 5)))
        self.assertEqual([ordinal for ordinal, _ in rows], [5, 32773, 65541])
        self.assertEqual([row["v"] for _, row in rows], [5, 32773, 65541])
        # A null mask is not a match.
        none = list(wire.iter_selected(root / "t.parquet", ["v"],
                                       lambda batch: wire.pa.nulls(batch.num_rows, wire.pa.bool_())))
        self.assertEqual(none, [])

    def test_tuple_projection_keeps_order_and_nulls_across_skipped_groups(self):
        path = self.tmp() / "ordered.parquet"
        pq.write_table(pa.table({"i": [0, 1, 2, 3, 4],
                                "v": pa.array(["a", "b", "c", None, "a"]).dictionary_encode()}),
                       path, row_group_size=2)
        mask = lambda b: wire.pc.greater(b["i"], 1)
        options = dict(probe_columns=["i"], batch_size=1, as_tuple=True)
        rows = list(wire.iter_selected(path, ["v", "i"], mask, **options))
        self.assertEqual(rows, [(2, ("c", 2)), (3, (None, 3)), (4, ("a", 4))])
        with self.assertRaises(KeyError):
            list(wire.iter_selected(path, ["v", "missing", "i"], mask, **options))

    def test_iter_selected_probe_columns_keeps_ordinals_and_skips_unmatched_groups(self):
        path = self.window_file(self.tmp())
        mask = lambda b: wire.pc.and_(wire.pc.greater_equal(b["t"], 22), wire.pc.less(b["t"], 31))
        expected = list(wire.iter_selected(path, ["t", "v"], mask))
        calls = []
        original = pq.ParquetFile.iter_batches
        previous = None

        def spy(self_, *args, **kwargs):
            nonlocal previous
            if previous is not None:
                self.assertIsNone(previous(), "previous scan still holds a batch")
            calls.append((tuple(kwargs.get("columns") or ()),
                          tuple(kwargs.get("row_groups") or ())))
            for batch in original(self_, *args, **kwargs):
                previous = weakref.ref(batch)
                yield batch

        with unittest.mock.patch.object(pq.ParquetFile, "iter_batches", spy):
            got = list(wire.iter_selected(path, ["t", "v"], mask, probe_columns=["t"]))
        self.assertEqual(got, expected)
        full_groups = {g for cols, groups in calls if cols == ("t", "v") for g in groups}
        self.assertEqual(full_groups, {2, 3})

    def window_file(self, root, *, statistics=True):
        # Ten rows per row group, time ascending: groups cover [0,9], [10,19], ...
        pq.write_table(pa.table({"t": pa.array(range(50), pa.int64()), "v": pa.array(range(50), pa.int64())}),
                       root / "w.parquet", row_group_size=10, write_statistics=statistics)
        return root / "w.parquet"

    def test_probe_columns_are_required_even_when_no_row_group_is_read(self):
        root = self.tmp()
        empty = root / "empty.parquet"
        pq.write_table(pa.table({"t": pa.array([], pa.int64())}), empty)
        path = self.window_file(root)
        mask = lambda b: wire.pc.equal(b["t"], 0)
        cases = ((empty, ["t"], {}), (empty, None, {"require_columns": True}),
                 (path, ["t"], {"window": ("t", 100, 200)}))
        for source, columns, options in cases:
            with self.subTest(source=source.name, options=options), \
                    self.assertRaisesRegex(KeyError, "absent"):
                list(wire.iter_selected(source, columns, mask,
                                        probe_columns=["t", "absent"], **options))
        self.assertEqual(list(wire.iter_selected(path, ["t", "absent"], mask)),
                         [(0, {"t": 0})])

    def test_iter_selected_window_skips_row_groups_but_keeps_ordinals(self):
        path = self.window_file(self.tmp())
        mask = lambda b: wire.pc.and_(wire.pc.greater_equal(b["t"], 22), wire.pc.less(b["t"], 31))
        expected = list(wire.iter_selected(path, ["t", "v"], mask))
        self.assertEqual([o for o, _ in expected], list(range(22, 31)))
        read = []
        original = pq.ParquetFile.iter_batches

        def spy(self_, *args, **kwargs):
            read.append(tuple(kwargs.get("row_groups") or ()))
            return original(self_, *args, **kwargs)

        with unittest.mock.patch.object(pq.ParquetFile, "iter_batches", spy):
            pruned = list(wire.iter_selected(path, ["t", "v"], mask, window=("t", 22, 31)))
        self.assertEqual(pruned, expected)
        # Only the groups that can hold [22, 31) were opened: [20,29] and [30,39].
        self.assertEqual(read, [(2,), (3,)])

    def test_iter_selected_window_bounds_are_half_open_and_optional(self):
        path = self.window_file(self.tmp())
        every = lambda b: wire.pc.greater_equal(b["t"], 0)
        for window, groups in ((("t", 10, 20), [(1,)]), (("t", 20, None), [(2,), (3,), (4,)]),
                               (("t", None, 10), [(0,)]), (("t", 50, None), []), (("t", None, 0), [])):
            read = []
            original = pq.ParquetFile.iter_batches

            def spy(self_, *args, _read=read, **kwargs):
                _read.append(tuple(kwargs.get("row_groups") or ()))
                return original(self_, *args, **kwargs)

            with self.subTest(window=window), unittest.mock.patch.object(pq.ParquetFile, "iter_batches", spy):
                list(wire.iter_selected(path, ["t"], every, window=window))
            self.assertEqual(read, groups)

    def test_window_uses_the_parquet_leaf_not_the_arrow_field_position(self):
        path = self.tmp() / "nested.parquet"
        table = pa.table({"extra": [{"t": 900, "other": 800}] * 4, "t": [1, 4, 15, 16]})
        pq.write_table(table, path, row_group_size=2)
        mask = lambda b: wire.pc.greater_equal(b["t"], 15)
        expected = [(2, {"t": 15}), (3, {"t": 16})]
        self.assertEqual(list(wire.iter_selected(path, ["t"], mask, window=("t", 15, 17))), expected)

    def test_window_column_must_be_unambiguous_before_statistics_prune(self):
        path = self.tmp() / "aliases.parquet"
        data = [pa.array([100]), pa.array([3]), pa.array([0])]
        pq.write_table(pa.Table.from_arrays(data, names=["t", "t", "v"]), path)
        mask = lambda b: wire.pc.equal(b["v"], 0)
        with self.assertRaisesRegex(KeyError, "ambiguous.*t"):
            list(wire.iter_selected(path, ["v"], mask, window=("t", 3, 4)))

    def test_iter_selected_window_never_prunes_without_statistics(self):
        path = self.window_file(self.tmp(), statistics=False)
        mask = lambda b: wire.pc.and_(wire.pc.greater_equal(b["t"], 22), wire.pc.less(b["t"], 31))
        rows = list(wire.iter_selected(path, ["t"], mask, window=("t", 22, 31)))
        self.assertEqual([o for o, _ in rows], list(range(22, 31)))

    def test_read_selected_returns_columns_of_selected_rows_in_order(self):
        path = self.window_file(self.tmp())
        mask = lambda b: wire.pc.equal(wire.pc.bit_wise_and(b["t"], 15), 3)
        for columns in (["t", "v"], ["t", "v", "t"]):
            with self.subTest(columns=columns):
                self.assertEqual(wire.read_selected(path, columns, mask),
                                 {"t": [3, 19, 35], "v": [3, 19, 35]})

    def test_empty_fields_cannot_hide_nontext_labels_from_readers_and_validators(self):
        from collections import Counter
        import check_connection_status as connections
        import check_unique_ids as check_ids
        import extract_active_effects as effects
        import extract_armor as armor
        import extract_damage_events as damage
        import extract_player_profiles as profiles
        import extract_unique_ids as identities
        import validate_ability_array_evidence as abilities

        root = self.tmp()
        path = root / "fields.parquet"
        build = "++Ares-Core+release-13.05"
        readers = {
            "connections": lambda: list(connections._rows(root, build, False)),
            "identities": lambda: check_ids._check_stream(path, False, {}, {}, build, {}),
            "tracks": lambda: effects.tracks(root),
            "armor": lambda: list(armor._source(root, False)),
            "damage": lambda: list(damage.invocations(root, Counter())),
            "profiles": lambda: profiles._scan(root, {}, wire.PendingRows(None), Counter()),
            "unique IDs": lambda: identities._process_table(path, "main", identities._Tally(Counter(), set(), False)),
            "ability arrays": lambda: list(abilities.relevant_rows(root, True)),
        }
        for column in ("group_path", "field_name"):
            table = pa.Table.from_pylist([], schema=FIELD_SCHEMA)
            wrong = table.set_column(FIELD_SCHEMA.get_field_index(column), column, pa.array([], pa.binary()))
            pq.write_table(wrong, path)
            for name, read in readers.items():
                with self.subTest(column=column, reader=name), self.assertRaisesRegex(wire.InputError, column):
                    read()

    def test_empty_actor_and_snapshot_registries_still_check_text_types(self):
        from cellular_stream import checkpoints
        from domain_lifetimes import actor_rows

        root = self.tmp()
        actors = root / "actors.parquet"
        for label in ("event", "class_path"):
            table = {k: pa.array([], pa.uint32()) for k in wire.ACTOR_COORDINATES}
            table.update(event=pa.array([], pa.string()), class_path=pa.array([], pa.string()))
            table[label] = pa.array([], pa.bool_())
            pq.write_table(pa.table(table), actors)
            with self.subTest(column=label), self.assertRaisesRegex(wire.InputError, label):
                list(actor_rows(actors))
        pq.write_table(pa.table({"checkpoint_index": [], "path": pa.array([], pa.uint32()), "net_guid": []}),
                       root / "checkpoint_net_guids.parquet")
        with self.assertRaisesRegex(wire.InputError, "path"):
            checkpoints(root)


    def test_empty_selection_still_requires_projected_columns(self):
        path = self.window_file(self.tmp())
        mask = lambda batch: wire.pc.less(batch["t"], 0)
        self.assertEqual(wire.read_selected(path, ["t", "v"], mask), {"t": [], "v": []})
        with self.assertRaisesRegex(KeyError, "missing"):
            wire.read_selected(path, ["t", "missing"], mask)

    def test_selected_required_keys_cannot_hide_nulls_inside_an_integer_dictionary(self):
        values = pa.DictionaryArray.from_arrays(pa.array([1, 0]), pa.array([8, None], pa.uint32()))
        batch = pa.record_batch([values], names=["actor_net_guid"])
        wire.require_selected_keys(batch, pa.array([False, True]), ("actor_net_guid",))
        with self.assertRaisesRegex(ValueError, "actor_net_guid"):
            wire.require_selected_keys(batch, pa.array([True, False]), ("actor_net_guid",))

    def test_selected_coordinates_never_accept_an_actor_as_its_own_subobject(self):
        for kind in (pa.uint32(), pa.int64(), pa.uint64()):
            actor = pa.array([6, 4, 0, 2, 8], pa.uint32())
            obj = pa.array([6, None, 0, 4, 8], kind)
            for values in (obj, obj.dictionary_encode()):
                with self.subTest(kind=values.type):
                    batch = pa.record_batch([actor, values], names=["actor_net_guid", "object_net_guid"])
                    args = ("actor_net_guid",), ("object_net_guid",)
                    wire.require_selected_keys(batch, pa.array([False, True, True, True, None]), *args)
                    with self.assertRaisesRegex(ValueError, "object_net_guid"):
                        wire.require_selected_keys(batch, pa.array([False, True, True, True, True]), *args)

    def test_field_coordinates_are_validated_only_for_the_selected_rows(self):
        selected = pa.array([True, False, None])
        for dtype in (pa.uint32(), pa.int64(), pa.uint64()):
            foreign = -1 if dtype == pa.int64() else 0
            batch = pa.record_batch([pa.array([1, None, foreign], dtype),
                                     pa.array([None, foreign, 1], dtype)], names=["actor", "object"])
            wire.require_selected_keys(batch, selected, ("actor",), ("object",))
            with self.assertRaisesRegex(ValueError, "actor"):
                wire.require_selected_keys(batch, pa.array([False, True, False]), ("actor",))
            with self.assertRaisesRegex(ValueError, "object"):
                wire.require_selected_keys(batch, selected, ("object",))
        for value in (-1, 2**32, 1.0, True, "1"):
            batch = pa.record_batch([pa.array([value, None, None])], names=["actor"])
            with self.subTest(value=value):
                wire.require_selected_keys(batch, pa.array([False, True, False]), (), ("actor",))
                for args in ((("actor",), ()), ((), ("actor",))):
                    with self.assertRaisesRegex(ValueError, "actor"):
                        wire.require_selected_keys(batch, selected, *args)

    def test_selected_keys_are_checked_only_on_hits_and_keep_nullable_values(self):
        path = self.tmp() / "fields.parquet"
        pq.write_table(pa.table({"id": [2**32 - 1, -1, None, 0],
                                 "outer": [None, 0, 1, 2**32]}), path, row_group_size=2)

        def select(mask):
            return wire.read_selected(path, ["id", "outer"], mask,
                                      u32_keys=("id",), nullable_u32=("outer",))

        self.assertEqual(select(lambda b: wire.pc.is_null(b["outer"])),
                         {"id": [2**32 - 1], "outer": [None]})
        for i, key in enumerate(("id", "id", "outer")):
            with self.subTest(i=i), self.assertRaisesRegex(ValueError, key):
                select(lambda b: wire.pc.equal(b["outer"], [0, 1, 2**32][i]))

    def test_required_columns_must_be_unambiguous_even_without_rows(self):
        path = self.tmp() / "empty.parquet"
        empty = pa.array([], pa.int32())
        pq.write_table(pa.Table.from_arrays([empty] * 3, names=["t", "v", "v"]), path)
        mask = lambda batch: wire.pc.less(batch["t"], 0)
        self.assertEqual(wire.read_selected(path, ["t"], mask), {"t": []})
        with self.subTest("column lists"), self.assertRaisesRegex(KeyError, "v"):
            wire.read_selected(path, ["t", "v"], mask)
        with self.subTest("row iterator"), self.assertRaisesRegex(KeyError, "v"):
            list(wire.iter_selected(path, ["t", "v"], mask, require_columns=True))

    def test_a_full_event_table_cannot_omit_a_payload_column_on_empty_exports(self):
        root = self.tmp()
        columns = ["group", "word0", "word1", "payload_tag", "payload_size", "payload_name", "time1",
                   "payload_seconds"]
        pq.write_table(pa.table({k: [] for k in columns}), root / "events.parquet")
        with self.assertRaisesRegex(KeyError, "raw_payload"):
            list(wire.event_rows(root, all_columns=True))

    def test_empty_event_projection_still_needs_text_labels(self):
        root = self.tmp()
        names = ("group", "word0", "word1", "payload_tag", "payload_size", "payload_name", "time1",
                 "payload_seconds", "raw_payload")
        for key in ("group", "payload_name"):
            table = pa.table({name: pa.array([], pa.int32() if name == key else pa.null()) for name in names})
            pq.write_table(table, root / "events.parquet")
            with self.subTest(key=key), self.assertRaisesRegex(wire.InputError, key):
                list(wire.event_rows(root))

    def test_no_column_or_presence_flag_can_overwrite_a_selected_value(self):
        table = pa.table({"v": [12], "second": [99]})
        with self.subTest("selected rows"), self.assertRaisesRegex(KeyError, "ambiguous"):
            list(wire.rows_at(table.rename_columns(["v", "v"]), pa.array([0]), 0))
        path = self.tmp() / "flags.parquet"
        pq.write_table(table, path)
        use = lambda batch: wire.pc.is_valid(batch["v"])
        presence = ("v", ["second"])
        with self.subTest("primary"), self.assertRaisesRegex(ValueError, "presence"):
            list(wire.iter_selected(path, ["v"], use, presence=presence))
        with self.subTest("secondary"), self.assertRaisesRegex(ValueError, "presence"):
            wire.PendingTuples(use, ["v"], limit_bytes=512, presence=presence)

    @staticmethod
    def _ambiguous_inputs(path):
        for count in (0, 1):
            table = pa.Table.from_arrays([pa.array([value][:count], pa.uint32()) for value in (1, 10, 20)],
                                         names=["v", "actor", "actor"])
            pq.write_table(table, path)
            yield count

    def test_optional_projections_do_not_collapse_duplicate_input_names(self):
        path = self.tmp() / "ambiguous.parquet"
        for count in self._ambiguous_inputs(path):
            mask = lambda batch: wire.pc.equal(batch.column("v"), 1)
            for columns in (None, ["v", "actor"], ["v", "actor", "missing"]):
                with self.subTest(count=count, columns=columns), self.assertRaisesRegex(KeyError, "ambiguous.*actor"):
                    list(wire.iter_selected(path, columns, mask))
            self.assertEqual(list(wire.iter_selected(path, ["v", "missing"], mask)), [(0, {"v": 1})][:count])

    def test_primary_and_probe_filters_cannot_drop_the_end_of_a_batch(self):
        path = self.tmp() / "filter.parquet"
        pq.write_table(pa.table({"i": [1, 2, 3]}), path)
        for malformed in (pa.array([False]), pa.array([False] * 4), pa.array([1, 2, 3])):
            for probe in (None, ["i"]):
                with self.subTest(probe=probe, result=malformed), \
                        self.assertRaisesRegex(ValueError, "one boolean per input row"):
                    list(wire.iter_selected(path, ["i"], lambda _: malformed, probe_columns=probe))
        with self.assertRaisesRegex(ValueError, "one boolean per input row"):
            wire.read_selected(path, ["i"], lambda _: pa.array([False]))

    def test_full_table_reads_cannot_turn_duplicate_columns_into_one_value(self):
        path = self.tmp() / "duplicate.parquet"
        for count in self._ambiguous_inputs(path):
            self.assertEqual(wire.read_parquet(path, columns=["v"]).to_pydict(), {"v": [1][:count]})
            with retained_parquet_readers() as readers:
                for name, error in (("actor", KeyError), ("missing", KeyError), ("v", ValueError)):
                    with self.assertRaisesRegex(error, name), wire.projected_file(path, [name], text_columns=[name]):
                        self.fail("accepted invalid label")
                with wire.projected_file(path, ["v"]) as source:
                    self.assertEqual(source.metadata.num_rows, count)
                self.assertEqual(len(readers), 4)
                self.assertTrue(all(reader.closed for reader in readers))
            for columns in (None, ["v", "actor"], ["actor"]):
                with self.subTest(count=count, columns=columns), self.assertRaisesRegex(KeyError, "ambiguous.*actor"):
                    wire.read_parquet(path, columns=columns)

    def test_empty_projection_keeps_each_physical_row(self):
        table = pa.table({"x": [2, 4, 6]})
        positions = pa.array([2, 1, 2])
        for source in (table, table.to_batches()[0]):
            empty = source.select([])
            with self.subTest(source=type(source).__name__):
                self.assertEqual(list(wire.column_rows(empty)), [(), (), ()])
                self.assertEqual(list(wire.column_records(empty)), [{}, {}, {}])
                self.assertEqual(list(wire.rows_at(source, positions, 7, tuple_columns=[])),
                                 [(9, ()), (8, ()), (9, ())])
                rows = list(wire.rows_at(empty, positions, 7))
                self.assertEqual(rows, [(9, {}), (8, {}), (9, {})])
                self.assertIsNot(rows[0][1], rows[2][1])
                with self.assertRaises(IndexError):
                    list(wire.rows_at(empty, pa.array([3]), 0))

    def test_no_optional_columns_available_still_yields_physical_ordinals(self):
        path = self.tmp() / "empty.parquet"
        pq.write_table(pa.table({"x": [2, 4, 6]}), path, row_group_size=2)
        for keys, tuples in ((["missing"], False), ([], False), ([], True)):
            with self.subTest(keys=keys, tuples=tuples):
                rows = wire.iter_selected(path, keys, lambda b: pa.repeat(True, b.num_rows),
                                          as_tuple=tuples, batch_size=2)
                self.assertEqual(list(rows), [(i, () if tuples else {}) for i in range(3)])

    def test_record_labels_must_be_unambiguous_even_without_rows(self):
        table = pa.table({"a": [1], "b": [2]})
        for count in (0, 1):
            rows = table.slice(0, count)
            with self.subTest(count=count), self.assertRaisesRegex(KeyError, "ambiguous"):
                list(wire.column_records(rows, ["a", "a"]))
            with self.assertRaisesRegex(KeyError, "ambiguous"):
                list(wire.column_records(rows.rename_columns(["a", "a"])))
            with self.assertRaisesRegex(ValueError, "labels"):
                list(wire.column_records(rows, ["a"]))
            self.assertEqual(list(wire.column_records(rows, ["first", "second"])),
                             [{"first": 1, "second": 2}][:count])

    def test_read_parquet_does_not_use_threads_unless_asked(self):
        path = self.window_file(self.tmp())
        seen = []

        def spy(original):
            def tracked(*args, **kwargs):
                seen.append(kwargs.get("use_threads"))
                return original(*args, **kwargs)
            return tracked

        with unittest.mock.patch.object(pq, "read_table", spy(pq.read_table)), \
                unittest.mock.patch.object(pq.ParquetFile, "read", spy(pq.ParquetFile.read)):
            for options in ({}, {"filters": [("t", ">=", 4)]}):
                wire.read_parquet(path, **options)
                wire.read_parquet(path, use_threads=True, **options)
        self.assertEqual(seen, [False, True, False, True])

    def test_single_file_projection_preserves_order_missing_names_and_filter_semantics(self):
        path = self.window_file(self.tmp())
        self.assertEqual(wire.read_parquet(path, columns=["v", "t"]).column_names, ["v", "t"])
        with self.assertRaises(pa.ArrowInvalid):
            wire.read_parquet(path, columns=["t", "missing"])
        rows = wire.read_parquet(path, columns=["v"], filters=[("t", "<", 3)])
        self.assertEqual(len(rows), 3)

    def test_null_predicate_rows_drop_from_probes_and_selected_batches(self):
        path = self.tmp() / "nulls.parquet"
        pq.write_table(pa.table({"flag": [None, None, True, None, False, True]}), path,
                       row_group_size=2)
        mask = lambda b: b.column("flag")
        self.assertEqual(wire.read_selected(path, ["flag"], mask), {"flag": [True, True]})
        self.assertEqual(list(wire.iter_selected(path, ["flag"], mask, probe_columns=["flag"])),
                         [(2, {"flag": True}), (5, {"flag": True})])

    def test_group_slots_select_broad_candidates_across_local_dictionaries_and_damaged_names(self):
        select = wire.group_slots({"A", "B"}, (h for h in (2, 1)))
        left = pa.table({"group_path": ["A", "B", None, "C"], "handle": [2, 1, 1, 1]})
        right = pa.table({"group_path": ["B", "A", "B", "A"], "handle": [None, 3, 2, 1]})
        expected = [True, True, False, False, False, False, True, True]
        self.assertEqual(select(pa.concat_tables([left, right])).to_pylist(), expected)
        encoded = pa.concat_tables([p.set_column(0, "group_path", p["group_path"].dictionary_encode())
                                    for p in (left, right)])
        extra = encoded.append_column("field_name", pa.array(["damaged", None] * 4))
        self.assertEqual(select(extra).to_pylist(), expected)
        self.assertFalse(any(wire.group_slots((), ())(extra).to_pylist()))
        self.assertEqual(wire.sorted_u32(()).type, pa.uint32())
        self.assertEqual(wire.sorted_u32([2**32 - 1, 0]).to_pylist(), [0, 2**32 - 1])

    def test_field_pairs_distinguish_cross_products_dictionary_nulls_and_local_codes(self):
        wanted = {("A", "p"), ("A", "q"), ("B", "p"), ("C", "r")}
        mask = wire.field_pairs(wanted)
        keys = [0, 0, 1, 2, 3, 4, 2, None, 2]
        labels = [0, 1, 0, 0, 2, 1, 3, 0, None]
        groups = pa.DictionaryArray.from_arrays(pa.array(keys, pa.int8()), pa.array(["A", "B", "C", None, "D"]))
        names = pa.DictionaryArray.from_arrays(pa.array(labels, pa.int8()), pa.array(["p", "q", "r", None]))
        for left in (groups, groups.dictionary_decode()):
            for right in (names, names.dictionary_decode()):
                table = pa.table({"group_path": left, "field_name": right}).slice(1)
                sets = [table, *table.to_batches()]
                for batch in sets:
                    self.assertEqual(mask(batch).to_pylist(), [True, True, False, False, False, False, False, False])
        # New chunks can encode the same pair with disjoint indices.
        a, b = pa.array(["A", "C", "B"]), pa.array(["C", "B", "A"])
        table = pa.table({"group_path": pa.chunked_array([a.dictionary_encode(), b.dictionary_encode()]),
                          "field_name": pa.chunked_array([pa.array(["q", "r", "q"]).dictionary_encode(),
                                                          pa.array(["r", "p", "r"]).dictionary_encode()])})
        self.assertEqual(mask(table).to_pylist(), [True, True, False, True, True, False])

    def test_field_pairs_support_large_strings_null_columns_and_more_than_eight_groups(self):
        with self.assertRaisesRegex(ValueError, "64"):
            wire.field_pairs((str(i), "same") for i in range(65))
        mask = wire.field_pairs((str(i), "same") for i in range(64))
        values = pa.array(["63", "0", "64"], pa.large_string())
        names = pa.array(["same", "other", "same"], pa.large_string())
        for column in (values, values.dictionary_encode()):
            batch = pa.record_batch([column, names], names=["group_path", "field_name"])
            self.assertEqual(mask(batch).to_pylist(), [True, False, False])
            empty = pa.record_batch([column, pa.nulls(3)], names=batch.schema.names)
            self.assertEqual(mask(empty).to_pylist(), [False] * 3)

    def test_value_masks_handle_both_kinds_of_dictionary_null(self):
        strings = pa.DictionaryArray.from_arrays(
            pa.array([1, 0, None, 1, 0], pa.int8()), pa.array(["", None]))
        batch = pa.RecordBatch.from_pydict({
            "value_str": strings,
            "value_bool": [None, False, True, None, None],
            "value_f64": pa.nulls(5, pa.float64()),
            "value_i64": [None, None, 0, None, None],
        })
        any_value, multiple = wire.value_masks(batch, with_overlap=True)
        self.assertEqual(any_value.to_pylist(), [False, True, True, False, True])
        self.assertEqual(multiple.to_pylist(), [False, True, True, False, False])
        self.assertEqual(wire.value_masks(batch), (any_value, None))

    def test_text_filters_reject_labels_that_only_match_after_coercion(self):
        match = wire.field_pairs([("1", "1")])
        for name in ("group_path", "field_name"):
            for values in (pa.array([b"1"]), pa.array([1]), pa.array([None], pa.int32())):
                for keys in (values, values.dictionary_encode()):
                    batch = pa.table({**dict.fromkeys(("group_path", "field_name"), ["1"]), name: keys})
                    for reader, args in ((wire.text, (name,)), (wire.text_mask, (name, wire.pc.equal, "1")),
                                         (match, ())):
                        with self.subTest(name=name, kind=keys.type, reader=reader.__name__):
                            with self.assertRaisesRegex(wire.InputError, name):
                                reader(batch, *args)

    def test_death_events_require_text_group_even_when_no_event_matches(self):
        root = self.tmp()
        for labels in (pa.array([b"characterDeath"]), pa.array([], pa.int32())):
            table = pa.table({"group": labels, "word1": [2] * len(labels), "time1": [30] * len(labels)})
            pq.write_table(table, root / "events.parquet")
            with self.subTest(kind=labels.type), self.assertRaisesRegex(wire.InputError, "group"):
                list(wire.character_deaths(root))

    def test_text_casts_a_dictionary_column_to_strings(self):
        batch = pa.record_batch([pa.array(["a", "b", "a"]).dictionary_encode()], names=["n"])
        self.assertEqual(wire.text(batch, "n").to_pylist(), ["a", "b", "a"])
        self.assertEqual(wire.text(batch, "n").type, pa.string())

    def test_string_flags_and_codes_share_dictionary_and_null_semantics(self):
        dictionary = pa.array(["a", "b", None, "a"]).dictionary_encode()
        plain = pa.array(["a", None, "b"])
        self.assertEqual(
            wire.string_flags(dictionary, lambda value: value in ("a", None)).to_pylist(),
            [True, False, True, True],
        )
        self.assertEqual(
            wire.string_flags(plain, lambda value: value in ("a", None)).to_pylist(),
            [True, True, False],
        )
        codes = wire.string_codes(
            dictionary,
            lambda value: 1 if value == "a" else 2 if value is None else 0,
        )
        self.assertEqual(codes.to_pylist(), [1, 0, 2, 1])
        self.assertEqual(
            wire.string_codes(plain, lambda value: 1 if value == "b" else 0).to_pylist(),
            [0, 0, 1],
        )

    def test_text_predicates_distinguish_null_indices_from_null_words(self):
        words = pa.array(["alpha", "beta", None])
        indices = pa.array([None, 2, 1, 0] * 20, pa.int8())
        names = pa.DictionaryArray.from_arrays(indices, words)
        for column in (names, pa.array(names.to_pylist())):
            batch = pa.record_batch([column], names=["n"])
            for predicate in (
                lambda a: wire.pc.starts_with(a, "a"),
                lambda a: wire.pc.is_in(a, value_set=pa.array(["alpha"])),
                lambda a: wire.pc.is_in(a, value_set=pa.array(["alpha", None])),
            ):
                calls = []

                def observed(values):
                    calls.append(len(values))
                    return predicate(values)

                actual = wire.text_mask(batch, "n", observed)
                self.assertEqual(actual.to_pylist(), predicate(wire.text(batch, "n")).to_pylist())
                self.assertEqual(calls, [3, 1] if column is names else [80])
            for source in (batch, pa.Table.from_batches([batch.slice(0, 7), batch.slice(7)])):
                for predicate, arg in ((wire.pc.equal, "beta"), (wire.pc.starts_with, "a"),
                                       (wire.pc.is_in, pa.array(["alpha", None]))):
                    actual = wire.text_mask(source, "n", predicate, arg)
                    self.assertEqual(actual.to_pylist(), predicate(wire.text(source, "n"), arg).to_pylist())

    def test_selected_strings_use_local_dictionary_indices_even_after_slicing(self):
        for kind in (pa.string(), pa.large_string()):
            words = pa.array([f"value-{n}" for n in range(128)], kind)
            chunks = [pa.DictionaryArray.from_arrays(
                pa.array([1, 127, None, 0, 127, 3], pa.int8()), values).slice(1, 4)
                      for values in (words, words.take(pa.array(list(reversed(range(128))))))]
            data = pa.chunked_array(chunks)
            result = wire.column_values(data, intern={})
            self.assertEqual(result, data.to_pylist())
            self.assertIs(result[0], result[-2])
            self.assertIs(result[2], result[-1])

    def test_string_helpers_do_not_unify_narrow_dictionaries_across_chunks(self):
        # Each dictionary fits int8, but the combined dictionary needs int16.
        chunks = [pa.DictionaryArray.from_arrays(
            pa.array([0, 1, 99, None, 2, 1], pa.int8()),
            pa.array(["s99", *(f"{prefix}{n}" for n in range(99))])).slice(1, 4)
                  for prefix in ("a", "b")]
        values = pa.chunked_array(chunks)
        expected = ["a0", "a98", None, "a1", "b0", "b98", None, "b1"]
        with self.subTest(helper="values"):
            self.assertEqual(wire.dictionary_column_to_pylist(values), expected)
        with self.subTest(helper="flags"):
            flags = wire.string_flags(values, lambda s: s is None or s.startswith("b"))
            self.assertEqual(flags.to_pylist(), [False, False, True, False, True, True, True, True])
        with self.subTest(helper="codes"):
            codes = wire.string_codes(values, lambda s: int(s[1:]) if s else -1, pa.int16())
            self.assertEqual(codes.to_pylist(), [0, 98, -1, 1] * 2)
            self.assertEqual(codes.type, pa.int16())
        with self.subTest(helper="predicate"):
            mask = wire.text_mask(pa.table({"n": values}), "n", lambda s: wire.pc.starts_with(s, "a"))
            self.assertEqual(mask.to_pylist(), [True, True, None, True, False, False, None, False])

    def test_null_dictionary_values_and_empty_chunks_have_the_same_codes_as_plain_text(self):
        words = [pa.array([None, "x"]), pa.array(["x", None])]
        chunks = [pa.DictionaryArray.from_arrays(pa.array([0, None, 1], pa.int8()), d) for d in words]
        column = pa.chunked_array(chunks)
        for part in (column, column.slice(1, 4), pa.chunked_array([], type=column.type)):
            with self.subTest(values=part.to_pylist()):
                expected = [v is None for v in part.to_pylist()]
                self.assertEqual(wire.present(part).to_pylist(), [not v for v in expected])
                mask = wire.text_mask(pa.table({"n": part}), "n", lambda s: wire.pc.starts_with(s, "x"))
                self.assertEqual(mask.to_pylist(), [None if v else True for v in expected])
                self.assertEqual(wire.dictionary_column_to_pylist(part), part.to_pylist())
                self.assertEqual(wire.string_flags(part, lambda v: v is None).to_pylist(), expected)
                self.assertEqual(wire.string_codes(part, lambda v: int(v is None)).to_pylist(),
                                 list(map(int, expected)))

    def test_selected_nullable_numbers_keep_width_sign_and_validity(self):
        for kind, values in (
            (pa.int64(), [-(2**63), None, 2**63 - 1]),
            (pa.uint64(), [2**64 - 1, None, 2**53 + 1]),
            (pa.float32(), [1.125, None, -0.0]),
            (pa.bool_(), [True, False, None]),
        ):
            with self.subTest(kind=kind):
                column = pa.array([None, *values, None], kind).slice(1, 3)
                result = wire.column_values(column)
                self.assertEqual(repr(result), repr(column.to_pylist()))
                self.assertEqual(wire.column_values(pa.nulls(3, kind)), [None] * 3)

    def test_all_null_columns_preserve_dictionary_scope(self):
        for kind in (pa.binary(), pa.large_string(), pa.list_(pa.int32())):
            self.assertEqual(wire.column_values(pa.nulls(4, kind).slice(1)), [None] * 3)
        values = pa.DictionaryArray.from_arrays(pa.nulls(4, pa.int8()), pa.array(["seen"]))
        memo = {}
        self.assertEqual(wire.column_values(pa.chunked_array([values, values]), memo), [None] * 8)
        self.assertEqual(memo, {"seen": "seen"})

    def test_only_referenced_dictionary_strings_have_to_decode(self):
        words = pa.array([b"used word", b"\xff"]).view(pa.string())
        column = pa.DictionaryArray.from_arrays(pa.array([1, 0, None, 0], pa.int8()), words)
        selected = column.slice(1)
        chunks = pa.chunked_array([selected, selected])
        result = wire.column_values(chunks, intern={})
        self.assertEqual(result, chunks.to_pylist())
        self.assertIs(result[0], result[-1])
        with self.assertRaises(UnicodeDecodeError):
            wire.column_values(column)

    def test_nullable_signaling_nan_is_a_value_even_with_strict_numpy(self):
        column = pa.array([0x7F800001, None, 0xFF800001], pa.uint32()).view(pa.float32())
        with np.errstate(invalid="raise"):
            result = wire.column_values(column)
        self.assertEqual(repr(result), repr(column.to_pylist()))


if __name__ == "__main__":
    unittest.main()
