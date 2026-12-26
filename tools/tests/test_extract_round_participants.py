"""Independent round and penalty windows, including a later two-round patch."""
from __future__ import annotations

import hashlib
import json
import struct
import unittest

from support import TempDirTestCase, expected_source_hashes, rewrite_parquet, run_cli, write_rows
from test_life_events import round_start
from wire_fixtures import (CHECKPOINT_FIELD_SCHEMA, FIELD_SCHEMA, array, field_row,
                           packed, write_checkpoint_declarations)
import extract_round_participants as tool

GAME = "/Game/GameModes/Bomb/BombGameState.BombGameState_C"
BUILD = "++Ares-Core+release-13.05"
MEMBERS = {
    124: ("RoundParticipantsInfos", 200612341),
    125: ("RoundNumber", 2135048269),
    126: ("PenalizedPlayers", 2079537864),
    127: ("PenalizedPlayers", 955739231),
}
OPEN = dict(event="open", actor_net_guid=2, channel_index=4, class_path=GAME, time_ms=1, packet_id=1)


def number(n):
    return 125, 32, struct.pack("<i", n)


def penalty(*players):
    raw, width = array([(i, [(127, len(packed(p)) * 8, packed(p))]) for i, p in enumerate(players)])
    return 126, width, raw


def parent(time, *changes):
    raw, width = array(changes)
    return field_row(time_ms=time, packet_id=time // 10, channel_index=4, actor_net_guid=2,
                     group_path=GAME, handle=124, field_name=MEMBERS[124][0], compatible_checksum=200612341,
                     bit_count=width, raw_bits=raw)


def records():
    return [field_row(), parent(1001, (0, [number(0)])),
            parent(2000, (0, [penalty(20, 300)]), (1, [number(1)])),
            parent(2100, (1, [penalty(300)]))]


def fixture(root, *, fields=None, actors=None, members=None, build=BUILD):
    src = root / "export"
    src.mkdir()
    declarations = [dict(handle=h, name=n, compatible_checksum=c)
                    for h, (n, c) in (members or MEMBERS).items()]
    doc = {"replay_build": build, "players": [dict(actor_net_guid=p, subject="hidden") for p in (20, 300, 400)],
           "net_field_export_groups": [dict(path=GAME, fields=declarations)]}
    (src / "manifest.json").write_text(json.dumps(doc), encoding="utf-8")
    write_rows(src / "fields.parquet", fields if fields is not None else records(), FIELD_SCHEMA, row_group_size=2)
    write_rows(src / "actors.parquet", actors if actors is not None else [OPEN])
    write_rows(src / "events.parquet", [round_start(1000, 0), round_start(2000, 1)])
    return src


def checkpoints(src, *, members=MEMBERS, states=(20, 300), time=2300):
    # Equal checkpoint IDs cannot establish an association between snapshots.
    rows, fields, groups = [], [], []
    for scope in (1, 2):
        rows.append(dict(parent(time, (0, [number(0), penalty(*states)]), (1, [number(1)])),
                         checkpoint_id="same", checkpoint_index=scope))
        groups.append(dict(checkpoint_index=scope, ordinal=7, path_name_index=3, group_path=GAME, declared_slots=128))
        for h, (n, c) in (members if scope == 2 else MEMBERS).items():
            fields.append(dict(checkpoint_index=scope, group_ordinal=7, path_name_index=3, handle=h,
                               rendered_name=n, compatible_checksum=c))
    write_rows(src / "checkpoint_fields.parquet", rows, CHECKPOINT_FIELD_SCHEMA)
    write_rows(src / "checkpoint_actors.parquet", [dict(OPEN, checkpoint_index=i) for i in (1, 2)])
    write_rows(src / "checkpoint_net_guids.parquet",
               [dict(checkpoint_index=i, net_guid=2, path="Game", outer_net_guid=None) for i in (1, 2)])
    write_checkpoint_declarations(src, groups, fields)


def updates(out):
    return [json.loads(line) for line in (out / "updates.ndjson").read_text(encoding="utf-8").splitlines()]


class ParticipantTests(TempDirTestCase):
    def test_descriptor_chains_independently_reproduce_each_measured_checksum(self):
        from check_checksum_types import compatible_checksum as checksum

        parent = checksum("RoundParticipantsInfos", "TArray")
        inner = checksum("RoundParticipantsInfos", "FRoundParticipantsInfo", parent=parent)
        penalties = checksum("PenalizedPlayers", "TArray", parent=inner)
        self.assertEqual((parent, inner), (200612341, 2938334510))
        self.assertEqual(checksum("RoundNumber", "int32", parent=inner), 2135048269)
        self.assertEqual(penalties, 2079537864)
        self.assertEqual(checksum("PenalizedPlayers", "AShooterPlayerState*", parent=penalties), 955739231)

    def run_reader(self, src, code=0, *, saved=False):
        out = src.parent / "out"
        args = ["--export-dir", src, "--out-dir", out]
        if saved:
            args.append("--with-checkpoints")
        result, stdout, stderr = run_cli(tool.main, *args)
        self.assertEqual((result, stderr), (code, ""))
        doc = json.loads((out / "receipt.json").read_text(encoding="utf-8"))
        self.assertEqual(list(map(json.loads, stdout.splitlines())), [doc["counts"], doc["rejection_reasons"]])
        self.assertEqual(doc["input_sha256_before"], doc["input_sha256_after"])
        self.assertEqual(set(doc["input_sha256_before"]), {p.name for p in src.iterdir()})
        self.assertEqual(doc["source_sha256"], expected_source_hashes(tool.__file__))
        data = (out / "updates.ndjson").read_bytes()
        self.assertEqual(doc["output_sha256"], {"updates.ndjson": hashlib.sha256(data).hexdigest()})
        self.assertNotIn(b"hidden", data)
        self.assertNotIn(b"raw_bits", data)
        self.assertEqual(len(data.splitlines()), doc["counts"]["updates"])
        return updates(out), doc["counts"]

    def test_sparse_main_writes_keep_physical_and_event_provenance(self):
        src = fixture(self.tmp())
        rewrite_parquet(src / "fields.parquet", "field_name", "group_path")
        rows, counts = self.run_reader(src)
        self.assertEqual([x["physical_row_ordinal"] for x in rows], [1, 2, 3])
        self.assertEqual(rows[1]["changes"], [
            {"round": 0, "round_number_written": False, "event_row_ordinal": 0, "penalized_players": [20, 300]},
            {"round": 1, "round_number_written": True, "event_row_ordinal": 1, "penalized_players": None}])
        self.assertEqual(rows[-1]["changes"][0]["penalized_players"], [300])
        self.assertEqual([counts[k] for k in ("round_events", "round_numbers", "penalty_lists",
                                               "penalty_references", "snapshot_references")], [2, 2, 2, 3, 0])
        for key in ("missing_round_numbers", "rejected", "snapshots", "snapshot_round_numbers"):
            self.assertEqual(counts[key], 0)

    def test_snapshot_does_not_create_or_repeat_main_evidence(self):
        src = fixture(self.tmp())
        checkpoints(src)
        rows, counts = self.run_reader(src, saved=True)
        self.assertEqual([r["checkpoint_index"] for r in rows], [None, None, None, 1, 2])
        self.assertEqual([counts[k] for k in ("updates", "snapshots", "snapshot_round_numbers",
                                               "snapshot_references", "penalty_references")], [5, 2, 4, 4, 3])

    def test_corrupt_snapshot_never_borrows_main_or_adjacent_declarations(self):
        src = fixture(self.tmp())
        checkpoints(src, members=MEMBERS | {127: ("PenalizedPlayers", 9)})
        rows, c = self.run_reader(src, 1, saved=True)
        self.assertEqual([r["status"] for r in rows[-2:]], ["decoded", "declaration"])
        self.assertIsNone(rows[-1]["changes"])
        self.assertEqual((c["rejected"], c["snapshot_references"]), (1, 2))

    def test_unseen_snapshot_reference_is_no_main_evidence(self):
        src = fixture(self.tmp())
        checkpoints(src, states=(20, 400))
        rows, c = self.run_reader(src, 1, saved=True)
        self.assertEqual((c["rejected"], c["penalty_references"], c["snapshot_references"]), (2, 3, 0))
        self.assertTrue(all(r["changes"] is None for r in rows[-2:]))
        self.assertEqual(rows[-1]["status"], "snapshot_penalty")

    def test_checkpoint_can_precede_the_same_main_penalty(self):
        src = fixture(self.tmp(), fields=[*records()[:-2], parent(2000, (1, [number(1)])),
                                         parent(2200, (0, [penalty(20, 300)]))])
        checkpoints(src, time=2100)
        rows, c = self.run_reader(src, saved=True)
        self.assertEqual((c["snapshot_references"], c["snapshot_before_main"]), (4, 4))
        self.assertEqual([r["time_ms"] for r in rows[-3:]], [2200, 2100, 2100])

    def test_no_parent_is_a_visible_failure_for_each_missing_number(self):
        _, counts = self.run_reader(fixture(self.tmp(), fields=[field_row()]), 1)
        self.assertEqual((counts["missing_round_numbers"], counts["rejected"]), (2, 2))

    def test_every_bad_patch_discards_the_whole_parent(self):
        valid = records()[-1]
        for change in ({"field_name": "other"}, {"compatible_checksum": 0}, {"object_net_guid": 2},
                       {"channel_index": 3}, {"actor_net_guid": 12}, {"group_path": "other"},
                       {"value_bool": False}, {"handle": 123}, {"bit_count": valid["bit_count"] - 1}):
            with self.subTest(change=change):
                rows, counts = self.run_reader(fixture(self.tmp(), fields=[*records()[:-1], dict(valid, **change)]), 1)
                self.assertEqual((counts["rejected"], counts["penalty_references"]), (1, 2))
                self.assertIsNone(rows[-1]["changes"])

    def test_penalties_require_a_complete_canonical_distinct_roster_list(self):
        for v in (penalty(0), penalty(20, 20), penalty(16), penalty(21), (126, 8, b"\0"),
                  (120, 8, packed(20)), (126, 16, b"\x01\0"), (125, 32, struct.pack("<i", 0))):
            with self.subTest(bad=v):
                bad = parent(2100, (0, [penalty(20)]), (1, [v]))
                rows, counts = self.run_reader(fixture(self.tmp(), fields=[*records()[:-1], bad]), 1)
                self.assertEqual((counts["penalty_references"], counts["rejected"]), (2, 1))
                self.assertIsNone(rows[-1]["changes"])

    def test_round_numbers_require_one_prior_link_and_exact_event_clock(self):
        for bad in (parent(1002, (0, [number(0)])), parent(1000, (0, [number(1)])),
                    parent(1000, (0, [(125, 8, b"\0")])), parent(1000, (0, [penalty(20)]))):
            with self.subTest(bad=bad):
                rows, counts = self.run_reader(fixture(self.tmp(), fields=[bad, *records()]), 1)
                self.assertIsNone(rows[0]["changes"])
                self.assertEqual((counts["rejected"], counts["round_numbers"]), (1, 2))

    def test_conflicting_class_or_unsupported_branch_cannot_identify_a_parent(self):
        for kwargs in (dict(build=BUILD + ".future"), dict(actors=[OPEN, OPEN]),
                       dict(members=MEMBERS | {124: ("Other", 200612341)})):
            with self.subTest(kwargs=kwargs):
                _, counts = self.run_reader(fixture(self.tmp(), **kwargs), 1)
                self.assertEqual(counts["missing_round_numbers"], 2)

    def test_bad_clock_does_not_publish(self):
        src = fixture(self.tmp(), fields=[dict(records()[1], time_ms=None)])
        out = src.parent / "out"
        code, _, stderr = run_cli(tool.main, "--export-dir", src, "--out-dir", out)
        self.assertEqual(code, 1)
        self.assertNotIn(str(src), stderr)
        self.assertFalse(out.exists())


if __name__ == "__main__":
    unittest.main()
