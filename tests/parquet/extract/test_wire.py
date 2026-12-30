import math
import random
import unittest

from tests.support.evidence import Window, delta, packed, ref
from vrfkit_tools import wire


class WireTests(unittest.TestCase):
    def test_all_alignments_and_widths(self):
        rng = random.Random(207)
        for shift in range(8):
            items = [(rng.getrandbits(k), k) for k in range(65)]
            data = Window().put(0, shift)
            for value, width in items:
                data.put(value, width)
            bits = wire.ExactBits(*data.done())
            bits.read(shift)
            for value, width in items:
                self.assertEqual(bits.read(width), value)
            bits.finish()
            with self.assertRaises(wire.WireError):
                bits.read(1)

    def test_bounds_and_minimal_packing(self):
        for value in (0, 1, 127, 128, 16777216, 4294967295):
            raw, size = ref(value)
            self.assertEqual(wire.packed_guid(value), raw)
            bits = wire.ExactBits(*Window().put(1, 3).raw(raw).put(7, 3).done())
            bits.take(3)
            part = bits.take(size)
            self.assertEqual(part.packed(), value)
            part.finish()
            self.assertEqual(bits.read(3), 7)
        for invalid in (b"\1", b"\1\0", b"\1" * 5, b"\1" * 4 + b"\x20"):
            with self.assertRaises(wire.WireError):
                wire.ExactBits(invalid, len(invalid) * 8).packed()
        for width in (True, -1, None, 1.0, 65):
            with self.assertRaises(wire.WireError):
                wire.Bits(bytes(16), 128).read(width)

    def test_reference_windows_agree_with_checked_cursor_on_lengths_and_continuations(self):
        rng = random.Random(44)

        def reference(raw, width):
            bits = wire.ExactBits(raw, width)
            value = bits.packed()
            if bits.remaining():
                raise wire.InputError("ObjectNetGuid did not consume its leaf")
            return value

        def result(reader, raw, width):
            try:
                return reader(raw, width)
            except wire.InputError as error:
                return type(error), str(error)

        for value in (0, 1, 127, 128, 16383, 16384, 2**21 - 1, 2**21, 2**32 - 1):
            data = wire.packed_guid(value)
            self.assertEqual(wire.exact_ref(data, 8 * len(data)), value)
        for length in range(7):
            width = 8 * length
            for raw in (bytes(length), b"\xff" * length, *(rng.randbytes(length) for _ in range(160))):
                for bits in (width, width - 1, width + 1, float(width)):
                    self.assertEqual(result(wire.exact_ref, raw, bits), result(reference, raw, bits))

    def test_unaligned_bytes_keep_only_declared_bits_across_block_boundaries(self):
        rng = random.Random(12)
        for width in (0, 1, 9, 32, 131071, 131072, 131073):
            for offset in (0, 3, 7):
                raw = rng.randbytes((width + offset + 7) // 8)
                bits = wire.Bits(raw, offset + width)
                bits.read(offset)
                value = (int.from_bytes(raw, "little") >> offset) & ((1 << width) - 1)
                self.assertEqual(bits.take_bytes(width), value.to_bytes((width + 7) // 8, "little"))
                self.assertEqual(bits.remaining(), 0)
        self.assertFalse(wire.valid_window(b"\x01", 1, True))
        self.assertFalse(wire.valid_window(b"\x01", 8, 8.0))

    def test_sparse_array_loses_neither_empty_members_nor_bit_boundaries(self):
        value = delta((7, [(2, (b"", 0)), (1, (b"\x07", 3))]), (1, [(5, ref(400))]))
        parsed = wire.parse_array(*value, canonical=True)
        self.assertEqual((parsed.capacity, parsed.elements), (8, 2))
        self.assertEqual(parsed.leaves[:2], [(7, 2, 0, b""), (7, 1, 3, b"\x07")])
        self.assertEqual(wire.exact_ref(parsed.leaves[-1].payload, 16), 400)
        for invalid in (delta((1, []), (1, [])), delta((0, [(1, ref(1)), (1, ref(2))])),
                        (value[0][:-1], value[1] - 8), Window().packed(4097, 0).done()):
            with self.assertRaises(wire.InputError):
                wire.parse_array(*invalid, canonical=True)

    def test_packed_subfields_at_every_offset_keep_bounds_and_error_priority(self):
        for shift in range(8):
            raw, size = ref(2**32 - 1)
            full = Window().put(0, shift).raw(raw).put(255, 8).done()
            for width in range(size + 1):
                cursor = wire.ExactBits(*full)
                cursor.take(shift)
                part = cursor.take(width)
                if width == size:
                    self.assertEqual(part.packed(), 2**32 - 1)
                    self.assertEqual(cursor.read(8), 255)
                else:
                    with self.assertRaisesRegex(wire.WireError, "^truncated$"):
                        part.packed()
                self.assertEqual(part.remaining(), width % 8)
            malformed = Window().put(0, shift).raw(b"\x01" * 4 + b"\xff").done()
            for first, reason in ((True, "packed_unterminated"), (False, "packed_overflow")):
                cursor = wire.Bits(*malformed)
                cursor.take(shift)
                with self.assertRaisesRegex(wire.WireError, reason):
                    cursor.packed(runaway_first=first)
                self.assertEqual(cursor.remaining(), 0)

    def test_bounded_member_headers_at_every_bit_offset(self):
        for offset in range(8):
            for handle in (0, 126, 127, 500):
                for width in (0, 1, 32, 127, 128):
                    message = Window().put(0, offset).packed(handle + 1, width)
                    raw, total = message.put(0, width).put(7, 3).done()
                    cursor = wire.ExactBits(raw, total)
                    cursor.take(offset)
                    field = cursor.member(handle)
                    self.assertEqual(field.remaining(), width)
                    self.assertEqual(field.take_int(width), 0)
                    field.finish()
                    self.assertEqual(cursor.read(3), 7)
                    if width:
                        cursor = wire.ExactBits(raw, total)
                        cursor.take(offset)
                        part = cursor.take(total - offset - 4)
                        with self.assertRaisesRegex(wire.WireError, "payload_overrun"):
                            part.member(handle)
                        self.assertEqual(part.remaining(), width - 1)
            invalid = Window().put(0, offset).raw(b"\x03\0\x02").done()
            cursor = wire.ExactBits(*invalid)
            cursor.take(offset)
            with self.assertRaisesRegex(wire.WireError, "nonminimal_packed"):
                cursor.member(0)

    def test_coordinate_checks_also_apply_to_the_anchor_and_ignored_handle(self):
        row = dict(time_ms=1, packet_id=2, actor_net_guid=4, object_net_guid=6,
                   channel_index=7, handle=8, group_path="Test", compatible_checksum=9)
        self.assertTrue(wire.same_coordinates(row, row))
        for key in row:
            invalid = dict(row, **{key: True})
            self.assertFalse(wire.same_coordinates(invalid, invalid, same_handle=False), key)
        for key in ("time_ms", "packet_id", "object_net_guid"):
            partial = dict(row, **{key: None})
            wire.require_field_keys(1, partial, optional_clocks=True)
            if key != "object_net_guid":
                with self.assertRaisesRegex(wire.InputError, f"fields row 1 has invalid {key}"):
                    wire.require_field_keys(1, partial)
        self.assertFalse(wire.same_coordinates(dict(row, handle=10), row))
        self.assertTrue(wire.same_coordinates(dict(row, handle=10), row, same_handle=False))
        with self.assertRaises(wire.InputError):
            wire.require_field_keys(1, dict(row, object_net_guid=4))

    def test_fastarray_and_strings(self):
        data = Window().put(1, 1).raw(packed("5i", 9, -1, 1, 0, 42)[0])
        self.assertEqual(wire.fastarray_header(wire.Bits(*data.done())), (9, -1, [42], 0))
        with self.assertRaises(wire.InputError):
            wire.fastarray_header(wire.Bits(*data.done()), max_items=0)
        theme = Window().put(1, 1).put(-2, 32).raw("K\0".encode("utf-16-le"))
        self.assertEqual(wire.weapon_theme(*theme.done()), "K")

    def test_optional_projections_do_not_treat_falsy_columns_as_absent(self):
        empty = dict.fromkeys(wire.VALUE_COLUMNS)
        for name, value in zip(wire.VALUE_COLUMNS, (0, 0., False, ""), strict=True):
            row = empty | {name: value}
            wire.check_typed_column(row, name, "bad", expected=value)
            wire.check_typed_column(empty, name, "bad", expected=value)
            with self.assertRaisesRegex(wire.WireError, "^bad$"):
                wire.check_typed_column(row, name, "bad", expected=1)
            for other, wrong in zip(wire.VALUE_COLUMNS, (0, 0., False, ""), strict=True):
                if other == name:
                    continue
                for invalid in (row | {other: wrong}, {name: wrong}):
                    with self.assertRaisesRegex(wire.WireError, "^bad$"):
                        wire.check_typed_column(invalid, name, "bad")
        self.assertEqual(wire.owner_reference(dict(actor_net_guid=4, value_i64=None, bit_count=8, raw_bits=b"\x0a")), None)

    def test_no_projection_can_mask_a_disagreement(self):
        row = dict(value_i64=5, bit_count=8, raw_bits=b"\x0a")
        self.assertEqual(wire.optional_scalar(row, "ref"), (5, False))
        self.assertEqual(wire.optional_scalar(dict(row, value_i64=None), "ref"), (5, True))
        for edit in (dict(value_i64=4), dict(value_bool=False), dict(value_i64=5.0), dict(bit_count=7)):
            with self.assertRaises(wire.InputError):
                wire.optional_scalar(row | edit, "ref")
        xyz = packed("3d", 1, -0.0, 2)
        self.assertEqual(wire.vector_double("(1,0,2)", *xyz), (None, "disagree"))
        self.assertEqual(wire.vector_double(None, *packed("3d", math.inf, 0, 0)), (None, "nonfinite"))
