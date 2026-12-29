"""Negative controls for declaration-driven scalar and array windows."""
import math
import struct
import unittest

import support
import reflection_values as v
from wire_bits import ExactBits, WireError
from wire_fixtures import BitWriter, array, packed


ROOT = v.Field(12, 101)


def resolve(parent, handle):
    return {
        (ROOT, 13): (202, "flag"),
        (ROOT, 14): (303, "array"),
        (v.Field(14, 303), 15): (404, "ref"),
        (v.Field(14, 303), 16): (505, "opaque"),
        (ROOT, 17): (606, "empty"),
        (ROOT, 18): (707, "point"),
    }.get((parent, handle))


class ReflectionValuesTests(unittest.TestCase):
    def test_declared_quantization_and_uncompressed_fallback(self):
        for scale in (1, 10, 100):
            for scaled in (0, 1):
                w = BitWriter().write(5, 6).write(scaled, 1).write(-7, 5).write(0, 5).write(10, 5)
                divisor = scale if scaled else 1
                self.assertEqual(v.decode(f"quant{scale}", *w.to_bytes()), (-7 / divisor, 0., 10 / divisor))
                with self.assertRaises(WireError):
                    v.decode(f"quant{scale}", *w.write(0, 1).to_bytes())
        for header, fmt in [(0, "<fff"), (64, "<ddd")]:
            w = BitWriter().write(header, 7).raw(struct.pack(fmt, 3., 2., -1.), 8 * struct.calcsize(fmt))
            self.assertEqual(v.decode("quant100", *w.to_bytes()), (3., 2., -1.))
            bad = BitWriter().write(header, 7).raw(struct.pack(fmt, 0., math.inf, 0.), 8 * struct.calcsize(fmt))
            with self.assertRaises(WireError):
                v.decode("quant1", *bad.to_bytes())

    def test_one_segment_attribute_path(self):
        def path(count=1, text=b"Health\0", number=0, owner=201):
            w = BitWriter().write(count, 32).write(0, 1).write(len(text), 32).raw(text, len(text) * 8)
            return w.write(number, 32).packed(owner)

        self.assertEqual(v.decode("attribute_path", *path().to_bytes()), v.AttributePath("Health", 201))
        for bad in (path(count=0), path(count=2), path(number=1), path(text=b""), path(text=b"foo"),
                    path(text=b"\0\0"), path(text=b"\xff\0"), path(owner=2), path().write(0, 1)):
            with self.assertRaises(WireError):
                v.decode("attribute_path", *bad.to_bytes())

    def test_tagged_words_and_redacted_subjects(self):
        payload = BitWriter().write(1, 1).write(4, 32).raw(b"sky\0", 32)
        self.assertEqual(v.decode("tagged", *payload.to_bytes()), "sky")
        payload.bits[0] = 0
        with self.assertRaises(WireError):
            v.decode("tagged", *payload.to_bytes())
        self.assertEqual(v.decode("word", bytes([255] * 4), 32), bytes([255] * 4))
        for kind, size in [("subject", 41), ("unique_subject", 51)]:
            with self.assertRaises(WireError):
                v.decode(kind, bytes(size), size * 8)

    def test_scalar_width_sign_and_minimal_packing(self):
        for kind, raw, n, expected in (
            ("flag", b"\x01", 1, True), ("code3", b"\x07", 3, 7),
            ("i32", b"\xff" * 4, 32, -1), ("u32", b"\xff" * 4, 32, 2**32 - 1),
            ("i64", b"\xff" * 8, 64, -1), ("u64", b"\xff" * 8, 64, 2**64 - 1),
            ("ref", packed(0), 8, 0), ("packed", packed(65537), 24, 65537),
            ("f32", struct.pack("<f", -1.5), 32, -1.5),
            ("f64", struct.pack("<d", 0.5), 64, 0.5),
            ("normal", struct.pack("<HHH", 32768, 65535, 32768), 48, (0., 1., 0.)),
            ("rotation", b"\0", 3, (0., 0., 0.)),
        ):
            self.assertEqual(v.decode(kind, raw, n), expected)
            with self.assertRaises(WireError):
                v.decode(kind, raw + b"\0", n + 8)
        for kind, raw, n in (("code3", b"\x87", 3), ("code3", b"\x02", 2), ("code0", b"", 0),
                             ("ref", b"\x01\0", 16), ("flag", b"\0", True),
                             ("f32", struct.pack("<f", -math.inf), 32),
                             ("f64", struct.pack("<d", math.nan), 64)):
            with self.assertRaises(WireError):
                v.decode(kind, raw, n)

    def test_inline_names_and_strings_have_exact_terminators_and_nonnegative_numbers(self):
        n = BitWriter().write(1, 1).packed(200)
        self.assertEqual(v.decode("name", *n.to_bytes()), v.Name(200, None, None))
        prefix = BitWriter().write(0, 1).write(4, 32).raw(b"200\0", 32)
        inline = BitWriter().extend(prefix).write(2, 32)
        self.assertEqual(v.decode("name", *inline.to_bytes()), v.Name(None, "200", 2))
        with self.assertRaises(WireError):
            v.decode("name", *prefix.write(-1, 32).to_bytes())
        self.assertEqual(v.decode("string", struct.pack("<iHH", -2, 65, 0), 64), "A")
        for n, data in [(2, b"ab"), (4, b"a\0b\0"), (-2, b"A\0B\0"), (2, b"\xff\0"), (65537, b"")]:
            with self.assertRaises(WireError):
                v.decode("string", struct.pack("<i", n) + data, 32 + 8 * len(data))
        for cap in [-1, False, 3]:
            with self.assertRaises(WireError):
                ExactBits(struct.pack("<iHH", -2, 65, 0), 64).fstring(max_bytes=cap)

    def test_text_history_budgets_and_order(self):
        empty = BitWriter().write(0, 32).write(255, 8).write(0, 32)
        value = BitWriter().write(0, 32).write(3, 8).extend(empty).write(2, 32)
        value.write(0, 32).write(4, 8).extend(empty)
        value.write(0, 32).write(0, 8).write(-1, 64)
        text = v.decode("text", *value.to_bytes())
        self.assertEqual([a["tag"] for a in text["arguments"]], [4, 0])
        self.assertEqual(text["arguments"][1]["value"], {"bits_u64": str(2**64 - 1)})
        table = BitWriter().write(0, 32).write(11, 8).write(0, 1).write(0, 32).write(0, 32).write(0, 32)
        self.assertEqual(v.decode("text", *table.to_bytes())["kind"], "string_table")
        as_number = BitWriter().write(0, 32).write(4, 8).write(3, 8).write(0, 64)
        as_number.write(0, 32).write(0, 32)
        self.assertEqual(v.decode("text", *as_number.to_bytes())["source"]["double"], 0.0)
        deep = empty
        for _ in range(16):
            deep = BitWriter().write(0, 32).write(3, 8).extend(deep).write(0, 32)
        with self.assertRaises(WireError):
            v.decode("text", *deep.to_bytes())

    def test_sparse_nested_offsets_opaque_and_zero_width_members(self):
        child, n = array([(142, [(15, 8, packed(0)), (16, 3, b"\x05")])])
        raw, bits = array([(6, [(13, 1, b"\0"), (14, n, child), (17, 0, b"")])])
        tree = v.delta(raw, bits, ROOT, resolve)
        self.assertEqual(tree.leaf_counts(), (3, 1))
        self.assertEqual((tree.capacity, tree.edits[0].index), (7, 6))
        sub = tree.edits[0].members[1].value
        self.assertEqual(sub.edits[0].members[0].value, 0)
        member = sub.edits[0].members[1]
        self.assertEqual((member.kind, member.bit_count, member.bit_offset % 8), ("opaque", 3, 1))
        self.assertEqual((int.from_bytes(raw, "little") >> member.bit_offset) & 7, 5)
        prefixed = ExactBits(*BitWriter().write(1, 1).raw(raw, bits).to_bytes())
        self.assertEqual(prefixed.read(1), 1)
        self.assertEqual(v.read_delta(prefixed, ROOT, resolve), tree)
        for width in range(bits):
            trunc = BitWriter().raw(raw, width).to_bytes()
            with self.assertRaises(WireError):
                v.delta(*trunc, ROOT, resolve)

    def test_resizes_clear_and_trailer_have_distinct_grammars(self):
        self.assertEqual(v.delta(b"\0\0", 16, ROOT, resolve), v.Delta(0, ()))
        self.assertTrue(v.delta(b"\2\0\0", 24, ROOT, resolve, resize=True).resize_only())
        for raw in [b"\0\0\0", b"\2\0", b"\2\0\2", b"\2\2\0\0", b"\2\0\0\0", packed(4097, 0, 0)]:
            with self.assertRaises(WireError):
                v.delta(raw, 8 * len(raw), ROOT, resolve, resize=True)
        with self.assertRaises(WireError):
            v.delta(b"\2\0\0", 24, ROOT, resolve)

    def test_declared_opaque_points_are_distinct_from_finite_vectors(self):
        xyz = struct.pack("<ddd", 1.0, math.nan, 3.0)
        point = array([(0, [(18, 192, xyz)])])
        self.assertEqual(v.delta(*point, ROOT, resolve).leaf_counts(), (0, 1))
        for kind in ("vector", "triple"):
            with self.assertRaises(WireError):
                v.delta(*point, ROOT, lambda p, h: (707, kind))

    def test_out_of_order_missing_and_unknown_members_refuse_the_update(self):
        flag = (13, 1, b"\1")
        for elements in [[(2, [flag]), (1, [flag])], [(0, [flag, flag])], [(0, [(17, 0, b""), flag])],
                         [(0, [(13, 0, b"")])], [(0, [(17, 1, b"\0")])], [(0, [(15, 8, b"\0")])],
                         [(0, [])]]:
            with self.assertRaises(WireError):
                v.delta(*array(elements), ROOT, resolve)
        with self.assertRaises(WireError):
            v.delta(*array([(0, [flag])]), ROOT, lambda p, h: (False, "flag"))
        overlong = b"\3\0\2\44\0\0\0"
        with self.assertRaises(WireError):
            v.delta(overlong, len(overlong) * 8, ROOT, resolve)
