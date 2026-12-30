from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

import pyarrow.parquet as pq

from tests.support.combat import combat_export, damage
from tests.support.evidence import delta, event, export, field, packed, ref
from vrfkit_tools.extract import damage_events, write_view
from vrfkit_tools.parquet import Export, combat_stream, damage_arrays, damage_calls, parameters, player_identity
from vrfkit_tools.parquet.roster import Roster
from vrfkit_tools.wire import InputError, WireError


class DamageTests(unittest.TestCase):
    def setUp(self):
        tmp = TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name).resolve() / "export"

    def test_reused_signature_still_checks_nested_declarations(self):
        roster = Roster.read(Export.open(combat_export(self.root)))
        decoder = combat_stream.decoder(roster)
        rows = list(enumerate(damage()))
        baseline = decoder.decode(rows)
        declared = roster.declared[damage_calls.BASE + ":" + damage_calls.DIRECT]
        for slot in (0, 10, 11, 14):
            saved = declared.pop(slot)
            with self.subTest(slot=slot), self.assertRaisesRegex(WireError, "damage_parameter"):
                decoder.decode(rows)
            declared[slot] = saved
            self.assertEqual(decoder.decode(rows), baseline)

    def test_small_parameter_preserves_padding_and_typed_projection(self):
        for width in range(1, 9):
            value = (1 << width) - 1
            row = field("a", value=value, bits=(bytes([value]), width))
            self.assertEqual(parameters.small(row, width), value)
            with self.assertRaisesRegex(WireError, "effect_small_value"):
                parameters.small(dict(row, value_i64=0), width)
            if width < 8:
                with self.assertRaisesRegex(WireError, "effect_padding"):
                    parameters.small(dict(row, raw_bits=b"\xff"), width)
            with self.assertRaisesRegex(WireError, "residual_bits"):
                parameters.small(row, width - 1)
        with self.assertRaisesRegex(WireError, "effect_scalar_value"):
            parameters.scalar(field("a", value=0., bits=packed("f", -0.)), "f")

    def test_delayed_body_evidence_and_bounded_fallback_agree(self):
        fields = [field(damage_calls.DIRECT + ".DamageTaken", 5, 42, 2.5, group=damage_calls.CNC),
                  field("SpawnedCharacter", 6, 2, 42, group=player_identity.PLAYER_STATE_GROUPS[0])]
        source = Export.open(export(self.root, fields=fields, manifest={"players": [dict(actor_net_guid=2,
                                                                                       subject="slot-1")]}))
        cases = []
        for budget, expected in ((1 << 20, 1), (1, 2)):
            with patch.object(player_identity, "PENDING_LIMIT", budget), patch.object(pq, "ParquetFile",
                                                                                     wraps=pq.ParquetFile) as opened:
                cases.append(damage_events.build(source))
                self.assertEqual(sum(c.args[0].name == "fields.parquet" for c in opened.call_args_list), expected)
        self.assertEqual(*cases)
        self.assertEqual(cases[0].records[0]["victim_subject"], "slot-1")
        self.assertIn("weapon GUIDs without a class", cases[0].counts)
        self.assertEqual(cases[0].counts["weapon GUIDs without a class"], 0)

    def test_split_hits_and_refuse_multiply_claimed_death(self):
        def param(key, value, bits):
            return field(damage_calls.POINT + "." + key, 100, 42, value, bits=bits, group=damage_calls.CNC,
                         object_net_guid=64)
        fields = [param("DamageDealt", 20.5, packed("f", 20.5)),
                  param("DamageDealt", 30.5, packed("f", 30.5)),
                  param("bDamageKilledTarget", True, (b"\1", 1))]
        manifest = {"players": [dict(actor_net_guid=2, character_net_guid=42, subject="slot-1")]}
        events = [event("characterDeath", 50, word1=42)]
        source = Export.open(export(self.root, fields=fields, manifest=manifest, events=events))
        hits = damage_events.build(source)
        self.assertEqual([r["damage_dealt"] for r in hits.records], [20.5, 30.5])
        self.assertEqual(hits.counts["kill feed pairs"], 1)
        self.assertEqual(hits.counts["repeated-parameter splits"], 1)
        self.assertFalse(hits.problems)
        fields.append(fields[-1])
        export(self.root, fields=fields, manifest=manifest, events=events)
        bad = damage_events.build(source)
        self.assertEqual(bad.counts["multiply claimed deaths"], 1)
        self.assertEqual(bad.counts["kill feed pairs"], 0)
        dest = self.root.parent / "hits.parquet"
        dest.write_bytes(b"previous")
        with self.assertRaises(InputError):
            write_view(self.root, view="damage_events", out=dest)
        self.assertEqual(dest.read_bytes(), b"previous")

    def test_life_change_children_require_full_wire_agreement(self):
        leaves = [ref(16), packed("f", 70), packed("f", -30), (b"\1", 1)]
        parent = field("life", bits=delta((0, list(enumerate(leaves, 10)))))
        children = [field(f"Call.LifeChangeEvents[0].{name}", bits=bits, value=value)
                    for name, bits, value in zip(damage_arrays.LIFE_KEYS, leaves, [16, 70., -30., True], strict=True)]
        def decode():
            return damage_arrays.life(parent, "Call", 9, damage_arrays.LIFE_KEYS, children)
        self.assertEqual(decode()[0]["DeltaLife"], -30)
        children[2]["value_f64"] = 1.0
        with self.assertRaises(WireError):
            decode()
        children.pop()
        with self.assertRaises(WireError):
            decode()
