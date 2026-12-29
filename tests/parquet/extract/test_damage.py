from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

import pyarrow.parquet as pq

from tests.support.evidence import delta, event, export, field, packed, ref
from vrfkit_tools.extract import damage_events, write_view
from vrfkit_tools.parquet import Export, damage_arrays, damage_calls, player_identity
from vrfkit_tools.wire import InputError, WireError


class DamageTests(unittest.TestCase):
    def setUp(self):
        tmp = TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name) / "export"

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
