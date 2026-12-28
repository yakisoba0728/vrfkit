"""Real Parquet reports with independent event and checkpoint evidence."""
from __future__ import annotations

import json
import struct

from support import TempDirTestCase, expected_source_hashes, run_cli
import tactical_fixtures as fields
import test_combat_actors as people
import test_extract_ability_outcomes as casts
from test_extract_aim_targets import load, write
from test_life_events import round_start, switch, ultimate
from wire_fixtures import CHECKPOINT_FIELD_SCHEMA, conflicting_integer_overlays, field_row

from domain_report import CHECKPOINTS
import extract_ultimate_balance as tool
from ultimate_points import ACQUIRED, ACTIVE, HELD
from wire_bits import InputError


DECL = {fields.SCORE: fields.GROUPS[fields.SCORE],
        fields.PS: {200: (ACTIVE, 451234599), 201: (HELD, 3828482062), 202: (ACQUIRED, 256783480)}}


def observed(row, ms):
    return dict(row, channel_index=4, time_ms=ms, packet_id=ms//100+10)


def counter(name, value, ms=1000):
    h = 201 if name == HELD else 202
    raw = struct.pack("<i", value)
    return observed(fields.row(name, DECL[fields.PS][h][1], raw, h=h, group=fields.PS, who=30, value_i64=value), ms)


def balances():
    return [counter(HELD, 4), counter(ACQUIRED, 4), observed(fields.score(35), 1800),
            observed(fields.active(), 2010), counter(ACQUIRED, 12, 2010), counter(HELD, 0, 2020),
            observed(fields.active(False), 2300)]


def fixture(root, *, rows=None, actors=None, events=None, outer=30, saved=None, copies=1):
    source = [*casts.game_rows(), *(casts.health.inputs()[:2] if actors is None else actors),
              *(balances() if rows is None else rows)]
    feed = [round_start(125, 0), *([switch(1900), ultimate(2000, 20)] if events is None else events)]
    export = casts.fixture(root, sorted(source, key=lambda r: r["time_ms"]),
                           events=[{"time2": e["time1"], **e} for e in feed],
                           declared=DECL, registry={32: ("PlayerScoreComponent", outer)})
    if saved is None:
        return export
    where = dict(checkpoint_index=1, checkpoint_id="snap")
    write(export, "checkpoint_fields", [dict(r, **where, packet_id=2) for r in saved] * copies,
          CHECKPOINT_FIELD_SCHEMA)
    write(export, "checkpoint_actors", [dict(people.PATHS[30], **where, time_ms=1, packet_id=1)])
    write(export, "checkpoint_net_guids", [dict(where, net_guid=32, path="PlayerScoreComponent", outer_net_guid=30)])
    groups, members = [], []
    for i, (path, declarations) in enumerate(DECL.items()):
        groups.append(dict(where, ordinal=i, group_path=path, path_name_index=i, declared_slots=max(declarations)+1))
        members.extend(dict(where, group_ordinal=i, path_name_index=i, handle=h,
                            rendered_name=name, compatible_checksum=crc) for h, (name, crc) in declarations.items())
    write(export, "checkpoint_export_groups", groups)
    write(export, "checkpoint_export_fields", members)
    return export


class ReportTests(TempDirTestCase):
    def report(self, src, *, saved=False, expected=0):
        dst = src.parent / "report"
        args = ["--with-checkpoints"] if saved else []
        code, out, err = run_cli(tool.main, "--export-dir", src, "--out-dir", dst, *args)
        self.assertEqual((code, err), (expected, ""), out)
        doc = json.loads((dst / "receipt.json").read_bytes())
        self.assertEqual(doc["counts"]["rejected"], sum(doc["rejection_reasons"].values()))
        self.assertEqual(doc["with_checkpoints"], saved)
        self.assertEqual(set(doc["input_sha256_before"]), set(tool.INPUTS + (CHECKPOINTS if saved else ())))
        self.assertEqual(doc["input_sha256_before"], doc["input_sha256_after"])
        self.assertEqual(set(doc["output_sha256"]), {f"{name}.ndjson" for name in tool.OUTPUTS})
        self.assertEqual(list(map(json.loads, out.splitlines())),
                         [doc[k] for k in ("counts", "rejection_reasons", "main_fields", "saved_fields")])
        return dst, doc

    def test_step_totals_and_independent_evidence_are_auditable(self):
        dst, doc = self.report(fixture(self.tmp()))
        self.assertEqual(doc["source_sha256"], expected_source_hashes(tool.__file__))
        self.assertEqual(doc["main_fields"], {HELD: 2, ACQUIRED: 2, ACTIVE: 2, "Score": 1})
        self.assertEqual(doc["saved_fields"], dict.fromkeys(tool.MEASURES, 0))
        counts = doc["counts"]
        self.assertEqual([counts[n] for n in ("grants", "removed", "last_held", "players")], [12, 12, 0, 1])
        self.assertEqual([counts[n] for n in ("first_write_grants", "first_write_removed",
                                              "first_write_baselines", "first_write_rejected")], [8, 12, 1, 0])
        initial, second, _ = load(dst, "balances")
        self.assertEqual(initial["basis"], "conditional_zero")
        self.assertIsNone(initial["first_write"]["grant"])
        self.assertEqual(second["first_write"]["grant"], 8)
        self.assertEqual([counts[n] for n in ("first_pairs", "held_only", "acquired_only", "half_near_switch",
                                              "decrease_within_50", "true_within_50", "flag_within_500")], [1]*7)
        use, = load(dst, "uses")
        self.assertEqual((use["character_net_guid"], use["player_state_net_guid"], use["phase"]), (20, 30, 4))
        self.assertFalse(use["minus_2s"]["corroborated"])
        self.assertFalse(use["plus_2s"]["corroborated"])
        run, = load(dst, "spans")
        self.assertEqual((run["start_ms"], run["end_ms"], run["event_row_ordinals"]), (2010, 2300, [2]))
        self.assertEqual(run["active_event_row_ordinals"], [])
        self.assertEqual(use["within_500"]["held_decrease_window_ms"], 50)
        self.assertEqual(load(dst, "snapshots"), [])
        writes = load(dst, "writes")
        self.assertEqual(len(writes), 7)
        self.assertTrue(all("raw_bits" not in row for row in writes))
        self.assertEqual([writes[3]["physical_row_ordinal"]], use["evidence"]["true_row_ordinals"])
        self.assertEqual([writes[5]["physical_row_ordinal"]], use["evidence"]["held_decrease_row_ordinals"])

    def test_saved_values_use_local_coordinates_and_component_and_never_shift_frame_time(self):
        saved = [dict(r, time_ms=2010) for r in (balances()[0], *balances()[2:5])]
        dst, doc = self.report(fixture(self.tmp(), saved=saved), saved=True)
        self.assertEqual(doc["saved_fields"], dict.fromkeys(tool.MEASURES, 1))
        self.assertEqual(doc["counts"]["cp_exact"], 4)
        self.assertEqual({r["time_ms"] for r in load(dst, "snapshots")}, {2010})
        saved = [counter(HELD, 0, 2019), counter(ACQUIRED, 7, 2019)]
        dst, doc = self.report(fixture(self.tmp(), saved=saved), saved=True, expected=1)
        a, b = load(dst, "snapshots")
        self.assertEqual((a["result"], a["time_ms"], a["through_equal"]), ("cp_next_one", 2019, False))
        self.assertEqual(b["result"], "cp_gap")
        self.assertEqual(doc["rejection_reasons"], {"cp_gap": 1})

    def test_duplicate_snapshot_members_do_not_resolve_to_the_same_prior_write(self):
        src = fixture(self.tmp(), saved=[counter(HELD, 4)], copies=2)
        _, report = self.report(src, saved=True, expected=1)
        self.assertEqual(report["rejection_reasons"], {"cp_duplicate": 2})
        self.assertFalse(report["counts"]["cp_exact"])

    def test_gaps_and_damaged_names_cannot_hide_between_valid_balances(self):
        a, b, score, flag, *rest = balances()
        gap = field_row(field_name="Other", time_ms=a["time_ms"])
        bad = dict(flag, field_name="Renamed")
        dst, doc = self.report(fixture(self.tmp(), rows=[a, gap, b, score, bad, *rest]), expected=1)
        self.assertEqual(doc["rejection_reasons"]["nonadjacent_pair"], 1)
        self.assertEqual(doc["counts"]["unmatched_event"], 1)
        self.assertEqual(doc["counts"]["grants"], 0)
        self.assertFalse(load(dst, "spans"))
        self.assertEqual(load(dst, "writes")[3]["field_name"], ACTIVE)

    def test_negative_out_of_band_and_overlay_conflicts_are_retained_as_failures(self):
        data = [counter(HELD, -1), counter(ACQUIRED, 0), counter(HELD, 10, 1300)]
        data.extend(dict(r, time_ms=1400+i) for i, r in enumerate(conflicting_integer_overlays(counter(HELD, 1))))
        dst, doc = self.report(fixture(self.tmp(), rows=data), expected=1)
        self.assertEqual(doc["rejection_reasons"]["ultimate_range"], 3)
        self.assertEqual(doc["rejection_reasons"]["typed_disagreement"], len(data)-3)
        self.assertEqual([r["value"] for r in load(dst, "writes")[:3]], [-1, 0, 10])
        self.assertEqual(doc["counts"]["balances"], len(data)-1)
        self.assertEqual(doc["counts"]["players"], 0)

    def test_invalid_declaration_owner_projection_or_clock_stops_comparison(self):
        src = fixture(self.tmp())
        roster = tool.combat_stream.roster(src)
        row = counter(HELD, 1)
        for edit in (dict(channel_index=7), dict(actor_net_guid=90), dict(handle=201.0), dict(object_net_guid=32),
                     dict(compatible_checksum=1), dict(bit_count=31), dict(value_i64=2),
                     dict(checkpoint_index=0), dict(group_path=fields.SCORE)):
            actual = tool._record(roster, 0, dict(row, **edit))
            self.assertNotEqual(actual["status"], "decoded", edit)
        with self.assertRaises(InputError):
            tool._record(roster, 0, dict(row, time_ms=None))
        roster.declared[fields.PS].pop(201)
        self.assertEqual(tool._record(roster, 1, row)["status"], "field_identity")
        _, doc = self.report(fixture(self.tmp(), outer=90), expected=1)
        self.assertEqual(doc["rejection_reasons"], {"score_owner": 1})

    def test_regressed_score_or_colliding_times_are_visible(self):
        data = [observed(fields.score(value), t) for value, t in ((15, 1000), (10, 1300), (20, 1300))]
        _, doc = self.report(fixture(self.tmp(), rows=data), expected=1)
        self.assertEqual(doc["rejection_reasons"], {"score_not_increasing": 1, "timestamp_collision": 1})

    def test_event_binding_requires_an_earlier_pair_and_only_identical_retransmissions(self):
        def tied(actor, prop, value):
            return people.row(actor, prop, value, 100, 12)

        spawn, link = tied(30, tool.SPAWN, 20), tied(20, "PlayerState", 30)
        rows = [dict(spawn, time_ms=50), dict(link, time_ms=50)]
        expected = dict(player_state_net_guid=30, player_state_row_ordinal=1, spawn_row_ordinal=0)
        for extra in ([], [spawn], [link, spawn, link]):
            self.assertEqual(tool._state_at(people.read(rows + extra)[0], 20, 100), expected)
        foreign = tied(90, tool.SPAWN, 20)
        for writes in ([spawn, link], [rows[0], link], [rows[1], spawn],
                       [*rows, tied(20, "PlayerState", 90), link], [*rows, tied(30, tool.SPAWN, 0), spawn],
                       [*rows, foreign, tied(90, tool.SPAWN, 80)], [*rows, tied(20, "PlayerState", 90), foreign]):
            self.assertIsNone(tool._state_at(people.read(writes)[0], 20, 100))

    def test_body_requires_unique_live_reciprocal_evidence_through_event_time(self):
        spawn, link = casts.health.inputs()[:2]
        for links in ([spawn], [link], [spawn, dict(link, time_ms=2001)], [spawn, link, people.row(90, tool.SPAWN, 20)],
                      [spawn, link, dict(spawn, field_name="Renamed", time_ms=100, packet_id=6)],
                      [spawn, link, dict(link, field_name="Renamed", time_ms=100, packet_id=6)]):
            with self.subTest(links=links):
                dst, doc = self.report(fixture(self.tmp(), actors=links), expected=1)
                self.assertEqual(doc["rejection_reasons"], {"ultimate_body": 1})
                self.assertNotIn("evidence", load(dst, "uses")[0])
                self.assertEqual(doc["counts"]["closed_without_event"], 1)

    def test_malformed_use_is_kept_without_grant_or_flag_attribution(self):
        event = ultimate(2000, 20)
        bad = [dict(event, time2=2001), dict(event, group="Other"), dict(event, word0=80)]
        dst, doc = self.report(fixture(self.tmp(), events=bad), expected=1)
        self.assertEqual(doc["rejection_reasons"], {"payload_time": 1, "payload_group": 1, "payload_words": 1})
        self.assertEqual(doc["counts"]["uses"], 3)
        self.assertFalse(doc["counts"]["flag_within_500"])
        self.assertEqual(load(dst, "spans")[0]["event_row_ordinals"], [])

    def test_repeated_payload_at_one_clock_is_not_an_independent_debit(self):
        src = fixture(self.tmp(), events=[ultimate(2000, 20), switch(2000), ultimate(2000, 20)])
        dst, doc = self.report(src)
        counts = doc["counts"]
        self.assertEqual([counts[k] for k in ("uses", "distinct_payloads", "repeated_payloads")], [2, 1, 1])
        self.assertEqual(counts["repeated_debit"], 1)
        self.assertEqual(counts["distinct_payload_repeated_debit"], 0)
        self.assertEqual(load(dst, "spans")[0]["event_row_ordinals"], [1, 3])
        self.assertEqual([r["first_payload_row_ordinal"] for r in load(dst, "uses")], [1, 1])

    def test_partial_phase_or_disordered_link_does_not_publish(self):
        spawn, link = casts.health.inputs()[:2]
        for record in (dict(spawn, time_ms=100, packet_id=1),
                       dict(casts.game_rows()[1], field_name="Renamed", time_ms=100)):
            src = fixture(self.tmp(), actors=[spawn, link, record])
            dst = src.parent / "report"
            code, out, errors = run_cli(tool.main, "--export-dir", src, "--out-dir", dst)
            self.assertEqual((code, out), (1, ""))
            self.assertNotIn(str(src), errors)
            self.assertFalse(dst.exists())
