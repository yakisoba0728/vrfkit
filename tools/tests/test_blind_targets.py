"""A blind can land on a player's pawn while their own body stays clear."""
from __future__ import annotations

import unittest

import pyarrow as pa
import pyarrow.parquet as pq

from ability_stream import Stream
from blind_targets import compare, departure
from effect_participants import Participants
from resource_respawns import BodySignals
import support
import test_controlled_pawns as f
from test_effect_participants import participants
from test_resource_respawns import respawn, setup
import test_team_state as team
from wire_fixtures import FIELD_SCHEMA, field_row


def entry(actor=40, i=50, **changes):
    return dict(f.clock(i), actor_net_guid=actor, first_parent_ordinal=i, checkpoint_index=None,
                invalidated_at=None, end={"parent_row_ordinal": 66, "time_ms": 180, "packet_id": 16}) | changes


def source(h, a=40):
    return {"instigator_net_guid": a, "body": h.find(a, f.clock(50), 50)["body"]}


class Relations(unittest.TestCase):
    def test_direct_and_controlled_targets(self):
        h = participants()
        own = source(h)
        self.assertEqual(compare(h, entry(), own)["relation"], "self")
        hit = compare(h, entry(44), own)
        self.assertEqual(hit["relation"], "enemy")
        self.assertEqual(hit["caster"]["assignment"]["team"]["name"], "Red")
        self.assertEqual(hit["target"]["body"]["character_net_guid"], 44)
        controlled = compare(h, entry(60), own)
        self.assertIsNone(controlled["relation"])
        self.assertEqual(controlled["target"]["controlled_pawn"]["pawn_net_guid"], 60)
        self.assertEqual(controlled["target"]["body"]["character_net_guid"], 40)
        self.assertIsNone(compare(h, entry(60), source(h, 44))["relation"])
        self.assertIsNone(compare(h, entry(38), own)["target"])
        self.assertIsNone(compare(h, entry(44), None)["relation"])
        self.assertIsNotNone(compare(h, entry(44), None)["target"])
        self.assertIsNone(compare(h, entry(44), source(h, 60))["caster"])
        self.assertIsNone(compare(h, entry(44), {**own, "instigator_net_guid": 44})["caster"])

    def test_scope_and_prior_evidence(self):
        h = participants()
        s = source(h)
        self.assertIsNone(compare(h, entry(checkpoint_index=0), s))
        self.assertIsNone(compare(h, entry(invalidated_at=81), s))
        h.roster.observe(50, f.row(20, f.BODY, 0, 50))
        self.assertEqual(compare(h, entry(44), s)["relation"], "enemy")
        self.assertIsNone(compare(h, entry(44, 51), s)["caster"])
        h.roster.observe(52, f.row(20, f.BODY, 40, 52))
        self.assertIsNone(compare(h, entry(44, 53), s)["caster"])
        h = participants()
        h.teams.observe(50, team.code(0, actor=24) | f.clock(50))
        self.assertIsNone(compare(h, entry(44, 51), s)["relation"])

    def test_team_component_and_game_identity(self):
        h = participants()
        s = source(h)
        a, b = (h.find(who, f.clock(50), 50) for who in (40, 44))
        h.find = lambda who, row, i: {40: a, 44: b}[who]
        b["assignment"] = a["assignment"].copy()
        self.assertEqual(compare(h, entry(44), s)["relation"], "ally")
        b["assignment"]["team"] = dict(a["assignment"]["team"], game_state_net_guid=600)
        self.assertIsNone(compare(h, entry(44), s)["relation"])
        b["assignment"] = None
        self.assertIsNone(compare(h, entry(44), s)["relation"])
        a["assignment"] = None
        self.assertIsNone(compare(h, entry(), s)["relation"])

    def test_departure_reports_the_order_of_the_inventory_write(self):
        signals = BodySignals(setup())
        signals.observe(8, respawn(70, 0, 9))
        signals.observe(62, respawn())
        e = entry(100)
        result = departure(e, signals)
        self.assertTrue(result["advanced"])
        self.assertTrue(result["before_departure"])
        self.assertEqual(result["respawn_rows"], [62])
        for key, value in (("packet_id", 11), ("parent_row_ordinal", 62)):
            changed = dict(e, end={**e["end"], key: value})
            self.assertFalse(departure(changed, signals)["before_departure"])
        for change in (dict(checkpoint_index=0), dict(invalidated_at=80), dict(end=None), dict(actor_net_guid=150)):
            self.assertIsNone(departure(e | change, signals))
        signals.observe(63, respawn(180, 2, 13))
        self.assertIsNone(departure(e, signals)["before_departure"])
        self.assertIsNone(departure(entry(300), signals)["before_departure"])


class ParticipantStream(support.TempDirTestCase):
    def test_controlled_references_and_team_evidence_share_the_original_ordinal(self):
        export = self.tmp()
        r = f.prepare(omit=range(33)).roster
        r.registry.update(team.REG)
        for group, fields in team.schema().items():
            r.declared.setdefault(group, {}).update(fields)
        people = Participants(r, team.reader())
        stream = Stream(r, people=people)
        self.assertIs(stream.pawns, people.pawns)
        rows = [field_row(field_name="ignore", group_path="other"), team.code(0) | f.clock(9),
                f.row(20, f.OWNER, 12, 9), f.row(40, f.OWNER, 12, 10), f.row(20, f.BODY, 40, 11),
                f.row(40, f.PS, 20, 12), f.row(60, f.OWNER, 12, 30), f.row(60, f.INST, 40, 31),
                f.row(60, f.PS, 20, 32), team.cell(team.BASE, 20, 120, team.number(3)),
                team.cell(team.INFO, 14, 130, team.guid(120)),
                team.cell(team.STATE, 26, 20, team.guid(120))]
        pq.write_table(pa.Table.from_pylist(rows, schema=FIELD_SCHEMA), export / "fields.parquet", row_group_size=2)
        got = list(stream.records(export))
        self.assertEqual([(name, r["physical_row_ordinal"]) for name, r in got],
                         [("teams", 1)] + [("references", i) for i in range(2, 9)]
                         + [("teams", 9), ("teams", 10), ("teams", 11)])
        self.assertTrue(all(r["status"] == "decoded" for _, r in got))
        self.assertEqual(people.find(60, f.clock(50), 20)["assignment"]["code_row_ordinal"], 1)
        self.assertIsNone(people.find(60, f.clock(50), 8))
        standard = Stream(f.prepare(omit=range(33)).roster)
        self.assertEqual([r["physical_row_ordinal"] for _, r in standard.records(export)], [2, 4, 5])
