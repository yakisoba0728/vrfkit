"""Scoped synthetic native exports for measured controls and ambiguous joins."""

from __future__ import annotations

import io
import json
import struct
import unittest
from contextlib import redirect_stderr, redirect_stdout
from copy import deepcopy
from pathlib import Path
from tempfile import TemporaryDirectory

import pyarrow as pa
import pyarrow.parquet as pq

from vrfkit_tools import cli, ops
from vrfkit_tools.core import mode_fields as mf
from vrfkit_tools.core.builds import CNC, INVENTORY, TEAM_STATE
from vrfkit_tools.core.declarations import checkpoint_groups
from vrfkit_tools.core.mode_evidence import PACKAGE, STATE
from vrfkit_tools.core.privacy import RELEASE_PREFIX


class Export:
    def __init__(self, root, *, mode="Swiftplay", version="13.11"):
        self.root, self.state = root, STATE[mode]
        self.version = RELEASE_PREFIX + version
        self.actors, self.registry, self.rows, self.groups = [], [], [], {}
        self.open_actor(6, self.state)
        self.registry = [
            {"net_guid": 9, "path": PACKAGE[mode], "outer_net_guid": None},
            {"net_guid": 5, "path": PACKAGE[mode].split("/")[-1] + "_C", "outer_net_guid": 9},
        ]
        self.fields(self.state, 14, "GameModeClass", 3576505449, b"\x0a")

    def open_actor(self, actor, path):
        self.actors.append(
            {
                "actor_net_guid": actor,
                "channel_index": actor + 1,
                "time_ms": 1,
                "packet_id": 1,
                "event": "open",
                "class_path": path,
            }
        )

    def fields(
        self,
        group,
        slot,
        name,
        checksum,
        raw,
        *,
        actor=6,
        obj=None,
        t=10,
        packet=None,
        bits=None,
        declared=None,
        **typed,
    ):
        fields = self.groups.setdefault(group, {})
        fields[slot] = declared or (name, checksum)
        row = {
            "time_ms": t,
            "packet_id": packet or t,
            "actor_net_guid": actor,
            "channel_index": actor + 1,
            "object_net_guid": obj,
            "handle": slot,
            "group_path": group,
            "field_name": name,
            "compatible_checksum": checksum,
            "bit_count": bits if bits is not None else len(raw),
            "raw_bits": raw,
            "value_str": None,
            "value_i64": None,
            "value_f64": None,
            "value_bool": None,
        }
        if bits is None:
            row["bit_count"] *= 8
        self.rows.append(row | typed)

    def team(self):
        self.open_actor(8, TEAM_STATE)
        for i, (slot, value) in enumerate(((21, 3), (20, 0), (21, 5), (21, 0))):
            self.fields(
                TEAM_STATE, slot, *mf.TEAM[slot], struct.pack("<i", value), actor=8, value_i64=value, t=12 + i
            )

    def reset(self):
        self.open_actor(8, "/Game/Characters/Sarge/Sarge_PC.Sarge_PC_C")
        self.registry.append({"net_guid": 12, "path": "InventoryComponent", "outer_net_guid": 8})
        cache = self.state + CNC
        self.fields(
            cache, 13, "ClientResetRound", None, None, bits=0, declared=("ClientResetRound", 2051274656)
        )
        self.fields(INVENTORY, 25, *mf.LIFE, bytes(4), actor=8, obj=12, value_i64=0)
        self.groups[mf.RESET_ARG] = dict(enumerate(mf.RESET_SLOTS))
        for i, (label, crc) in enumerate(mf.RESET_SLOTS):
            raw = struct.pack("<ddd", 2, 1, -0.0) if i else b"\x10"
            typed = {"value_str": "(2,1,-0)"} if i else {}
            self.fields(
                cache, 33, mf.RESET + "." + label, crc, raw, t=20, declared=(mf.RESET, 3355081948), **typed
            )
        self.fields(
            INVENTORY, 25, *mf.LIFE, struct.pack("<i", 1), actor=8, obj=12, t=20, packet=21, value_i64=1
        )

    def emit(self, snapshots=0):
        manifest = {
            "replay_build": self.version,
            "quality": {
                "checkpoints_enabled": bool(snapshots),
                "checkpoints": {"checkpoint_chunks": snapshots},
            },
            "net_field_export_groups": [],
        }
        parents, members = [], []
        for i, (path, slots) in enumerate(self.groups.items()):
            children = []
            parents.append(
                {"group_path": path, "declared_slots": 142, "path_name_index": i + 10, "ordinal": i}
            )
            for h, (label, crc) in slots.items():
                children.append({"handle": h, "name": label, "compatible_checksum": crc})
                members.append(
                    {
                        "group_ordinal": i,
                        "path_name_index": i + 10,
                        "slot": h,
                        "handle": h,
                        "rendered_name": label,
                        "compatible_checksum": crc,
                    }
                )
            manifest["net_field_export_groups"].append({"path": path, "fields": children})
        (self.root / "manifest.json").write_text(json.dumps(manifest), encoding="utf-8")
        for key, rows in (
            ("actors", self.actors),
            ("net_guids", self.registry),
            ("fields", self.rows),
            ("export_groups", parents),
            ("export_fields", members),
        ):
            if not key.startswith("export_"):
                self.write(key, rows)
            if snapshots:
                scoped = [
                    dict(row, checkpoint_index=i, checkpoint_id="same")
                    for i in range(snapshots)
                    for row in rows
                ]
                self.write("checkpoint_" + key, scoped)

    def write(self, name, rows):
        table = pa.Table.from_pylist(rows)
        if name in ("fields", "checkpoint_fields"):
            for label in ("field_name", "group_path"):
                column = table.schema.get_field_index(label)
                table = table.set_column(column, label, table.column(column).dictionary_encode())
        pq.write_table(table, self.root / f"{name}.parquet", row_group_size=2)


class Observed(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(TemporaryDirectory())).resolve()
        self.data = Export(self.root)

    def inspect(self, **kw):
        return ops.inspect_mode(self.root, **kw)

    def change(self, name, index, **kwargs):
        rows = pq.read_table(self.root / f"{name}.parquet").to_pylist()
        rows[index].update(kwargs)
        self.data.write(name, rows)

    def test_scores_checkpoint_scope_and_physical_labels(self):
        self.data.team()
        self.data.emit(2)
        result = self.inspect(expected=ops.GameMode.SWIFTPLAY, require_checkpoints=True)
        self.assertFalse(result["profile_enabled"])
        self.assertEqual(result["mode"], "Swiftplay")
        for name, n in (("main", 1), ("checkpoints", 2)):
            section = result[name]
            self.assertEqual(section["explicit_zeros"], 2 * n)
            self.assertEqual(section["score_decreases"], n)
            self.assertEqual(section["score_changes"], 2 * n)
            self.assertEqual(section["mode_writes"], n)
        with self.assertRaisesRegex(ops.Refusal, "mode_mismatch"):
            self.inspect(expected="Bomb")
        self.change("checkpoint_actors", 1, checkpoint_id="different")
        with self.assertRaises(ops.Refusal):
            self.inspect()

    def test_unselected_group_still_needs_a_consistent_path_index(self):
        self.data.groups["Auxiliary"] = {0: ("Other", 123)}
        self.data.emit(1)
        self.assertEqual(self.inspect()["mode"], "Swiftplay")
        self.change("checkpoint_export_fields", 1, path_name_index=80)
        issues = set()
        retained = list(checkpoint_groups(self.root, issues, labels={}, paths=mf.PATHS))
        self.assertEqual([group.path for group in retained], [self.data.state])
        self.assertEqual(issues, {"checkpoint_index_conflict"})
        with self.assertRaisesRegex(ops.Refusal, "declaration"):
            self.inspect()

    def test_join_and_declaration_integrity(self):
        for name, update in (
            ("export_fields", {"path_name_index": 8}),
            ("export_groups", {"declared_slots": 158}),
            ("export_fields", {"slot": 15}),
            ("export_fields", {"group_ordinal": 1}),
            ("actors", {"checkpoint_index": 2}),
            ("fields", {"checkpoint_id": "other"}),
            ("net_guids", {"path": PACKAGE["Bomb"]}),
        ):
            with self.subTest(table=name, key=list(update)):
                self.data.emit(1)
                self.change("checkpoint_" + name, 0, **update)
                with self.assertRaises(ops.Refusal):
                    self.inspect()

    def test_field_identity_and_class_conflicts(self):
        for change in (
            {"raw_bits": b"\x0b\x00", "bit_count": 16},
            {"value_i64": 9},
            {"value_bool": False},
            {"packet_id": 0},
            {"handle": 13},
            {"field_name": "Other"},
            {"compatible_checksum": 1},
            {"group_path": STATE["Bomb"]},
            {"channel_index": 2},
        ):
            self.data.emit()
            self.change("fields", 0, **change)
            with self.subTest(change=change), self.assertRaises(ops.Refusal):
                self.inspect()
        self.data.open_actor(6, "/Game/Example/Other_C")
        self.data.emit()
        with self.assertRaises(ops.Refusal):
            self.inspect()

    def test_inline_team_components_and_ordered_sparse_writes(self):
        sample = Export(self.root, mode="Bomb", version="12.06")
        for n in (2, 0):
            # Capacity 2, first team, leaf 64, 32 payload bits, two terminators.
            data = bytes([4, 2, 130, 64]) + struct.pack("<I", n) + bytes(2)
            sample.fields(sample.state, 60, "TeamComponents", 3860219720, data)
        sample.groups[sample.state][64] = ("Wins", 2082629650)
        sample.emit()
        counts = self.inspect()["main"]
        self.assertEqual(counts["score_decreases"], 1)
        self.assertEqual(counts["single_counter_updates"], 2)
        for value in (data[:-1], data + b"\0", b"\x02" + data[1:], data[:2] + b"\x82\x00" + data[3:]):
            self.change("fields", 1, raw_bits=value, bit_count=len(value) * 8)
            with self.assertRaises(ops.Refusal):
                self.inspect()

    def test_inline_team_projection_requires_the_complete_ordered_delta(self):
        sample = Export(self.root, mode="Bomb", version="12.06")
        sample.registry.append({"net_guid": 8, "path": "RedTeam", "outer_net_guid": 6})
        # First team: component reference and a win. Second team: an explicit zero.
        raw = bytes([4, 2, 124, 16, 16, 130, 64, 1, 0, 0, 0, 0, 4, 132, 64]) + bytes(6)
        sample.fields(sample.state, 60, "TeamComponents", 3860219720, raw)
        sample.groups[sample.state].update({
            61: ("241", 3093653748),
            64: ("Wins", 2082629650),
            65: ("Points", 2410616530),
        })
        sample.emit()
        legacy = self.inspect()
        edits = [
            {
                "index": 0,
                "members": [
                    {"handle": 61, "name": "241", "value": 8},
                    {"handle": 64, "name": "Wins", "value": 1},
                ],
            },
            {"index": 1, "members": [{"handle": 65, "name": "Points", "value": 0}]},
        ]
        shown = json.dumps({"capacity": 2, "edits": edits})
        self.change("fields", 1, value_str=shown)
        self.assertEqual(self.inspect(), legacy)
        for text in (
            shown.replace('"value": 8', '"value": 6'),
            shown.replace('"value": 1', '"value": true'),
            shown.replace('"value": 0', '"value": -0'),
            shown.replace('"capacity": 2', '"capacity": 2, "capacity": 2'),
            json.dumps({"capacity": 2, "edits": edits[::-1]}),
            json.dumps({"capacity": 2, "edits": edits[:1]}),
            "[]",
        ):
            self.change("fields", 1, value_str=text)
            with self.subTest(text=text), self.assertRaises(ops.Refusal):
                self.inspect()
        self.change("fields", 1, value_str=shown, value_i64=1)
        with self.assertRaises(ops.Refusal):
            self.inspect()

    def test_one_to_one_reset_is_by_body_and_tick(self):
        self.data.reset()
        self.data.emit()
        counts = self.inspect()["main"]
        self.assertEqual(counts["reset_round_calls"], 1)
        self.assertEqual(counts["paired_respawns"], 1)
        self.change("fields", 7, time_ms=21)
        self.assertEqual(self.inspect()["main"]["resets_without_write"], 1)
        self.data.rows[7:7] = deepcopy(self.data.rows[3:7])
        self.data.emit()
        counts = self.inspect()["main"]
        self.assertEqual((counts["unpaired_resets"], counts["unpaired_increments"]), (2, 1))
        self.assertEqual(counts["paired_respawns"], 0)
        del self.data.rows[3:7]
        del self.data.rows[2]
        self.data.emit()
        self.assertEqual(self.inspect()["main"]["resets_at_initial"], 1)

    def test_reset_arguments_are_contiguous_and_finite(self):
        self.data.reset()
        for i, change in (
            (1, {"value_bool": True}),
            (2, {"object_net_guid": 6}),
            (3, {"raw_bits": b"\x04"}),
            (4, {"value_str": "(2,1,0)"}),
            (5, {"raw_bits": struct.pack("<ddd", 2, 1, float("nan"))}),
            (6, {"field_name": "Other"}),
            (7, {"value_i64": 0}),
        ):
            self.data.emit()
            self.change("fields", i, **change)
            with self.assertRaises(ops.Refusal):
                self.inspect()

    def test_phase_and_completion_counters(self):
        sample = self.data
        sample.fields(sample.state, 70, "bIsMatchTimerPaused", 3295680208, b"\x01", bits=1, value_bool=True)
        sample.fields(sample.state, 72, "Phase", 959494593, b"\x01", value_i64=1)
        sample.groups[mf.SET_ARG] = {0: ("NewPhase", 3954716686)}
        for i, code in enumerate((2, 2, 3)):
            sample.fields(
                sample.state + CNC,
                25,
                "MulticastSetPhase.NewPhase",
                3954716686,
                bytes([code]),
                value_i64=code,
                t=12 + i,
                declared=("MulticastSetPhase", 1520891497),
            )
        sample.fields(sample.state, 52, "CompletionState", 1086860633, b"\x05", bits=4)
        sample.emit()
        counts = self.inspect()["main"]
        self.assertEqual((counts["phase_changes"], counts["phase_repeats"]), (2, 1))
        self.assertEqual((counts["completion_code_5"], counts["paused_true"]), (1, 1))
        self.change("fields", 5, raw_bits=b"\x05", value_i64=5)
        with self.assertRaisesRegex(ops.Refusal, "transition"):
            self.inspect()

    def test_omitted_modifier_does_not_establish_queue(self):
        sample = Export(self.root, mode="Bomb", version="13.01")
        sample.open_actor(8, mf.MANAGER)
        sample.registry.append({"net_guid": 12, "path": "GhostInputModifier", "outer_net_guid": 8})
        prefix = "/Game/GameModes/Modifiers/"
        sample.groups[prefix + "BaseBoolInputModifier.BaseBoolInputModifier_C:ClientNotifyValueChanged"] = {
            0: ("CallingPlayer", 1044773357)
        }
        sample.fields(
            prefix + "GhostInputModifier.GhostInputModifier_C_ClassNetCache",
            0,
            "ClientNotifyValueChanged._h0",
            None,
            b"\x1c",
            actor=8,
            obj=12,
            declared=("ClientNotifyValueChanged", 1213481835),
        )
        sample.emit()
        report = self.inspect()
        self.assertNotIn("queue", report)
        self.assertEqual(report["main"]["modifier_handle_only_heads"], 1)
        self.change("fields", 1, value_i64=14)
        self.assertEqual(self.inspect(), report)
        self.change("fields", 1, value_i64=16)
        with self.assertRaisesRegex(ops.Refusal, "reference"):
            self.inspect()
        self.change("fields", 1, value_i64=None, value_bool=True)
        with self.assertRaisesRegex(ops.Refusal, "projection"):
            self.inspect()

    def test_cli_scope_and_privacy(self):
        self.data.emit()
        for args, status in (([], 0), (["--require-checkpoints"], 1), (["--expect", "Bomb"], 1)):
            out, err = io.StringIO(), io.StringIO()
            with redirect_stdout(out), redirect_stderr(err):
                self.assertEqual(cli.main(["mode", "inspect", str(self.root), *args]), status)
            report = err.getvalue() + out.getvalue()
            self.assertFalse(json.loads(report)["profile_enabled"])
            self.assertNotIn("/Game/", report)
            self.assertNotIn(str(self.root), report)
        self.change("fields", 0, checkpoint_index=0)
        with self.assertRaises(ops.Refusal):
            self.inspect()
