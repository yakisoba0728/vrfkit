"""Independent report and game-state evidence for resurrection."""
from __future__ import annotations

import pyarrow as pa
import pyarrow.parquet as pq

import support
from life_fixtures import RAISE, roster
import life_reports as rep
from test_combat_reports import actor, round_start
from wire_bits import InputError
from wire_fixtures import FIELD_SCHEMA, field_row


def setup(*, index=2, number=2, caster=10, report=1, omit=0):
    r = roster()
    rows, decl = round_start(index=index, number=number, resurrector=caster, report=report, omit=omit)
    r.declared.update(decl)
    r.actors.opens[50] = dict(actor(50), physical_row_ordinal=5)
    r.history[50, "Owner"] = [(6, 40, 6, 62)]
    r.history[140, "Owner"] = [(7, 45, 7, 62)]
    return r, [dict(q, actor_net_guid=50, time_ms=250, packet_id=18) for q in rows]


def call(t=250, who=10, victim=140):
    return dict(time_ms=t, last_row_ordinal=16, packet_id=17, caster={"player_state_net_guid": who},
                target={"player_state_net_guid": victim}, function=RAISE)


class ReportTests(support.TempDirTestCase):
    def read(self, r, rows, times=None):
        out = self.tmp()
        blank = field_row(group_path="other", field_name="unrelated", packet_id=17, time_ms=240)
        pq.write_table(pa.Table.from_pylist([blank]*20+rows, schema=FIELD_SCHEMA), out/"fields.parquet",
                       row_group_size=7)
        return list(rep.read(out, r, {250} if times is None else times))

    def test_null_report_clock_is_input_error(self):
        r, rows = setup()
        route = field_row(group_path=rep.reports.GROUP, handle=98, field_name="unrelated", packet_id=17)
        for name, base, times in (
            ("mixed", rows + [route], None),
            ("single", [route], set()),
            ("parent_packet", [dict(rows[-1], packet_id=None)], None),
        ):
            with self.subTest(name), self.assert_parquet_error(InputError):
                self.read(r, base, times)

    def test_round_number_and_resolution_both_matter(self):
        r, rows = setup(index=1, number=2, report=2)
        record, = self.read(r, rows)
        self.assertEqual(record["status"], "decoded")
        self.assertEqual(record["first_row_ordinal"], 20)
        self.assertEqual(record["last_row_ordinal"], 20+len(rows)-1)
        self.assertEqual(record["reporter"]["player_state_net_guid"], 140)
        self.assertEqual(record["round_index"], 1)
        self.assertEqual(record["round_number"], 2)
        self.assertEqual(record["report_index"], 2)
        self.assertEqual(record["resurrector_player_state_net_guid"], 10)
        self.assertEqual(record["resurrector_row_ordinal"], 26)
        self.assertEqual(record["round_row_ordinal"], 21)
        self.assertEqual(rep.matches([record], call(), 2), [record["resurrector_row_ordinal"]])
        for q, n in ((call(), 1), (call(who=140), 2), (call(victim=10), 2), (call(251), 2),
                     (dict(call(), packet_id=18), 2), (dict(call(), last_row_ordinal=20), 2)):
            self.assertEqual(rep.matches([record], q, n), [])

    def test_null_index_one_is_not_a_revive(self):
        r, rows = setup(caster=0)
        record, = self.read(r, [dict(row, time_ms=500) for row in rows])
        self.assertEqual(record["resurrector_player_state_net_guid"], 0)
        self.assertEqual(rep.matches([record], call(500), 2), [])
        r, rows = setup(caster=0, report=0)
        self.assertEqual(self.read(r, rows), [])

    def test_missing_reporter_or_explicit_round(self):
        r, rows = setup(omit=5)
        record, = self.read(r, rows)
        self.assertIsNone(record["round_number"])
        self.assertEqual(rep.matches([record], call(), 2), [])
        r, rows = setup()
        r.history[50, "Owner"].append((16, 220, 15, 64))
        record, = self.read(r, rows)
        self.assertIsNone(record["reporter"])
        self.assertEqual(rep.matches([record], call(), 2), [])

    def test_corrupt_ancestor_or_child_is_visible_and_redacted(self):
        for index in (1, -1):
            r, rows = setup()
            rows[index].update(raw_bits=b"private", bit_count=56)
            record, = self.read(r, rows)
            self.assertNotEqual(record["status"], "decoded")
            self.assertNotIn("private", str(record))
            self.assertNotIn("raw_bits_hex", str(record))
            self.assertEqual(rep.matches([record], call(), 2), [])

    def test_multiple_matches_keep_physical_order_and_strict_bounds(self):
        r, rows = setup()
        record, = self.read(r, rows)
        candidates = [dict(record, resurrector_row_ordinal=o, packet_id=p, first_row_ordinal=f)
                      for o, p, f in ((40, 19, 30), (35, 18, 17), (30, 18, 16), (25, 17, 16), (20, 18, 20))]
        candidates.insert(1, dict(record, status="event_fields", resurrector_row_ordinal=99))
        candidates.append(dict(record, resurrector_row_ordinal=98, time_ms=None))
        self.assertEqual(rep.matches(candidates, call(), 2), [40, 35, 20])
        self.assertEqual(rep.matches([dict(record, resurrector_row_ordinal=7)], call(), 2), [7])
