"""An invalid synthetic row must fail before a Parquet writer can discard it."""
from __future__ import annotations

import re
import unittest
from unittest import mock

import pyarrow as pa

from support import REPO
import wire_fixtures as fixtures


class FixtureTests(unittest.TestCase):
    def test_fields_match_the_exporter_in_logical_type_and_order(self):
        # Test writers allow nulls everywhere and exercise dictionary encoding separately.
        path = REPO / "crates" / "vrf-export" / "src" / "schema.rs"
        source = re.sub(r"//[^\n]*", "", path.read_text(encoding="utf-8"))
        types = {"u32": pa.uint32(), "i64": pa.int64(), "f64": pa.float64(), "bool": pa.bool_(),
                 "bytes": pa.binary(), "str": pa.string(), "dict": pa.string(), "dict_interned": pa.string()}

        def fields(record):
            block, = re.findall(r"\b" + record + r"\s*\{([^{}]*)\}", source)
            schema = []
            for line in block.splitlines():
                if line.strip():
                    match = re.fullmatch(r"\s*(\w+)\??:\s*(\w+)(?:\([^)]*\))?(?:\s*=>[^,]+)?,\s*", line)
                    self.assertIsNotNone(match, line)
                    name, kind = match.groups()
                    schema.append((name, types[kind]))
            return schema

        main = fields("FieldRecord")
        self.assertEqual(fixtures.FIELD_SCHEMA, pa.schema(main))
        self.assertRegex(source, r"fn checkpoint_fields_schema\(\) -> Schema\s*\{\s*checkpoint_schema\(fields_schema\(\)\)")
        self.assertEqual(fixtures.CHECKPOINT_FIELD_SCHEMA, pa.schema([*fields("CheckpointIdentity"), *main]))

    def test_field_projection_retains_order_types_and_required_columns(self):
        schema = fixtures.field_schema(iter(["raw_bits", "bit_count"]), required=iter(["bit_count"]))
        self.assertEqual(schema, pa.schema([pa.field("raw_bits", pa.binary()),
                                            pa.field("bit_count", pa.uint32(), nullable=False)]))
        with self.assertRaisesRegex(ValueError, "time_ms"):
            fixtures.field_schema(["raw_bits"], required=["time_ms"])

    def test_packed_is_bounded_even_for_a_negative_value(self):
        class Limited(bytearray):
            def append(self, value):
                if len(self) == 5:
                    raise AssertionError("IntPacked writer did not stop within a u32")
                super().append(value)

        with mock.patch.object(fixtures, "bytearray", Limited, create=True):
            for value in (-1, 1 << 32, True, 1.0):
                with self.subTest(value=value), self.assertRaises(ValueError):
                    fixtures.packed(value)

    def test_wire_widths_are_checked_before_appending_any_bits(self):
        writer = fixtures.BitWriter().write(1, 1)
        for method, value, width in [("write", 1, 0), ("write", 2, 1), ("write", -3, 2),
                                     ("write", 0, -1), ("raw", b"x", -1), ("raw", b"x", 9)]:
            with self.subTest(method=method, value=value, width=width), self.assertRaises(ValueError):
                getattr(writer, method)(value, width)
            self.assertEqual(writer.to_bytes(), (b"\x01", 1))

    def test_signed_lower_bound_and_unsigned_upper_bound(self):
        self.assertEqual(fixtures.pack_bits((-8, 4), (15, 4), (0, 0)), (b"\xf8", 8))

    def test_array_does_not_consume_a_generator_to_measure_its_length(self):
        elements = [(0, [(0, 8, b"a")]), (2, [(1, 8, b"b")])]
        self.assertEqual(fixtures.array(iter(elements)), (b"\x06\x02\x02\x10a\x00\x06\x04\x10b\x00\x00", 96))

    def test_negative_indices_and_handles_cannot_turn_into_terminators(self):
        for elements in ([(-1, [])], [(0, [(-1, 0, b"")])]):
            with self.subTest(elements=elements), self.assertRaises(ValueError):
                fixtures.array(elements)

    def test_unknown_fixture_columns_cannot_vanish_on_project(self):
        self.assertEqual(fixtures.field_row(checkpoint_index=1)["checkpoint_index"], 1)
        for args, kwargs in (((), {"values_i64": 1}), (({"packt_id": 1},), {})):
            with self.subTest(args=args, kwargs=kwargs), self.assertRaises(ValueError):
                fixtures.field_row(*args, **kwargs)
