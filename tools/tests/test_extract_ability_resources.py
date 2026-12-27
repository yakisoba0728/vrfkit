"""Run the resource command on synthetic main and checkpoint populations."""
from __future__ import annotations

from contextlib import contextmanager
import io
import json
import struct
from unittest import mock

import pyarrow as pa
import pyarrow.parquet as pq

from support import TempDirTestCase, expected_source_hashes, run_cli
from form_fixtures import Scene
import test_ability_resources as fields
import test_combat_actors as people
import test_extract_ability_outcomes as views
from test_extract_aim_targets import load, write
import test_health_sources as actors
import test_phase_samples as clocks
from test_resource_links import death
from test_resource_respawns import CRC, INVENTORY, actor as body_actor, respawn, ultimate
from wire_bits import InputError, WireError
from wire_fixtures import CHECKPOINT_FIELD_SCHEMA, FIELD_SCHEMA, field_row
import extract_ability_resources as tool

SLOTS = {fields.EQUIP: (402, "EquipmentCharge"), fields.COOL: (404, "Comp_Ability_CooldownComponent"),
         fields.SIGNATURE: (406, "SignatureAbilityResource")}


def data(group, h, value, t, p):
    return fields.value(group, h, value, obj=SLOTS[group][0], actor_net_guid=210,
                        time_ms=t, packet_id=p, channel_index=105)


def sequence():
    rows = views.sequence()
    rows.extend([data(fields.EQUIP, 2, 1, 600, 14), data(fields.COOL, 2, 20., 600, 14),
                 data(fields.EQUIP, 2, 0, 1750, 15), data(fields.COOL, 3, 79.75, 1750, 15),
                 data(fields.COOL, 4, True, 1750, 15),
                 clocks.row(1750, 1.25, packet_id=16), clocks.row(1750, 79.75, h=21, packet_id=16),
                 data(fields.SIGNATURE, 9, 1, 2100, 31), people.row(30, "AggregateKills", 1, 2100, 32),
                 data(fields.EQUIP, 2, 1, 21749, 55), data(fields.COOL, 4, False, 21749, 55)])
    return sorted(rows, key=lambda r: (r["time_ms"], r["packet_id"]))


def fixture(root, rows, *, events=None, extra=(), declared=None, registry=None):
    return views.fixture(root, rows, events=events or [views.inv.event(125), death(2092, who=20)],
                         extra=extra,
                         registry={**people.REGISTRY, **{n: (p, 210) for n, p in SLOTS.values()},
                                   **(registry or {})},
                         declared={**fields.DECLARED, **(declared or {})})


def smonk_fixture(root, rows, *, events=None):
    return fixture(root, rows, events=events, extra=(body_actor(300),),
                   declared={INVENTORY: {24: ("RespawnNumber", CRC)}},
                   registry={302: ("InventoryComponent", 300)})


def checkpoint_tables(rows, broken=None):
    tables = {k: [] for k in ("fields", "net_guids", "actors", "export_groups", "export_fields")}
    gap = field_row(field_name="other", group_path="other")
    for k in (0, 1):
        point = dict(checkpoint_index=k, checkpoint_id="same")
        ms = 1750 if k == 0 else 21750
        tables["actors"].append(dict(actors.OPEN[210], **point, channel_index=8, packet_id=1, time_ms=ms))
        saved = {}
        for r in rows:
            if r["time_ms"] <= ms and r["group_path"] in SLOTS:
                saved[r["group_path"], r["handle"]] = r
        tables["fields"].append(dict(gap, **point))
        for r in saved.values():
            tables["fields"].append(dict(r, **point, channel_index=8, packet_id=1, time_ms=ms))
        for n, (group, (obj, path)) in enumerate(SLOTS.items()):
            tables["net_guids"].append(dict(point, net_guid=obj, path=path, outer_net_guid=210))
            tables["export_groups"].append(dict(point, ordinal=n, group_path=group, path_name_index=n+4, declared_slots=11))
            for h, (name, crc) in fields.DECLARED[group].items():
                tables["export_fields"].append(dict(point, group_ordinal=n, path_name_index=n+4, handle=h,
                                                    rendered_name=name, compatible_checksum=crc))
    if broken == "missing":
        del tables["fields"][1]
    elif broken == "missing_all":
        tables["fields"] = [r for r in tables["fields"] if r["group_path"] == "other"]
    elif broken == "duplicate":
        tables["fields"].insert(1, tables["fields"][1])
    elif broken == "bits":
        tables["fields"][1].update(value_i64=1, raw_bits=b"\1\0\0\0")
    elif broken:
        name, index, changes = broken
        tables[name][index].update(changes)
    return tables


def checkpoints(src, rows):
    for name, vals in checkpoint_tables(rows).items():
        write(src, "checkpoint_" + name, vals, CHECKPOINT_FIELD_SCHEMA if name == "fields" else None)


@contextmanager
def changed_checkpoint(src, rows, mutation):
    """Isolate each corruption while reusing the unaffected Parquet tables."""
    key = mutation[0] if isinstance(mutation, tuple) else "fields"
    name = "checkpoint_" + key
    path = src / (name + ".parquet")
    original = path.read_bytes()
    try:
        write(src, name, checkpoint_tables(rows, mutation)[key], CHECKPOINT_FIELD_SCHEMA if key == "fields" else None)
        yield
    finally:
        path.write_bytes(original)


class Extract(TempDirTestCase):
    def report(self, rows, *, saved=False, code=0):
        root = self.tmp()
        src = fixture(root, rows)
        if saved:
            checkpoints(src, rows)
        return self.run_report(src, root / "results", saved=saved, code=code)

    def run_report(self, src, out, *, saved, code):
        args = ["--export-dir", src, "--out-dir", out]
        if saved:
            args.append("--with-checkpoints")
        ret, stdout, stderr = run_cli(tool.main, *args)
        self.assertEqual((ret, stderr), (code, ""))
        doc = json.loads((out / "receipt.json").read_bytes())
        self.assertEqual(doc["schema_version"], 1)
        self.assertEqual(doc["replay_build"], fields.BUILD)
        self.assertIs(doc["with_checkpoints"], saved)
        self.assertEqual(doc["timing_window_ms"], 32)
        self.assertEqual(doc["death_window_ms"], 50)
        self.assertEqual(doc["counts"]["rejected"], sum(doc["rejection_reasons"].values()))
        self.assertEqual(list(map(json.loads, stdout.splitlines())), [doc["counts"], doc["rejection_reasons"]])
        self.assertEqual(doc["input_sha256_before"], doc["input_sha256_after"])
        expected = ["manifest.json", "net_guids.parquet", "actors.parquet", "fields.parquet", "events.parquet"]
        if saved:
            expected.extend("checkpoint_" + v + ".parquet" for v in
                            ("actors", "net_guids", "fields", "export_groups", "export_fields"))
        self.assertEqual(set(doc["input_sha256_before"]), set(expected))
        self.assertEqual(doc["source_sha256"], expected_source_hashes(tool.__file__))
        self.assertTrue({"extract_ability_resources.py", "resource_history.py", "resource_intervals.py",
                         "resource_timing.py", "resource_links.py", "resource_stream.py", "ability_resources.py",
                         "resource_forms.py", "resource_boundaries.py", "resource_respawns.py",
                         "ability_views.py", "ability_updates.py", "ability_stream.py", "charge_fields.py",
                         "combat_scores.py", "phase_samples.py", "reload_evidence.py"} <= set(tool.SOURCES))
        self.assertEqual(set(doc["output_sha256"]), {n + ".ndjson" for n in
                         ("resources", "snapshots", "missing", "owners", "scores", "deaths", "rounds",
                          "references", "inventory", "phases", "clocks", "updates", "casts", "placements",
                          "comparisons", "spending", "cooldowns", "respawns", "ultimates", "smoke_limits", "post_death")})
        for path in out.iterdir():
            b = path.read_bytes()
            for account in (people.ONE, people.TWO):
                self.assertNotIn(account.encode(), b)
                self.assertNotIn(account.encode().hex().encode(), b)
                self.assertNotIn(views.sha(account.encode()).encode(), b)
            if path.suffix == ".ndjson":
                self.assertEqual(doc["output_sha256"][path.name], views.sha(b))
                self.assertEqual(doc["counts"][path.stem], len(b.splitlines()))
        return out, doc

    def test_placement_tracks_identical_rewrites_and_clears_without_retiming(self):
        rows = sequence()
        initial = next(i for i, r in enumerate(rows) if r["handle"] == 10 and r["time_ms"] == 2100)
        parent = next(i for i, r in enumerate(rows) if r["handle"] == 2 and r["time_ms"] == 2100)
        parents, children = [parent], [initial]
        for j, point in enumerate(((6., 5., 0.), (6., 5., 0.), (), None)):
            at = dict(time_ms=22000+j*8, packet_id=60+j)
            if not point:
                # Size one without writes retains the point. Size zero clears it.
                change = (9, 24, b"\x02\0\0" if point == () else bytes(3))
                rows.append(dict(rows[initial-1], **at, bit_count=24, raw_bits=change[2]))
            else:
                raw = struct.pack("<ddd", *point)
                change = views.casts.nest(9, [(10, 192, raw)])
                rows.append(dict(rows[initial-1], **at, bit_count=change[1], raw_bits=change[2]))
                children.append(len(rows))
                rows.append(dict(rows[initial], **at, value_str=str(point), raw_bits=raw))
            _, width, data = views.casts.nest(2, [change])
            if point != ():
                parents.append(len(rows))
            rows.append(dict(rows[parent], **at, bit_count=width, raw_bits=data))
        output, doc = self.report(rows)
        self.assertEqual(doc["counts"]["placements"], 4)
        writes = load(output, "placements")
        self.assertEqual([q["time_ms"] for q in writes], [2100, 22000, 22008, 22024])
        self.assertEqual([q["packet_id"] for q in writes], [30, 60, 61, 63])
        self.assertEqual([q["parent_row_ordinal"] for q in writes], parents)
        self.assertEqual([q["previous_placement_parent"] for q in writes], [None, *parents[:-1]])
        self.assertEqual([q["effect_locations"] for q in writes],
                         [[{"row_ordinal": i, "point": point}] for i, point in
                          zip(children, [[2., 3., 4.], [6., 5., 0.], [6., 5., 0.]], strict=True)] + [[]])
        for q in writes:
            self.assertEqual((q["cast_index"], q["cast_location_row"], q["cast_location"]),
                             (0, initial-2, [9., -2., 0.]))
            self.assertNotIn("player", q)
        self.assertEqual(load(output, "casts")[0]["values"]["effect_locations"], [])

    def test_placements_follow_cast_index_and_origin_not_array_position(self):
        previous = {}

        def observe(index, ordinal, parent):
            frame = dict(cast_index=index, position=0, parent_row_ordinal=parent,
                         values=dict(source_rows={"cast_location": ordinal}, cast_location=(3., 2., 1.),
                                     effect_locations=[]))
            return list(tool.placements(previous, dict(packet_id=parent, time_ms=parent*8), [frame]))

        first, = observe(1, 7, 10)
        self.assertIsNone(first["previous_placement_parent"])
        second, = observe(3, 17, 20)
        self.assertIsNone(second["previous_placement_parent"])
        self.assertEqual(second["cast_index"], 3)
        self.assertEqual(observe(1, 7, 25), [])
        rewrite, = observe(1, 27, 30)
        self.assertEqual(rewrite["previous_placement_parent"], 10)
        self.assertEqual(rewrite["cast_location_row"], 27)

    def test_delay_signature_and_cooldown_across_row_groups(self):
        rows = sequence()
        output, doc = self.report(rows)
        n = doc["counts"]
        self.assertEqual((n["resources"], n["comparisons"], n["snapshots"], n["missing"]), (8, 4, 0, 0))
        self.assertEqual((n["owners"], n["scores"], n["deaths"], n["casts"]), (1, 1, 1, 1))
        self.assertEqual((n["spending"], n["observed_cast"], n["phase_cast"], n["buy_end_cast"]), (1, 0, 1, 1))
        self.assertEqual((n["shifted_observed_cast"], n["shifted_phase_cast"], n["shifted_buy_end_cast"]), (0, 0, 0))
        self.assertEqual((n["signature_rows"], n["signature_with_score"], n["signature_with_death"]), (1, 1, 1))
        self.assertEqual((n["cooldowns"], n["cooldown_gains"], n["shifted_cooldown_gains"]), (1, 1, 0))
        self.assertEqual((n["world_samples"], n["matching_world_samples"], n["rewrites"]), (1, 1, 0))
        self.assertEqual((n["amounts"], n["differences"], n["bound_decreases"]), (3, 2, 1))
        self.assertEqual((n["shifted_signature_with_score"], n["shifted_signature_with_death"]), (0, 0))
        self.assertEqual(n["cast_rows"], len(views.cast()) + len(views.more()))
        self.assertNotIn("player", load(output, "casts")[0]["values"])
        self.assertNotIn("effects", load(output, "casts")[0]["values"])
        for q in load(output, "resources"):
            src = rows[q["physical_row_ordinal"]]
            self.assertEqual(q["raw_bits_hex"], src["raw_bits"].hex())
            self.assertEqual(q["field_name"], src["field_name"])
        spend, = load(output, "spending")
        self.assertEqual(spend["reported_phase"], [0])
        point, = spend["observations"]
        self.assertEqual((point["observation_lag_ms"], point["reported_delta_ms"]), (350, 0.))
        self.assertTrue(point["game_elapsed"]["equal"])
        pairs = load(output, "comparisons")
        self.assertEqual(pairs[1]["inventory"]["item_net_guid"], 210)
        self.assertEqual(pairs[2]["signature"]["score_rows"], [load(output, "scores")[0]["physical_row_ordinal"]])
        self.assertEqual(pairs[2]["signature"]["deaths"][0]["lag_ms"], 8)
        cool, = load(output, "cooldowns")
        self.assertEqual(cool["duration"]["difference_ms"], -1.)
        self.assertTrue(cool["world"]["equal"])
        self.assertEqual(cool["end_amounts"][0]["difference"], 1)
        self.assertEqual(load(output, "snapshots"), [])

    def test_active_signals_overlap_counts_and_row_identity(self):
        rows = sequence()
        rows.extend([
            respawn(22000, 1, 60, actor_net_guid=300, object_net_guid=302, handle=24, channel_index=150),
            respawn(22000, 1, 61, actor_net_guid=300, object_net_guid=402, handle=24, channel_index=150),
        ])
        root = self.tmp()
        src = smonk_fixture(root, rows, events=[views.inv.event(125), death(2092, who=20),
                                                ultimate(22000, 300)])
        output, doc = self.run_report(src, root / "results", saved=False, code=1)
        counts = doc["counts"]
        self.assertEqual((counts["resources"], counts["respawns"], counts["ultimates"], counts["rejected"]),
                         (9, 2, 1, 2))
        resources, respawns = load(output, "resources"), load(output, "respawns")
        self.assertEqual([r["physical_row_ordinal"] for r in resources],
                         [30, 31, 32, 33, 34, 74, 88, 89, 91])
        self.assertEqual([r["physical_row_ordinal"] for r in respawns], [90, 91])
        self.assertEqual([r["event_row_ordinal"] for r in load(output, "ultimates")], [2])
        self.assertEqual((respawns[0]["value"], respawns[0]["difference"]), (1, None))
        self.assertEqual(resources[-1]["physical_row_ordinal"], respawns[-1]["physical_row_ordinal"])
        self.assertNotEqual(resources[-1]["status"], "decoded")
        self.assertNotEqual(respawns[-1]["status"], "decoded")

    def test_handler_precedence_with_active_signals_and_shared_rows(self):
        life = respawn(22000, 1, 60, actor_net_guid=300, object_net_guid=302, handle=24, channel_index=150)

        for invalid, error, message in (
            ({"signals"}, InputError, "fields row 90 has invalid time_ms"),
            ({"resource"}, WireError, "resource_order"),
            ({"clock"}, WireError, "game_clock_order"),
            ({"resource", "signals"}, WireError, "resource_order"),
            ({"resource", "clock"}, WireError, "game_clock_order"),
            ({"signals", "late_clock"}, WireError, "game_clock_order"),
        ):
            with self.subTest(invalid=invalid):
                rows = sequence()
                if "resource" in invalid:
                    next(r for r in rows if r["group_path"] == fields.EQUIP and r["time_ms"] == 1750)["time_ms"] = 500
                if "signals" in invalid:
                    rows.append(dict(life, time_ms=None))
                clock = next(r for r in rows if r["field_name"] == "GamePhaseElapsedTime" and r["time_ms"] == 2000)
                if "clock" in invalid:
                    clock["time_ms"] = 1500
                if "late_clock" in invalid:
                    rows.append(dict(clock, time_ms=1000, packet_id=70))
                root = self.tmp()
                src, dst = smonk_fixture(root, rows), root / "results"
                with self.assertRaisesRegex(error, f"^{message}$"):
                    tool.extract(src, dst)
                self.assertEqual(list(root.iterdir()), [src])

    def test_checkpoint_time_scope_identity_and_both_directions(self):
        output, doc = self.report(sequence(), saved=True)
        rows = load(output, "snapshots")
        self.assertEqual([r["checkpoint_index"] for r in rows], [0]*4+[1]*5)
        self.assertEqual([r["physical_row_ordinal"] for r in rows], [1, 2, 3, 4, 6, 7, 8, 9, 10])
        self.assertTrue(all(r["main"]["through_equal"] for r in rows))
        self.assertFalse(rows[0]["main"]["prior_equal"])
        self.assertEqual(doc["counts"]["matching_snapshots"], 9)
        self.assertEqual(doc["counts"]["prior_matching_snapshots"], 6)
        self.assertEqual(doc["counts"]["missing"], 0)

    def test_missing_duplicate_mutated_and_unregistered_snapshots_fail(self):
        rows = sequence()
        root = self.tmp()
        src = fixture(root, rows)
        checkpoints(src, rows)
        for i, (mutation, reason, expected) in enumerate((
                ("missing", "resource_snapshot_missing", 1), ("missing_all", "resource_snapshot_missing", 9),
                ("duplicate", "resource_snapshot_duplicate", 2), ("bits", "resource_snapshot_bits", 1),
                (("net_guids", 0, dict(outer_net_guid=212)), "resource_component", 1),
                (("actors", 0, dict(channel_index=99)), "resource_actor", 4),
                (("export_fields", 1, dict(compatible_checksum=7)), "resource_declaration", 1),
                (("fields", 1, dict(group_path="damaged")), "resource_scope", 1))):
            with self.subTest(mutation=mutation), changed_checkpoint(src, rows, mutation):
                out, doc = self.run_report(src, root / f"results-{i}", saved=True, code=1)
                self.assertEqual(doc["rejection_reasons"][reason], expected)
                if reason == "resource_snapshot_missing":
                    self.assertEqual(len(load(out, "missing")), expected)

    def test_invalid_main_witness_and_owner_never_disappear(self):
        base = sequence()
        for changes in (dict(value_i64=3), dict(group_path="wrong"), dict(object_net_guid=408)):
            rows = [dict(r) for r in base]
            q = next(r for r in rows if r["group_path"] == fields.EQUIP)
            q.update(changes)
            out, doc = self.report(rows, code=1)
            self.assertEqual(doc["counts"]["resources"], 8)
            self.assertEqual(load(out, "resources")[0]["raw_bits_hex"], q["raw_bits"].hex())
            self.assertEqual(load(out, "spending"), [])
        for key, name in (("Owner", "owners"), ("AggregateKills", "scores")):
            rows = [dict(r) for r in base]
            next(r for r in rows if r["field_name"] == key and r["actor_net_guid"] in (210, 30)
                 and (key != "Owner" or r["actor_net_guid"] == 210))["field_name"] = "wrong"
            out, doc = self.report(rows, code=1)
            self.assertEqual(doc["counts"][name], 1)
            self.assertNotEqual(load(out, name)[0]["status"], "decoded")

    def test_rejected_phase_keeps_unprojected_cast_and_resource_evidence(self):
        rows = sequence()
        next(r for r in rows if r["field_name"] == "Phase")["value_i64"] = 5
        out, doc = self.report(rows, code=1)
        self.assertEqual(doc["counts"]["rejected"], 1)
        self.assertIsNone(load(out, "casts")[0]["clock"])
        self.assertEqual(load(out, "spending")[0]["reported_phase"], [])
        self.assertIsNone(load(out, "cooldowns")[0]["world"]["equal"])
        self.assertEqual(doc["counts"]["resources"], 8)

    def test_cooldown_gain_requires_one_observed_increment(self):
        one, zero = dict(difference=1), dict(difference=0)
        self.assertTrue(tool._gain([one]))
        for rows in (None, [], [zero], [one, one], [dict(difference=-1)], [dict(difference=2)]):
            self.assertFalse(tool._gain(rows))

    def test_unused_death_name_or_bad_payload_still_reaches_validation(self):
        rows = sequence()
        for damaged in (dict(group="other"), dict(payload_tag=1), dict(group="other", payload_name="other")):
            root = self.tmp()
            src = fixture(root, rows, events=[views.inv.event(125), death(2092, who=20, **damaged)])
            doc = tool.extract(src, root / "out")
            self.assertEqual(doc["counts"]["deaths"], 1)
            self.assertEqual(doc["counts"]["signature_with_death"], 0)
            self.assertEqual(doc["counts"]["rejected"], 1)

    def test_limit_report_counts_observations_separately(self):
        s = Scene()
        s.run()
        files = {name: io.StringIO() for name in tool.OUTPUTS}
        report = tool.Report(files)
        src = self.tmp()
        fields = pa.Table.from_pylist([r for _, r in s.lives], schema=FIELD_SCHEMA)
        pq.write_table(fields, src / "fields.parquet")
        signals = tool.Signals(s.context.stream.roster)
        limits = report._forms(s.context, s.history, signals, src, [ultimate(712)])
        self.assertEqual(len(limits.forms), 1)
        expected = dict(respawns=2, ultimates=1, post_death=1, smoke_limits=2, forms_with_limit=1,
                        forms_with_death=1, restorations=1, restorations_with_life=1, restorations_with_ultimate=1,
                        matching_snapshots=0, boundary_snapshots=0, rejected=0)
        self.assertEqual({k: report.counts[k] for k in expected}, expected)
        row = json.loads(files["post_death"].getvalue())
        self.assertEqual(row["restore_signals"]["ultimate_rows"], [0])
        self.assertEqual(row["restore_signals"]["respawn_rows"], [1])
        self.assertEqual([json.loads(r)["value"] for r in files["smoke_limits"].getvalue().splitlines()], [1, 2])

    def test_dictionary_masks_preserve_kleene_nulls_for_plain_and_dictionary_columns(self):
        stream = tool.resource_stream
        group = sorted(stream.COMPONENTS)[0]
        rows = [
            (group, None, None, None, None),
            (None, None, 22, None, None),
            (None, None, 99, 210, None),
            (stream.SCORES, "other", 99, None, stream.COUNTERS[stream.KILLS][0]),
            ("other", stream.KILLS, 99, None, None),
            ("other", "Owner", 99, 210, None),
            ("other", "Owner", 99, None, None),
            ("other", None, 99, None, stream.REFERENCES["Owner"][0]),
        ]
        paths = [group, stream.SCORES, "other", None]
        names = ["Owner", stream.KILLS, "other", None]

        def encoded(values, dictionary):
            indices = [None if value is None and i % 2 == 0 else dictionary.index(value)
                       for i, value in enumerate(values)]
            return pa.DictionaryArray.from_arrays(pa.array(indices, type=pa.int32()),
                                                  pa.array(dictionary, type=pa.string()))

        for dictionary in (False, True):
            batch = pa.record_batch([
                encoded([r[0] for r in rows], paths) if dictionary else pa.array([r[0] for r in rows], type=pa.string()),
                encoded([r[1] for r in rows], names) if dictionary else pa.array([r[1] for r in rows], type=pa.string()),
                pa.array([r[2] for r in rows], type=pa.uint32()),
                pa.array([r[3] for r in rows], type=pa.uint32()),
                pa.array([r[4] for r in rows], type=pa.uint32()),
            ], names=["group_path", "field_name", "object_net_guid", "actor_net_guid", "handle"])
            self.assertEqual(stream._mask({22}, {210})(batch).to_pylist(),
                             [True, True, None, True, True, True, False, None])
            self.assertEqual(stream._mask({22})(batch).to_pylist(),
                             [True, True, False, False, False, False, False, False])

    def test_checkpoint_identity_is_typed_even_on_unselected_rows(self):
        stream = tool.resource_stream
        for key, identity in ((False, "cp"), (0., "cp"), (-1, "cp"), (2**32, "cp"),
                              (0, ""), (0, 1), (0, b"cp")):
            source = pa.table({"checkpoint_index": [key], "checkpoint_id": [identity]})
            with self.subTest(index=key, label=identity), mock.patch.object(
                    stream, "read_parquet", return_value=source), self.assertRaisesRegex(
                        WireError, "resource_checkpoint_identity"):
                stream._scopes(self.tmp())

    def test_dictionary_checkpoint_ids_compare_values_per_chunk_and_reject_null_values(self):
        stream = tool.resource_stream

        def scope(*chunks):
            table = pa.table({"checkpoint_index": [0] * len(chunks),
                              "checkpoint_id": pa.chunked_array(chunks)})
            with mock.patch.object(stream, "read_parquet", return_value=table):
                return stream._scopes(self.tmp())

        first, other, missing, null_word = (
            pa.DictionaryArray.from_arrays(pa.array([i], pa.int32()), pa.array(words, pa.string()))
            for i, words in ((0, ["a"]), (0, ["b"]), (None, ["a"]), (0, [None])))
        self.assertEqual(scope(first, first), {0})
        for chunk in (other, missing, null_word):
            with self.subTest(chunk=chunk), self.assertRaisesRegex(
                    stream.WireError, "resource_checkpoint_identity"):
                scope(first, chunk)

    def test_failed_consumer_closes_shared_scan_and_drops_staged_output(self):
        root = self.tmp()
        export = fixture(root, sequence())
        original = tool.Stream.records
        streams = []

        def retain(stream, source, *collect):
            self.assertIsInstance(collect[0], tool.PendingRows)
            rows = original(stream, source, *collect)
            streams.append(rows)
            return rows

        for failure in ("phases", "scores"):
            def fail(name, row, target=failure):
                if name == target:
                    raise RuntimeError("consumer failed")

            with (self.subTest(failure=failure), mock.patch.object(tool.Stream, "records", retain),
                  mock.patch.object(tool.Report, "emit", side_effect=fail),
                  self.assert_parquet_error(RuntimeError, "consumer failed")):
                tool.extract(export, root / "result")
            self.assertEqual(list(streams[-1]), [])
            self.assertEqual(list(root.iterdir()), [export])

    def test_population_mismatch_and_input_failures_do_not_publish(self):
        rows = sequence()
        root = self.tmp()
        src, out = fixture(root, rows), root / "results"
        checkpoints(src, rows)
        for key in ("actors", "fields", "net_guids", "export_groups", "export_fields"):
            with self.subTest(table=key), changed_checkpoint(src, rows, (key, 0, dict(checkpoint_id="wrong"))):
                ret, _, err = run_cli(tool.main, "--export-dir", src, "--out-dir", out, "--with-checkpoints")
                self.assertEqual(ret, 1)
                self.assertNotIn(str(root), err)
                self.assertFalse(out.exists())
        root = self.tmp()
        src, out = fixture(root, rows), root / "results"
        with self.assertRaises(ValueError):
            tool.extract(src, src / "derived")
        (src / "events.parquet").unlink()
        self.assertEqual(run_cli(tool.main, "--export-dir", src, "--out-dir", out)[0], 1)
        self.assertFalse(out.exists())
