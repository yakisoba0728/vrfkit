"""Optional table projections must agree with the preserved wire evidence."""
from __future__ import annotations

import json
from pathlib import Path
import tempfile
import unittest

import pyarrow as pa

from tests.support.combat import combat_export, damage
from tests.support.evidence import BUILD, Window, delta, field, packed, ref, schema
from vrfkit_tools.parquet import (Export, bundle_packets, combat_stream, continuous_effects, damage_arrays,
                                 damage_calls, final_tail as tail, parameters, temporary_deaths)
from vrfkit_tools.parquet.roster import Roster
from vrfkit_tools.wire import InputError, WireError


def companion(index, *members):
    return json.dumps(dict(capacity=index + 1, edits=[dict(index=index, members=[
        dict(handle=h, name=name, value=value) for h, name, value in members])]), allow_nan=False)


def load(*rows, build=BUILD):
    batch = pa.RecordBatch.from_pylist(rows, schema=schema("fields"))
    return bundle_packets.load_fields([batch], {}, build=build)


def projected(name, handle, bits, value):
    crc, _, groups = tail._RULES[name]
    return field(name, value=value, group=groups[0], checksum=crc, handle=handle, bits=bits)


class Companions(unittest.TestCase):
    def equivalent(self, *rows):
        baseline = [dict(r, value_str=None, value_i64=None) for r in rows]
        self.assertEqual(load(*baseline), load(*rows))

    def test_sparse_packed_references_are_never_resolved_or_coerced(self):
        bits = delta((3, [(5, ref(0))]))
        text = companion(3, (5, tail.IGNORE, 0))
        row = projected(tail.IGNORE, 4, bits, text)
        self.equivalent(row)
        for invalid in (companion(3, (5, tail.IGNORE, False)), companion(3, (5, tail.IGNORE, 0.0)),
                        companion(3, (5, tail.IGNORE, 2)), companion(2, (5, tail.IGNORE, 0)),
                        companion(3, (6, tail.IGNORE, 0)), companion(3, (5, "Other", 0)),
                        text.replace("{", '{"capacity":4,', 1)):
            with self.assertRaises(InputError):
                load(dict(row, value_str=invalid))
        with self.assertRaises(InputError):
            load(dict(row, value_f64=1.))
        with self.assertRaises(InputError):
            load(dict(row, raw_bits=None))
        self.assertEqual(load(dict(row, group_path="Other")).typed, [text])

    def test_clear_and_invalid_generated_member(self):
        self.equivalent(projected(tail.SLOW, 118, delta(), '{"capacity":0,"edits":[]}'))
        with self.assertRaises(InputError):
            load(projected(tail.SLOW, 118, (b"\2\0", 16), '{"capacity":1,"edits":[]}'))
        row = projected(tail.SLOW, 118, delta((0, [(119, packed("f", 1.))])),
                        companion(0, (119, "TimeSlowGoal_3_" + "A" * 32, 1.)))
        with self.assertRaises(InputError):
            load(row)

    def test_patch_preserves_nan_payload_and_negative_zero_in_valid_json(self):
        word = 0x7ff8000000000005
        bits = delta((1, [(33, packed("Qdd", word, -0., 1.25))]))
        tag = {"nonfinite_bits": f"0x{word:016x}"}
        row = projected(tail.PATCH, 32, bits, companion(1, (33, tail.PATCH, [tag, -0., 1.25])))
        self.equivalent(row)
        for invalid in (row["value_str"].replace("0005", "0006"), row["value_str"].replace("-0.0", "0.0"),
                        row["value_str"].replace("1.25", "NaN"), companion(1, (33, tail.PATCH, [None, -0., 1.25]))):
            with self.assertRaises(InputError):
                load(dict(row, value_str=invalid))

    def test_unlocated_origin_is_still_an_unlocated_observation(self):
        y = -(1 << 43)
        bits = Window().put(44, 6).put(1, 1).put(0, 44).put(y, 44).put(0, 44).done()
        row = projected(tail.ORIGIN, 21, bits, f"(0,{y / 100},0)")
        self.equivalent(row)
        self.assertEqual(temporary_deaths._placeholder(row), 44)
        for changed in (dict(row, value_str="(0,0,0)"), dict(row, value_bool=False)):
            with self.assertRaises(WireError):
                temporary_deaths._placeholder(changed)
            with self.assertRaises(InputError):
                load(changed)

    def test_point_and_component_references_remain_raw_in_v2(self):
        rows = [projected(name, 22, ref(2**32 - 1), 2**32 - 1) for name in (tail.CAUSER, tail.INSTIGATOR)]
        rows.extend(projected(None, h, ref(20), 20) for h in (11, 12, 61))
        rows.append(projected(None, 54, delta((0, [(55, ref(20))])), companion(0, (55, "SpawnedAttributes", 20))))
        self.equivalent(*rows)
        for row in rows[:-1]:
            with self.assertRaises(InputError):
                load(dict(row, value_i64=0))
        with self.assertRaises(InputError):
            load(projected(tail.CAUSER, 22, (b"\1\0", 16), 0))

    def test_point_and_base_temporary_deaths_check_the_optional_columns(self):
        from tests.support import combat, lives
        from tests.support.armor import LIGHT
        from tests.support.evidence import actor
        from tests.support.match import CACHE, GAME, PAWN, STATE
        from vrfkit_tools.parquet import life_stream

        sections = ((200, "ShieldDamageSection", 8), (202, "AttachedDamageSection", 30),
                    (204, "HealthDamageSection", 8))
        registry = combat.REGISTRY + [dict(net_guid=n, path=name, outer_net_guid=owner) for n, name, owner in sections]
        actors = [actor(12, STATE), actor(14, PAWN), actor(30, LIGHT)]

        def decode():
            path = combat_export(root, calls=rows, actors=actors, registry=registry, groups=groups)
            source = Export.open(path)
            call, = life_stream.observed(source, Roster.read(source).scan(source))
            return call

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory) / "source"
            for point in (True, False):
                rows, extra = lives.down_call(point=point)
                groups = {**combat.GROUPS, **lives.GROUPS, **extra}
                cache = GAME + CACHE
                groups[cache] = {**combat.GROUPS[cache], **lives.GROUPS[cache], **extra[cache]}
                original = decode()
                self.assertEqual(original["status"], "decoded")
                life, = [r for r in rows if r["field_name"].endswith(".LifeChangeEvents")]
                edits = []
                for index, (component, _, _) in enumerate(sections):
                    values = (component, 0., -55. if index == 2 else 0., True)
                    members = [dict(handle=h, name=name, value=value) for h, (name, value) in
                               enumerate(zip(damage_arrays.LIFE_KEYS, values, strict=True), 13)]
                    edits.append(dict(index=index, members=members))
                text = json.dumps(dict(capacity=3, edits=edits))
                life["value_str"] = text
                self.assertEqual(decode(), original)
                for wrong in (text.replace("-55.0", "-54.0"), text.replace("0.0", "-0.0"),
                              text.replace("true", "1"), text.replace("ChangedComponent", "Other")):
                    life["value_str"] = wrong
                    self.assertNotEqual(decode()["status"], "decoded")
                life["value_str"] = text
                values = {tail.CAUSER: 8, tail.INSTIGATOR: 4} if point else {tail.ORIGIN: "(0,0,0)"}
                column = "value_i64" if point else "value_str"
                selected = [r for r in rows if r["field_name"] in values]
                self.assertEqual(len(selected), len(values))
                for row in selected:
                    row[column] = values[row["field_name"]]
                self.assertEqual(decode(), original)
                for row in selected:
                    row[column] = 99 if point else "(0,1,0)"
                    self.assertNotEqual(decode()["status"], "decoded")
                    row[column] = values[row["field_name"]]
                for label, key, expected, wrong in (("DamageTaken", "value_f64", 55., 54.),
                                                     ("bDamageKilledTarget", "value_bool", False, True)):
                    item, = [r for r in rows if r["field_name"].endswith("." + label)]
                    item[key] = expected
                    self.assertEqual(decode(), original)
                    item[key] = wrong
                    self.assertNotEqual(decode()["status"], "decoded")
                    item[key] = expected

    def test_base_assists_are_checked_before_the_damage_join(self):
        with tempfile.TemporaryDirectory() as directory:
            roster = Roster.read(Export.open(combat_export(Path(directory) / "source")))
        decoder = combat_stream.decoder(roster)
        group = roster.declared[damage_calls.BASE + ":" + damage_calls.DIRECT]
        group[27] = ("AssistsList", 785905880)
        group.update(enumerate(damage_arrays.members("13.11"), 28))
        values = (3, 6, 0, 65535)
        bits = delta((0, [(28, (b"\3", 5)), (29, ref(6)), (30, ref(0)), (31, ref(65535))]))
        text = companion(0, *((i, group[i][0], value) for i, value in enumerate(values, 28)))
        rows = damage()
        item = dict(rows[0], field_name=tail.ASSISTS, compatible_checksum=785905880,
                    raw_bits=bits[0], bit_count=bits[1], value_f64=None)
        rows.insert(-6, item)
        expected = decoder.decode(list(enumerate(rows)))
        item["value_str"] = text
        self.equivalent(item)
        self.assertEqual(decoder.decode(list(enumerate(rows))), expected)
        for error in (text.replace("65535", "65534"), text.replace("Assister", "Wrong"), "{}"):
            item["value_str"] = error
            with self.assertRaisesRegex(WireError, "damage_typed_column"):
                decoder.decode(list(enumerate(rows)))
            with self.assertRaises(InputError):
                load(item)

    def test_indexed_effect_pairs_agree_at_double_precision_including_signed_zero(self):
        bits = delta((0, [(14, ref(140)), (15, packed("3d", -0., 1., 2.))]))
        text = '[{"tag":140,"value":{"x":-0,"y":1,"z":2}}]'
        row = field("ServerActiveEffects[3].VectorValues", value=text, handle=13, group=tail._MANAGER, bits=bits)
        self.equivalent(row, dict(row, raw_bits=b"\0\0", bit_count=16, value_str="[]"))
        self.assertEqual(continuous_effects.pairs(row, "VectorValues", 14), [(140, (-0., 1., 2.))])
        for invalid in ("[]", text.replace("-0", "0"), text.replace("140", "true")):
            with self.assertRaises(InputError):
                load(dict(row, value_str=invalid))

    def test_private_payload_framing_and_witnesses_never_publish_identifier_bytes(self):
        body = b"-".join(b"0" * count for count in (8, 4, 4, 4, 12))
        bits = Window().put(37, 32).raw(body).put(0, 8).done()
        row = projected(tail.FLOURISH, 27, bits, '{"redacted":true}')
        self.equivalent(row)
        for changed in (dict(row, value_str='{"redacted":1}'), dict(row, bit_count=327),
                        dict(row, raw_bits=bits[0][:-1] + b"\1")):
            with self.assertRaises(InputError):
                load(changed)
        for record in (row, dict(row, field_name=None), dict(row, field_name=None, compatible_checksum=None)):
            witness = parameters.witness(1, record, "private")
            self.assertTrue(witness["redacted"])
            self.assertIsNone(witness["value"])
            self.assertIsNone(witness["raw_bits_hex"])
