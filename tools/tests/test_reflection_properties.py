"""All measured scalar bindings, live witnesses and strict typed projections."""
import struct
import unittest

import support
import reflection_enums as enums
import reflection_properties as prop
import reflection_schema as schema
from reflection_values import AttributePath, KINDS
from test_reflection_arrays import CURRENT, EARLY, fixture
from wire_bits import WireError
from wire_fixtures import BitWriter, packed


def binding(crc, saved=False, build=CURRENT):
    return next(prop.scalar_bindings(build, crc, saved=saved))


def payload(kind):
    if kind.startswith("code"):
        return b"\x01", int(kind[4:])
    if kind == "attribute_path":
        return (BitWriter().write(1, 32).write(0, 1).write(5, 32).raw(b"Test\0", 40)
                .write(0, 32).packed(3).to_bytes())
    if kind == "name":
        return BitWriter().write(1, 1).packed(11).to_bytes()
    if kind.startswith("quant"):
        return BitWriter().write(1, 7).write(0, 3).to_bytes()
    if kind == "text":
        return b"\0\0\0\0\xff\0\0\0\0", 72
    if kind == "tagged":
        return b"\1\0\0\0\0", 33
    n = {"flag": 1, "ref": 8, "packed": 8, "u32": 32, "i32": 32, "f32": 32, "u64": 64,
         "f64": 64, "vector": 192, "triple": 192, "string": 32, "normal": 48, "subject": 328}[kind]
    return bytes((n + 7) // 8), n


class ScalarDeclarations(unittest.TestCase):
    def test_all_bindings_resolve_or_protect_generated_and_sensitive_values(self):
        table = schema._index("properties")
        count = generated = 0
        for groups in table.values():
            for entries in groups.values():
                for b in entries:
                    self.assertIn(b.kind, KINDS)
                    count += 1
                    i = next(i for i, s in enumerate(b.coverage) if s != "-")
                    build = schema.BUILDS[i]
                    saved = b.coverage[i] == "C"
                    counter = {2280432031: 3423010364, 3401222917: 1827127373}.get(b.checksum)
                    members = [(1, "Counter", counter)] if counter else []
                    row, decl = fixture(b, payload(b.kind), members)
                    if b.kind == "subject" or b.name.endswith("*"):
                        generated += int(b.name.endswith("*"))
                        with self.assertRaises(WireError):
                            prop.scalar(row, build, decl, saved=saved)
                    else:
                        self.assertEqual(prop.scalar(row, build, decl, saved=saved).binding, b)
                    with self.assertRaises(WireError):
                        prop.scalar(dict(row, actor_net_guid=0), build, decl, saved=saved)
        self.assertEqual((len(table), count), (356, 1819))
        self.assertGreaterEqual(generated, 8)

    def test_counter_seed_is_bound_to_status_class_and_stream(self):
        for spec, counter in [(enums.MISSION, 3423010364), (enums.OBJECTIVE, 1827127373)]:
            for saved in (True, False):
                b = binding(spec.checksum, saved)
                row, decl = fixture(b, (b"\x02", 8), [(1, "Counter", counter)])
                self.assertEqual(enums.status(row, CURRENT, decl, saved=saved), (spec, 2))
                self.assertEqual(prop.scalar(row, CURRENT, decl, saved=saved).value, 2)
                fields = decl.members[b.receiver]
                for bad in (("Counter", counter ^ 1), ("Other", counter)):
                    fields[b.handle + 1] = bad
                    with self.assertRaises(WireError):
                        prop.scalar(row, CURRENT, decl, saved=saved)
                del fields[b.handle + 1]
                with self.assertRaises(WireError):
                    enums.status(row, CURRENT, decl, saved=saved)

    def test_translation_belongs_to_function_and_own_argument_group(self):
        b = binding(1558103964)
        arg = b.argument
        row, decl = fixture(b, (struct.pack("<ddd", -1., 2., -0.), 192))
        row["value_str"] = "(-1,2,-0)"
        result = list(prop.scalars([dict(row, compatible_checksum=0), row], CURRENT, decl, saved=False))
        self.assertEqual(result, [(1, (b, (-1., 2., -0.)))])
        for bad in (dict(row, value_str="(-1,2,0)"), dict(row, bit_count=191),
                    dict(row, handle=True), dict(row, actor_net_guid=False)):
            with self.assertRaises(WireError):
                prop.scalar(bad, CURRENT, decl, saved=False)
        for build, saved in [(EARLY, False), (CURRENT, True)]:
            with self.assertRaises(WireError):
                prop.scalar(row, build, decl, saved=saved)
        decl.members[b.receiver][b.handle] = ("MulticastAddTunnelPoint", arg.function_checksum ^ 1)
        with self.assertRaises(WireError):
            prop.scalar(row, CURRENT, decl, saved=False)

    def test_snapshot_projection_and_slot_bounds(self):
        b = binding(2364527316, True)
        row, decl = fixture(b, (struct.pack("<d", -0.), 64))
        row["value_f64"] = -0.
        self.assertEqual(prop.scalar(row, CURRENT, decl, saved=True).binding, b)
        for changes in [dict(value_f64=0.), dict(value_f64=0), dict(value_i64=0),
                        dict(value_f64=None, raw_bits=struct.pack("<d", float("nan")))]:
            with self.assertRaises(WireError):
                prop.scalar(dict(row, **changes), CURRENT, decl, saved=True)
        del decl.slots[b.receiver]
        with self.assertRaises(WireError):
            prop.scalar(row, CURRENT, decl, saved=True)
        self.assertIsNone(prop.scalar(row, "13.11", decl, saved=False))

    def test_attribute_and_text_projections(self):
        b = binding(1136827778)
        row, decl = fixture(b, payload(b.kind))
        self.assertEqual(prop.scalar(row, CURRENT, decl, saved=False).value, AttributePath("Test", 3))
        b = binding(4004484071)
        row, decl = fixture(b, payload(b.kind))
        row["value_str"] = '{"flags":0,"history":255,"kind":"empty"}'
        self.assertEqual(prop.scalar(row, CURRENT, decl, saved=False).value["kind"], "empty")
        with self.assertRaises(WireError):
            prop.scalar(dict(row, value_str='{"flags":false,"history":255,"kind":"empty"}'),
                        CURRENT, decl, saved=False)

    def test_null_reference_minimal_encoding_and_no_inferred_actor(self):
        b = binding(2924225553)
        row, decl = fixture(b, (packed(0), 8))
        self.assertEqual(prop.scalar(row, CURRENT, decl, saved=False).value, 0)
        with self.assertRaises(WireError):
            prop.scalar(dict(row, raw_bits=b"\1\0", bit_count=16), CURRENT, decl, saved=False)
