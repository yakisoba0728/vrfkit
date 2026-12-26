"""End-to-end synthetic life evidence with two scopes and a delayed follow-up."""
from __future__ import annotations

import hashlib
import io
import json
from unittest import mock

import pyarrow as pa
import pyarrow.parquet as pq

from support import TempDirTestCase, expected_source_hashes, run_cli
import extract_lives as tool
from life_fixtures import BASE, CNC, PS, RESET, reset, revive
from temporary_fixtures import DIRECT, POINT, fixture as temporary, make
from test_combat_reports import GROUP, OWNER
from test_life_damage import BUILD, modern_fixture
from test_life_events import death, round_start, ultimate
from test_life_reports import setup
from test_life_snapshots import checkpoint
from test_life_stream import body_calls, write as write_fields
from test_resource_respawns import CRC, INVENTORY, respawn
from wire_bits import InputError, PendingTuples
from wire_fixtures import FIELD_SCHEMA, field_row, packed


def fixture(root, bad=None, build=BUILD):
    out = root / "export"
    out.mkdir()
    r, _, hit = modern_fixture()
    base, fields = body_calls()
    for group in (PS, r.actors.opens[80]["class_path"], r.actors.opens[300]["class_path"]):
        r.declared[group] = base.declared[group]
    other, report = setup(index=1, number=0)
    r.actors.opens[50] = other.actors.opens[50]
    r.declared.update({g: m for g, m in other.declared.items() if g not in r.declared})
    neutral = temporary(DIRECT, BUILD)
    r.declared[BASE+DIRECT] = neutral.declared[BASE+DIRECT]
    r.declared[CNC][21] = neutral.declared[CNC][21]
    for guid, group in ((140, PS), (50, OWNER)):
        r.declared.setdefault(group, {})[11] = "Owner", 1022089157
        fields.append(field_row(actor_net_guid=guid, group_path=group, field_name="Owner", time_ms=150,
                                packet_id=6, channel_index=r.actors.opens[guid]["channel_index"], handle=11,
                                compatible_checksum=1022089157, raw_bits=packed(62), bit_count=8, value_i64=62))
    r.registry[304] = "InventoryComponent", 300
    r.declared[INVENTORY] = {24: ("RespawnNumber", CRC)}

    def counter(t, p, n):
        return respawn(t, n, p, actor_net_guid=300, object_net_guid=304, channel_index=6, handle=24)

    fields.append(counter(200, 9, 0))
    fields.extend(dict(z, time_ms=500) for _, z in reset(packet=12))
    fields.append(counter(500, 16, 1))
    fields.extend(dict(z, time_ms=1000) for _, z in reset(packet=21))
    fields.extend(dict(z, time_ms=1000) for _, z in revive(left=1, right=None, packet=22))
    fields.extend(dict(z, time_ms=1000, packet_id=24) for z in report)
    fields.append(counter(1000, 25, 2))
    fields.extend(z for _, z in make(r, POINT))
    fields.extend(hit)
    fields.extend(dict(z, time_ms=2408, packet_id=57) for _, z in make(r, DIRECT, damage=False))
    fields.append(field_row(group_path=PS, actor_net_guid=140, handle=20, field_name="UniqueId",
                            raw_bits=b"private", bit_count=56))
    if bad == "clock":
        next(row for row in fields if row["field_name"] == "PlayerState")["time_ms"] = None
    if bad in ("reset", "damage", "reference", "report", "temporary", "inventory"):
        name = {"reset": "MulticastResetForRespawn.Translation", "reference": "PlayerState", "report": "Rounds",
                "damage": "MulticastNotifyDamage_Point.DamageOrigin", "temporary": POINT+".DamageOrigin",
                "inventory": "RespawnNumber"}[bad]
        row = next(z for z in fields if z["field_name"] == name)
        row.update(raw_bits=b"private", bit_count=56)
    events = [round_start(500, 0), death(900, 80, 300), ultimate(950, 80),
              ultimate(1900, 300), ultimate(1900, 300)]
    if bad == "event":
        events[-1]["raw_payload"] = b"private"
    if bad == "round":
        events[0]["word0"] = 3
    moves = [dict(character_net_guid=300, packet_id=p, time_ms=t, timestamp=p+100,
                  pos_x=-10., pos_y=1.875, pos_z=5., yaw=angle) for p, t, angle in (
                      (10, 460, 90.), (12, 500, -60.), (20, 1000, 80.), (23, 1000, 300.))]
    groups = [dict(path=g, fields=[dict(handle=h, name=key, compatible_checksum=crc)
                                   for h, (key, crc) in profile.items()]) for g, profile in r.declared.items()]
    (out / "manifest.json").write_text(json.dumps(dict(replay_build=build, net_field_export_groups=groups)),
                                      encoding="utf-8")
    tables = {"fields": fields, "movement": moves, "actors": list(r.actors.opens.values()), "events": events,
              "net_guids": [dict(net_guid=k, path=s, outer_net_guid=a) for k, (s, a) in r.registry.items()]}
    for name, rows in tables.items():
        t = pa.Table.from_pylist(rows, schema=FIELD_SCHEMA if name == "fields" else None)
        pq.write_table(t, out / (name+".parquet"), row_group_size=7)
    return out


def save(out, invalid=False):
    edits = dict(fields=dict(actor_net_guid=300, object_net_guid=304, channel_index=6, time_ms=1300,
                            raw_bits=bytes([2, 0, 0, 0]), value_i64=2),
                 actors=dict(actor_net_guid=300, channel_index=6,
                             class_path="/Game/Characters/Phoenix/Phoenix_PC.Phoenix_PC_C"),
                 net_guids=dict(net_guid=304, outer_net_guid=300))
    if invalid:
        edits["net_guids"]["outer_net_guid"] = 80
    checkpoint(out, [edits], h=24, size=33)


class LifeReport(TempDirTestCase):
    def test_reference_clock_error_precedes_later_filter_errors(self):
        for column in ("actor_net_guid", "value_i64"):
            with self.subTest(column=column):
                roster, refs = body_calls()
                root = self.tmp()
                table = pa.Table.from_pylist([dict(refs[0], time_ms=None)], schema=FIELD_SCHEMA)
                table = table.set_column(table.schema.get_field_index(column), column, [["bad"]])
                pq.write_table(table, root / "fields.parquet")
                with self.assertRaisesRegex(InputError, "fields row 0 has invalid time_ms"):
                    tool.Report({})._scan(root, tool.Stream(roster))

    def test_deferred_damage_filter_error_follows_earlier_evidence(self):
        root = self.tmp()
        src = fixture(root)
        files = {name: io.StringIO() for name in tool.OUTPUTS}
        pending = PendingTuples(lambda batch: batch.column("damage_mask"), ["field_name"], limit_bytes=1)
        with mock.patch.object(tool.life_damage, "pending_rows", lambda *args, **kwargs: pending):
            with self.assert_parquet_error(KeyError, "damage_mask"):
                tool.Report(files).run(src, False)
        self.assertEqual({name for name, handle in files.items() if handle.getvalue()},
                         {"events", "references", "inventory", "reports"})

    def test_one_fields_scan_and_cap_fallback_preserve_decoded_damage(self):
        root = self.tmp()
        src = fixture(root)
        save(src)
        receipt, out = self.assert_fields_passes_and_fallback(
            lambda source, out: tool.extract(source, out, with_checkpoints=True),
            src, 2, 3, limit="life_damage.PENDING_LIMIT")
        hit, = map(json.loads, (out / "damage.ndjson").read_bytes().splitlines())
        self.assertEqual((hit["status"], receipt["counts"]["full_damage"]), ("decoded", 1))
        self.assertTrue(hit["temporary_full_rows"])

    def test_shared_scan_keeps_independent_calls_inventory_and_report_times(self):
        roster, refs = body_calls()
        roster.declared[INVENTORY] = {24: ("RespawnNumber", CRC)}
        roster.registry[304] = ("InventoryComponent", 300)
        root = self.tmp()
        call = [r for _, r in reset()]
        write = respawn(actor_net_guid=300, object_net_guid=304, channel_index=6, handle=24)
        overlap = dict(write, group_path=GROUP, handle=98, time_ms=802,
                       field_name=RESET + ".ResurrectorPlayerState")
        report = field_row(group_path="other", field_name="Rounds[0].Reports[0].ResurrectorPlayerState",
                           handle=7, time_ms=805)
        write_fields(root, [*refs, *call[:2], write, *call[2:], field_row(),
                            overlap, dict(write, field_name=None), report,
                            dict(report, time_ms=806, value_i64=0)])
        references = io.StringIO()
        stream = tool.Stream(roster)
        calls, inventory, times = tool.Report({"references": references})._scan(root, stream)
        self.assertEqual([json.loads(s)["physical_row_ordinal"]
                          for s in references.getvalue().splitlines()], [0, 1, 2, 3])
        self.assertEqual([(c["first_row_ordinal"], c["last_row_ordinal"]) for c in calls],
                         [(4, 5), (7, 8), (10, 10)])
        self.assertEqual(stream.invalid_from, 4)
        self.assertEqual([(r["physical_row_ordinal"], r["status"]) for r in inventory], [
            (6, "decoded"), (10, "resource_life_declaration"), (11, "resource_life_declaration")])
        self.assertEqual(times, {802, 805})

    def report(self, bad=None, *, snapshots=False):
        root = self.tmp()
        src, dst = fixture(root, bad), root/"report"
        args = ["--export-dir", src, "--out-dir", dst]
        if snapshots:
            save(src, invalid=bad == "checkpoint")
            args.append("--with-checkpoints")
        code, stdout, err = run_cli(tool.main, *args)
        self.assertEqual((code, err), (int(bool(bad)), ""))
        receipt = json.loads((dst/"receipt.json").read_bytes())
        self.assertEqual(receipt["schema_version"], 1)
        self.assertEqual(receipt["replay_build"], BUILD)
        self.assertIs(receipt["with_checkpoints"], snapshots)
        self.assertEqual((receipt["movement_before_ms"], receipt["movement_after_ms"]), (110, 480))
        self.assertEqual(receipt["temporary_ultimate_window_ms"], 12000)
        self.assertEqual(receipt["temporary_death_window_ms"], 50)
        self.assertEqual(receipt["revival_ultimate_window_ms"], 50)
        self.assertEqual(receipt["control_shift_ms"], 2000)
        self.assertEqual(receipt["yaw_tolerance_degrees"], .01)
        counts, reasons = receipt["counts"], receipt["rejection_reasons"]
        self.assertEqual(list(map(json.loads, stdout.splitlines())), [counts, reasons])
        self.assertEqual(counts["rejected"], sum(reasons.values()))
        self.assertEqual(bool(reasons), bool(bad))
        self.assertEqual(receipt["input_sha256_before"], receipt["input_sha256_after"])
        self.assertEqual(set(receipt["input_sha256_before"]), {p.name for p in src.iterdir()})
        self.assertEqual(receipt["source_sha256"], expected_source_hashes(tool.__file__))
        self.assertEqual(len(tool.SOURCES), len(set(tool.SOURCES)))
        self.assertTrue({"extract_lives.py", "life_damage.py", "life_reports.py", "life_events.py", "life_links.py",
                         "life_calls.py", "life_stream.py", "life_history.py", "life_snapshots.py", "life_motion.py",
                         "temporary_deaths.py", "temporary_sections.py", "temporary_signatures.py",
                         "resource_respawns.py", "combat_actors.py", "damage_calls.py"} <= set(tool.SOURCES))
        files = {}
        for path in dst.glob("*.ndjson"):
            data = path.read_bytes()
            self.assertNotIn(b"private", data)
            self.assertNotIn(b"private".hex().encode(), data)
            self.assertNotIn(b"UniqueId", data)
            self.assertEqual(hashlib.sha256(data).hexdigest(), receipt["output_sha256"][path.name])
            rows = list(map(json.loads, data.splitlines()))
            self.assertEqual(len(rows), counts[path.stem])
            files[path.stem] = rows
        self.assertEqual(set(files), set(tool.OUTPUTS))
        self.assertEqual(len(files), len(receipt["output_sha256"]))
        return files, counts

    def test_reset_revival_damage_and_snapshot_are_distinct(self):
        f, c = self.report(snapshots=True)
        self.assertEqual([c[k] for k in ("resets", "revivals", "temporary", "damage", "snapshots")], [2, 1, 2, 1, 1])
        self.assertEqual([c[k] for k in ("reset_writes", "following_movement", "yaw_matches")], [2, 2, 2])
        self.assertEqual([c[k] for k in ("call_rows", "damage_rows", "inventory_reset_matches")], [66, 47, 3])
        for key in ("revival_reports", "revival_ultimates", "revival_kills", "full_damage", "follow_ups",
                    "damage_reset_matches", "damage_inventory_matches", "snapshot_reset_matches",
                    "snapshot_inventory_matches"):
            self.assertEqual(c[key], 1, key)
        for key in ("self_revivals", "damage_round_matches", "partial_damage", "temporary_deaths_nearby"):
            self.assertEqual(c[key], 0, key)
        a, b, raised, point, neutral = f["calls"]
        self.assertEqual(a["new_reset_count"], 1)
        self.assertEqual(b["new_reset_count"], 2)
        self.assertEqual(raised["life"]["reset_count"], 2)
        self.assertEqual(raised["life"]["inventory_value"], 1)
        self.assertIsNone(raised["life"]["inventory_agrees"])
        self.assertEqual(raised["reset_rows"], [b["first_row_ordinal"]])
        self.assertEqual(b["revive_rows"], [raised["first_row_ordinal"]])
        self.assertEqual(raised["inventory_rows"], [f["inventory"][2]["physical_row_ordinal"]])
        self.assertEqual(b["movement"]["previous"]["movement_row_ordinal"], 2)
        self.assertEqual(b["movement"]["following"]["movement_row_ordinal"], 3)
        self.assertEqual(raised["events"]["ultimate_rows"], [2])
        report, = f["reports"]
        self.assertEqual((report["round_index"], report["round_number"]), (1, 0))
        self.assertEqual(raised["report_rows"], [report["resurrector_row_ordinal"]])
        episode, = f["episodes"]
        self.assertEqual(episode["ultimate_rows"], [3, 4])
        self.assertEqual(episode["follow_up_ms"], 8)
        self.assertEqual(episode["call_rows"], [point["first_row_ordinal"], neutral["first_row_ordinal"]])
        hit, = f["damage"]
        self.assertEqual(point["damage_rows"], [hit["first_row_ordinal"]])
        self.assertEqual(neutral["damage_rows"], [])
        self.assertEqual(hit["temporary_rows"], [point["first_row_ordinal"]])
        self.assertEqual(hit["round_context"]["round"], 0)
        self.assertEqual(hit["life"]["reset_count"], 2)
        self.assertTrue(hit["numbers_agree"])
        self.assertEqual(f["snapshots"][0]["main"]["preceding_reset"], b["first_row_ordinal"])

    def test_bad_reset_poisoning_and_checkpoint_isolation(self):
        f, c = self.report("reset", snapshots=True)
        self.assertNotEqual(f["calls"][0]["status"], "decoded")
        self.assertIsNone(f["calls"][1]["new_reset_count"])
        self.assertEqual(c["damage_reset_matches"], 0)
        self.assertEqual(c["damage_inventory_matches"], 1)
        self.assertIsNone(f["snapshots"][0]["main"])
        f, c = self.report("checkpoint", snapshots=True)
        self.assertEqual(c["damage_reset_matches"], 1)
        self.assertEqual(c["snapshot_inventory_matches"], 0)
        self.assertNotEqual(f["snapshots"][0]["status"], "decoded")
        self.assertIsNone(f["snapshots"][0]["main"])

    def test_malformed_evidence_is_visible_without_payloads(self):
        for bad, name in (("event", "events"), ("inventory", "inventory"), ("damage", "damage"),
                          ("report", "reports"), ("reference", "references"), ("temporary", "calls")):
            with self.subTest(bad=bad):
                f, c = self.report(bad)
                self.assertTrue(any(row["status"] != "decoded" for row in f[name]))
                self.assertFalse(f["snapshots"])
                if bad in ("temporary", "damage"):
                    self.assertEqual(c["full_damage"], 0)
                if bad == "report":
                    self.assertEqual(c["revival_reports"], 0)

    def test_unmeasured_or_broken_inputs_never_publish(self):
        for bad, build in ((None, BUILD+"x"), ("round", BUILD), ("missing", BUILD), ("clock", BUILD)):
            root = self.tmp()
            src, dst = fixture(root, bad, build), root/"report"
            if bad == "missing":
                (src/"events.parquet").unlink()
            code, stdout, stderr = run_cli(tool.main, "--export-dir", src, "--out-dir", dst)
            self.assertEqual((code, stdout), (1, ""))
            self.assertIn("life input or output failed", stderr)
            if bad == "clock":
                self.assertIn("(InputError)", stderr)
            self.assertNotIn(str(root), stderr)
            self.assertFalse(dst.exists())
