"""Synthetic declaration drift, input isolation, live gates and publication."""
from __future__ import annotations

from collections import defaultdict
from contextlib import redirect_stderr, redirect_stdout
from copy import deepcopy
from io import StringIO
import json
from pathlib import Path
import struct
import subprocess
import unittest
from unittest.mock import patch

import pyarrow as pa
import pyarrow.parquet as pq

from support import TempDirTestCase
import patch_onboard as p


def group(path, *fields):
    return {"path": path, "fields": [dict(handle=h, name=name, compatible_checksum=crc, **(
        {"field_type": kind[0]} if kind else {})) for h, name, crc, *kind in fields]}


def manifest(*groups, release="13.11", checkpoints=None):
    return dict(replay_build=p.PREFIX + release, replay_version="5.3.2", replay_changelist=70,
                net_field_export_groups=list(groups),
                checkpoint_export_groups=deepcopy(list(groups)) if checkpoints is None else checkpoints)


def sample(doc):
    return p.from_export(None, doc)


def report(old, new):
    return p.compare(sample(old), sample(new))


def route_groups(key, release="13.11"):
    groups = defaultdict(list)
    for f in p.profiles(p.PREFIX + release)[key].required:
        groups[f.group].append((f.handle, f.name, f.crc))
    return [group(path, *fields) for path, fields in groups.items()]


def checkpoints(directory, pairs):
    groups, fields = [], []
    for index, exports in enumerate(pairs):
        for ordinal, entry in enumerate(exports):
            common = dict(checkpoint_index=index, checkpoint_id=7, path_name_index=ordinal + 1)
            groups.append(dict(**common, group_path=entry["path"], ordinal=ordinal,
                               declared_slots=entry.get("declared_slots", 64)))
            for f in entry["fields"]:
                fields.append(dict(**common, group_ordinal=ordinal, rendered_name=f["name"], slot=f["handle"],
                                   compatible_checksum=f["compatible_checksum"], handle=f["handle"],
                                   field_type=f.get("field_type")))
    for name, rows in (("groups", groups), ("fields", fields)):
        pq.write_table(pa.Table.from_pylist(rows), directory / f"checkpoint_export_{name}.parquet")


class Drift(TempDirTestCase):
    def test_all_changes_and_repeated_names(self):
        before = manifest(group("group", (0, "a", 5), (2, "a", 6), (3, "b", 7),
                                (4, "c", 8, "Float"), (5, "gone", 9), (6, "unchanged", 10)),
                          group("cache" + p.CNC, (0, "old", 12)))
        after = manifest(group("group", (2, "a", 5), (0, "a", 6), (3, "b", 0),
                               (4, "c", 8, "Int32"), (5, "fresh", 11), (6, "unchanged", 10)),
                         group("cache" + p.CNC, (0, "new", 13)))
        expected = dict(HANDLE_SHIFTED=2, CRC_CHANGED=2, REMOVED_FIELD=1, NEW_FIELD=1,
                        REMOVED_RPC=1, NEW_RPC=1, EXACT=1)
        result = report(before, after)
        for stream in p.STREAMS:
            self.assertEqual(result["schema_counts"][stream], expected)
        moved = [r for r in result["changes"] if r["status"] == "HANDLE_SHIFTED"]
        for row in moved:
            self.assertEqual(row["before"]["compatible_checksum"], row["after"]["compatible_checksum"])
        self.assertTrue(any(r["before"] and r["before"]["field_type"] == "Float" for r in result["changes"]))

    def test_identity_conservation(self):
        before = manifest(group("x", *((j, "slots", j % 4) for j in range(15))))
        after = manifest(group("x", *((j, "slots", (j + 1) % 5) for j in range(11))))
        old, new = sample(before), sample(after)
        pairs = list(p.changes(old, new))
        self.assertCountEqual([(k, a) for k, _, _, _, a, _ in pairs if a], old.fields - new.fields)
        self.assertCountEqual([(k, b) for k, _, _, _, _, b in pairs if b], new.fields - old.fields)
        after["net_field_export_groups"][0]["fields"].reverse()
        self.assertEqual(pairs, list(p.changes(old, sample(after))))

    def test_checkpoint_only_type_change(self):
        before = manifest(group("g", (3, "field", 10, "Bool")))
        after = deepcopy(before)
        after["checkpoint_export_groups"][0]["fields"][0]["field_type"] = "Int32"
        changes = report(before, after)["changes"]
        self.assertEqual(len(changes), 1)
        self.assert_fields(changes[0], status="CRC_CHANGED", stream="checkpoint")

    def test_empty_group_and_slot_change(self):
        first = manifest(group("empty"))
        second = manifest(dict(group("empty"), declared_slots=4))
        result = report(first, second)
        self.assertFalse(result["changes"])
        self.assertEqual(len(result["groups"]), 4)

    def test_missing_schema_is_not_removal(self):
        result = report(manifest(group("g", (9, "field", 1))), {"replay_build": p.PREFIX + "13.12"})
        self.assertFalse(result["changes"] or result["groups"])
        self.assertIn("main_declarations", result["target"]["missing"])
        self.assertEqual({v["verdict"] for v in result["routes"].values()}, {"HOLD"})

    def test_reject_bad_unsigned_values(self):
        for bad in (True, -1, 0.0, 2**32, "3", None):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                sample(manifest(group("x", (bad, "slot", 1))))

    def test_new_assets_classified_by_catalog(self):
        covered = [next(iter(x)) for x in (p.ability_classes.ABILITY_CLASSES, p.ability_classes.CHARACTER_CLASSES,
                                           p.equippable_table.EQUIPPABLE_BY_PATH)]
        target = manifest()
        target["class_paths"] = covered + [
            "/Game/Characters/Example/Example_PC.Example_PC_C",
            "/Game/Characters/Example/S0/Ability_X/Example.Example_C",
            "/Game/Equippables/Guns/Example.Example_C", "Uncatalogued"]
        target["level_names_and_times"] = [{"name": "/Game/Maps/Ascent/Ascent?drop"},
                                           {"name": "/Game/Maps/Unknown/Unknown?drop"}]
        rows = report(manifest(), target)["discoveries"]
        self.assertCountEqual((r["category"] for r in rows), ["actor", "weapon", "map", "agent", "ability"])
        self.assertEqual(sum(r["status"] == "NEW_CLASS" for r in rows), 4)
        self.assertNotIn("Example", json.dumps(rows))

    def test_enum_observed_set_and_raw_candidate(self):
        before = manifest()
        before["enum_codes"] = [{"checksum": 965928656, "code": 0}]
        after = dict(before, enum_codes=before["enum_codes"] + [
            {"checksum": 965928656, "code": 1}, {"checksum": 965928656, "code": 2}],
            unparsed=[dict(group_path="cache" + p.CNC, field_name="example", handle=4)])
        result = report(before, after)
        self.assertEqual([r["outside_observed"] for r in result["enum_codes"]], [False, True])
        self.assertEqual(result["new_unparsed"][0]["kind"], "rpc")
        self.assertEqual(len(p.enums()), 102)


class Gates(TempDirTestCase):
    def test_exact_release_and_unknown_suffix(self):
        for suffix in ("13.11-shipping", "13.11-cn", "pbe-13.11", "14.0", "13.11 ", "013.11", "13.11\n"):
            with self.subTest(suffix=suffix):
                value = sample(manifest(release=suffix)).describe()
                self.assert_fields(value, registered=False, region="unknown", branch=None)
        for branch in ("13.11", "++Other+release-13.11", "release-13.11"):
            self.assertFalse(sample(dict(manifest(), replay_build=branch)).branch)

    def test_inspect_header(self):
        header = {"replay_version": dict(branch=p.PREFIX + "china-13.11", major=5, minor=3, patch=2,
                                         changelist=45)}
        s = p.metadata({"header": header})
        self.assert_fields(s.describe(), registered=True, region="china", engine_versions=["5.3.2"],
                           changelists=[45])

    def test_future_hold_and_region(self):
        known = manifest(*route_groups("movement"))
        for version in ("13.12", "china-13.12", "14.00"):
            result = report(known, dict(known, replay_build=p.PREFIX + version))
            self.assertFalse(result["target"]["registered"])
            self.assertFalse(result["scaffold"]["admit"])
            for row in result["routes"].values():
                self.assertEqual(row["verdict"], "HOLD")
                self.assertIn("UNKNOWN_FUTURE_BUILD_HOLD", row["reasons"])
        result = report(known, dict(known, replay_build=p.PREFIX + "china-13.11"))
        for row in result["routes"].values():
            self.assertNotEqual(row["verdict"], "READY")
            self.assertIn("CHINA_VS_GLOBAL_GATE", row["reasons"])
        self.assertFalse(result["routes"]["swiftplay_resurrection"]["target_enabled"])
        self.assertTrue(result["routes"]["swiftplay_reset"]["target_enabled"])
        self.assertFalse(result["routes"]["bookmarks"]["target_enabled"])
        self.assertTrue(result["routes"]["bookmarks"]["baseline_enabled"])

    def test_measured_modes_and_registries(self):
        modes = sample(manifest(*(group(path + p.CNC) for path in p.team_state.GAME))).describe()["modes"]
        self.assertEqual(modes, ["bomb", "swiftplay"])
        self.assertEqual(p.scan.SAMPLED_29, p.slots.BUILDS)
        for branch in p.scan.SAMPLED_29:
            profiles = p.profiles(branch)
            self.assertEqual(profiles["input"].enabled, branch in p.input_event.BUILDS)
            self.assertEqual(profiles["armor_rpc"].enabled, branch in p.armor_wire.BUILDS)
            self.assertEqual(profiles["ActiveBlinds"].enabled, branch in p.scan.SAMPLED_26)
            self.assertEqual(profiles["bomb_results"].required[0].handle, p.match_results.handle(branch))
            for path, spec in p.walls.ROUTES.items():
                self.assertEqual(profiles["wall_" + path.split("/")[3].lower()].enabled, branch in spec.builds)

    def test_ready_and_mutate_each_critical_route(self):
        for name in ("movement", "input", "inventory_slots", "armor_rpc", "wall_phoenix", "projectile",
                     "money_management", "purchases", "before_rewards", "bomb_participants", "bomb_spawn",
                     "controller_phase", "bomb_phase", "swiftplay_phase", "team_code", "bomb_score", "swiftplay_score",
                     "ActiveBlinds", "TrackedRewards", "round_economy", "temporary_point", "temporary_base",
                     "swiftplay_resurrection", "swiftplay_reset", "bomb_reset", "bomb_economy", "bomb_results"):
            with self.subTest(route=name):
                original = manifest(*route_groups(name))
                self.assertEqual(report(original, original)["routes"][name]["verdict"], "READY")
                for prop, verdict in (("handle", "HANDLE_SHIFTED"), ("compatible_checksum", "CRC_CHANGED")):
                    target = deepcopy(original)
                    target["checkpoint_export_groups"][0]["fields"][0][prop] += 100
                    result = report(original, target)
                    self.assertEqual(result["routes"][name]["verdict"], verdict)
                    self.assertEqual(result["changes"][0]["stream"], "checkpoint")

    def test_unobserved_is_distinct_from_closed(self):
        routes = report(manifest(), manifest())["routes"]
        self.assertEqual(routes["movement"]["verdict"], "UNOBSERVED")
        self.assertEqual(routes["ground_declared_class_checkpoint"]["verdict"], "HOLD")

    def test_witness_cannot_span_streams(self):
        parts = route_groups("movement")
        fixture = manifest(parts[0], checkpoints=parts[1:])
        self.assertEqual(report(fixture, fixture)["routes"]["movement"]["verdict"], "UNOBSERVED")

    def test_missing_stream_and_bad_same_branch_never_ready(self):
        doc = manifest(*route_groups("movement"))
        del doc["checkpoint_export_groups"]
        self.assertNotEqual(report(doc, doc)["routes"]["movement"]["verdict"], "READY")
        target = manifest(*route_groups("movement"))
        target["net_field_export_groups"][1]["declared_slots"] = 5
        self.assertEqual(report(target, target)["routes"]["movement"]["verdict"], "HOLD")
        target = manifest(*route_groups("ActiveBlinds"))
        target["net_field_export_groups"][0]["fields"].append(
            {"name": "Unexpected", "handle": 12, "compatible_checksum": 123})
        self.assertEqual(report(target, target)["routes"]["ActiveBlinds"]["verdict"], "HOLD")

    def test_reused_branch_and_loss_counters_block_promotion(self):
        data = manifest(*route_groups("movement"))
        for change in (dict(replay_changelist=99), dict(dropped_field_exports=1),
                       dict(renamed_field_exports=1), dict(replaced_export_groups=1),
                       dict(quality={"checkpoints": {"checkpoint_replaced_export_groups": 1}}),
                       dict(quality={"net": {"rpc_stream_failures": 1}}),
                       dict(quality={"sink": {"movement_rpc_errors": 1}}),
                       dict(quality={"checkpoints": {"sink": {"array_errors": 1}}})):
            with self.subTest(keys=list(change)):
                row = report(data, dict(data, **change))["routes"]["movement"]
                self.assertEqual(row["verdict"], "HOLD")
        with self.assertRaises(ValueError):
            sample(dict(data, quality={"net": {"malformed_packets": True}}))

    def test_new_raw_signature_or_enum_blocks_unchanged_route(self):
        old = manifest(*route_groups("TrackedRewards"))
        raw = dict(group_path=p.OWNER, field_name="TrackedRewards", handle=18, stream="checkpoint")
        new = dict(old, unparsed=[raw], enum_codes=[dict(checksum=3589631714, code=2)])
        result = report(old, new)
        self.assert_fields(result["new_unparsed"][0], kind="array_candidate", stream="checkpoint")
        guard = result["routes"]["TrackedRewards"]
        self.assertEqual(guard["verdict"], "HOLD")
        self.assertIn("new_raw_signature", guard["reasons"])
        self.assertIn("unseen_enum_code", guard["reasons"])

    def test_unknown_patch_proposal_points_to_actual_changes(self):
        old = manifest(*route_groups("movement"))
        new = deepcopy(old)
        new["replay_build"] = p.PREFIX + "13.12"
        new["net_field_export_groups"][0]["fields"][0]["compatible_checksum"] += 1
        result = report(old, new)
        plan = result["scaffold"]["proposed_routes"]["movement"]
        self.assert_fields(plan, enabled=False, reviewed_profile=None, change_indices=[0])
        self.assertEqual(result["changes"][0]["status"], "CRC_CHANGED")

    def test_inspect_protocol_and_manifest_branch_agreement(self):
        header = dict(replay_version=dict(major=5, minor=3, patch=2, branch=p.PREFIX + "13.11",
                                          changelist=1), network_version=19,
                      engine_network_protocol_version=32, game_network_protocol_version=0)
        self.assertEqual(p.metadata({"header": header}).protocols, {(19, 32, 0)})
        with self.assertRaises(ValueError):
            p.metadata({"header": header, "replay_build": p.PREFIX + "china-13.11"})

    def test_money_management_is_independent_of_round_infos(self):
        old = manifest(group(p.MONEY, (2, "Money", 2437143533), (3, "TotalMoneyGranted", 3974878511)),
                       release="11.11")
        new = manifest(group(p.MONEY, (2, "Money", 2437143533), (3, "StartOfRoundMoney", 920301311),
                             (4, "TotalMoneyGranted", 3974878511)), release="12.00")
        result = report(old, new)
        self.assert_fields(result["routes"]["money_management"], verdict="HANDLE_SHIFTED", profile_changed=True)
        self.assertFalse(result["routes"]["round_economy"]["profile_changed"])
        self.assertFalse(result["routes"]["inventory_slots"]["profile_changed"])
        self.assertEqual(report(new, new)["routes"]["money_management"]["verdict"], "READY")

    def test_participant_parent_moves_with_stable_result_parent(self):
        def doc(release, slot):
            return manifest(group(p.team_state.GAME[0], (81, "RoundResults", 1690573007),
                                  (slot, "RoundParticipantsInfos", 200612341)), release=release)

        routes = report(doc("13.06", 124), doc("13.08", 105))["routes"]
        self.assert_fields(routes["bomb_participants"], verdict="HANDLE_SHIFTED", profile_changed=True)
        self.assertFalse(routes["bomb_results"]["profile_changed"])

    def test_phase_call_and_input_policy_change_on_distinct_evidence(self):
        old = manifest(*route_groups("input", "13.10"), release="13.10")
        new = dict(old, replay_build=p.PREFIX + "13.11")
        result = report(old, new)
        self.assertEqual(result["changes"], [])
        self.assert_fields(result["routes"]["input"], verdict="HOLD", profile_changed=True)
        self.assertEqual(p.profiles(p.PREFIX + "12.10")["input"].profile, "zero_only_no_relinquish")
        self.assertEqual(p.profiles(p.PREFIX + "china-13.11")["input"].profile, "zero_only")
        ctrl = p.phase.REPLAY + p.CNC
        before = manifest(group(ctrl, (20, "ClientGamePhaseBegin", 2539044092),
                                (21, "ClientGamePhaseEnded", 506138309)), release="13.10")
        after = manifest(group(ctrl, (21, "ClientGamePhaseBegin", 2539044092),
                               (22, "ClientGamePhaseEnded", 506138309)))
        routes = report(before, after)["routes"]
        self.assert_fields(routes["controller_phase"], verdict="HANDLE_SHIFTED", profile_changed=True)
        self.assertFalse(routes["bomb_phase"]["profile_changed"])

    def test_score_pointer_team_and_phase_are_independent(self):
        score = p.team_state.PLAYER_STATE_GROUPS[0]
        before = manifest(group(score, (34, "PlayerScoreComponent", 2775027286)), release="12.05")
        after = manifest(group(score, (37, "PlayerScoreComponent", 2775027286)), release="12.06")
        self.assertEqual(report(before, after)["routes"]["bomb_score"]["verdict"], "HANDLE_SHIFTED")
        before = manifest(group(p.team_state.TEAM, (2, "241", 965928656)), release="12.09")
        after = manifest(group(p.team_state.TEAM, (3, "241", 965928656)), release="12.10")
        routes = report(before, after)["routes"]
        self.assert_fields(routes["team_code"], verdict="HANDLE_SHIFTED", profile_changed=True)
        self.assertFalse(routes["bomb_score"]["profile_changed"])
        for version, expected in (("13.04", 111), ("13.05", 115), ("13.06", 115), ("13.08", 96),
                                  ("13.09", 103), ("13.11", 103), ("china-13.11", 103)):
            self.assertEqual(p.profiles(p.PREFIX + version)["bomb_phase"].required[0].handle, expected)

    def test_actual_result_siblings_have_independent_checksums(self):
        # WinningTeam at 50 is a match result. The other is a nested round result.
        groups = route_groups("bomb_results")
        groups[0]["fields"].append(dict(name="WinningTeam", handle=50, compatible_checksum=2491438094))
        data = manifest(*groups)
        self.assertEqual(report(data, data)["routes"]["bomb_results"]["verdict"], "READY")

    def test_changed_profile_holds_matching_declarations(self):
        old = manifest(*route_groups("ActiveBlinds"), release="13.10")
        new = dict(old, replay_build=p.PREFIX + "13.11")
        row = report(old, new)["routes"]["ActiveBlinds"]
        self.assert_fields(row, profile_changed=True, verdict="HOLD")
        self.assertIn("profile_changed", row["reasons"])


class Parquet(TempDirTestCase):
    def test_checkpoint_join_does_not_mix_scopes(self):
        first, second = route_groups("movement")
        second["declared_slots"] = 6
        directory = self.tmp()
        checkpoints(directory, [[first], [second]])
        s = p.from_export(directory, manifest())
        self.assertEqual(len(s.fields), 4)
        self.assertFalse(s.witnesses)
        checkpoints(directory, [[first, second], [second]])
        complete = p.from_export(directory, manifest())
        self.assertIn(("checkpoint", "movement"), complete.witnesses)
        self.assertEqual(s.fields, complete.fields)

    def test_parquet_checkpoint_only_change(self):
        directory = self.tmp()
        data = manifest()
        g = group("test", (1, "Repeated", 7, "Int32"))
        checkpoints(directory, [[g]])
        original = p.from_export(directory, data)
        g["fields"][0]["field_type"] = "Float"
        checkpoints(directory, [[g]])
        new = p.from_export(directory, data)
        self.assert_fields(p.compare(original, new)["changes"][0], status="CRC_CHANGED", stream="checkpoint")

    def test_missing_companion_and_orphan_field(self):
        directory = self.tmp()
        checkpoints(directory, [[group("g", (0, "field", 1))]])
        file = directory / "checkpoint_export_groups.parquet"
        file.unlink()
        sample = p.from_export(directory, manifest())
        self.assertIn("incomplete_checkpoint_pair", sample.issues)
        self.assertIn("checkpoint_declarations", sample.missing)
        pq.write_table(pa.Table.from_pylist([dict(checkpoint_index=0, ordinal=99, group_path="g")]), file)
        with self.assertRaises(ValueError):
            p.from_export(directory, manifest())

    def test_duplicate_and_invalid_slots(self):
        directory = self.tmp()
        checkpoints(directory, [[dict(group("g", (1, "a", 10), (1, "b", 20)), declared_slots=1)]])
        self.assertEqual(p.from_export(directory, manifest()).issues, {"invalid_slot", "duplicate_handle"})

        groups = route_groups("movement")
        groups[1]["declared_slots"] = 6
        checkpoints(directory, [groups])
        valid = p.from_export(directory, manifest())
        self.assertEqual(p.compare(valid, valid)["routes"]["movement"]["verdict"], "READY")
        # The wire identity is untouched, but an in-range physical slot lies about its handle.
        path = directory / "checkpoint_export_fields.parquet"
        with pq.ParquetFile(path) as source:
            rows = source.read().to_pylist()
        rows[0]["slot"] += 1
        pq.write_table(pa.Table.from_pylist(rows), path)
        damaged = p.from_export(directory, manifest())
        self.assertEqual(damaged.fields, valid.fields)
        self.assertEqual(damaged.issues, {"invalid_slot"})
        self.assertEqual(p.compare(valid, damaged)["routes"]["movement"]["verdict"], "HOLD")
        groups[0]["fields"][0]["slot"] = rows[0]["slot"]
        self.assertIn("invalid_slot", sample(manifest(checkpoints=groups)).issues)

    def test_dictionary_field_codes_and_signatures(self):
        directory = self.tmp()
        base = dict(group_path="test", field_name="241", compatible_checksum=965928656,
                    handle=1, bit_count=8, raw_bits=b"\x03", value_i64=None,
                    value_str=None, value_bool=None, value_f64=None)
        rows = [base, dict(base, field_name="notTeam", value_i64=5),
                dict(base, field_name=p.ground.REP_LAYOUT_TAIL, compatible_checksum=None),
                dict(base, group_path=p.blind_manager.GROUP, field_name="ActiveBlinds", compatible_checksum=3853965310,
                     bit_count=16, raw_bits=b"\x00\x00"),
                dict(base, field_name=None, compatible_checksum=None)]
        table = pa.Table.from_pylist(rows)
        for name in ("group_path", "field_name"):
            table = table.set_column(table.schema.get_field_index(name), name, table[name].dictionary_encode())
        pq.write_table(table, directory / "fields.parquet", row_group_size=2)
        s = p.from_export(directory, manifest())
        self.assertEqual(s.codes, {(965928656, 3)})
        self.assertEqual(s.blinds, {0})
        self.assertTrue(any(row[2] == p.ground.REP_LAYOUT_TAIL for row in s.raw))

    def test_static_actors_and_nonopens_ignored(self):
        directory = self.tmp()
        rows = [dict(actor_net_guid=n, event=e, class_path=label)
                for n, e, label in ((1, "open", "Static"), (2, "close", "Closed"), (4, "open", "Dynamic"))]
        pq.write_table(pa.Table.from_pylist(rows), directory / "actors.parquet")
        self.assertEqual(p.from_export(directory, manifest()).classes, {"Dynamic"})

    def test_bad_blind_window_cannot_pass(self):
        doc = manifest(*route_groups("ActiveBlinds"))
        original, new = sample(doc), sample(doc)
        p.blind_shape(new, b"\x08\x00", 16)
        self.assertIn("blind_shape", new.issues)
        self.assertEqual(p.compare(original, new)["routes"]["ActiveBlinds"]["verdict"], "HOLD")

    def test_bookmark_shape_clock_and_framing(self):
        opaque = b"-".join(b"a" * width for width in (8, 4, 4, 4, 12)) + b"\0"
        name = b"EReplayEventGroup::Bookmark\0"
        payload = struct.pack("<II", 12, len(opaque)) + opaque + struct.pack("<I", len(name)) + name
        payload += struct.pack("<f", 1.25)
        row = dict(group="bookmark", metadata="", time1=1250, time2=1250, payload_size=len(payload),
                   raw_payload=payload)
        self.assertTrue(p.bookmark_ok(row))
        for change in (dict(time1=1251), dict(time1=1299, time2=1299), dict(metadata="x"),
                       dict(raw_payload=payload[:-1]), dict(raw_payload=payload + b"\0")):
            self.assertFalse(p.bookmark_ok(dict(row, **change)))
        directory = self.tmp()
        pq.write_table(pa.Table.from_pylist([row]), directory / "events.parquet")
        s = p.from_export(directory, manifest())
        self.assertEqual(s.bookmarks, 1)
        self.assertIn("verify_container_framing", p.compare(s, s)["routes"]["bookmarks"]["reasons"])
        self.assertNotIn(opaque[:-1].decode(), json.dumps(p.compare(s, s)))


class Publication(TempDirTestCase):
    def setUp(self):
        self.root = self.tmp()
        self.left, self.right = self.root / "first.json", self.root / "second.json"
        self.left.write_text(json.dumps(manifest()), encoding="utf-8")
        self.right.write_text(json.dumps(manifest(group("example", (0, "test", 2)))), encoding="utf-8")
        self.args = ["--baseline", str(self.left), "--target", str(self.right)]

    def test_json_and_markdown_roundtrip(self):
        out = self.root / "out"
        self.assertEqual(p.main(self.args + ["--format", "both", "--out", str(out)]), 0)
        data = (self.root / "out.json").read_text(encoding="utf-8")
        md = (self.root / "out.md").read_text(encoding="utf-8")
        self.assert_fields(json.loads(data), version=1, schema="vrfkit.patch_onboard", decision="HOLD")
        self.assertIn("## Route review", md)
        self.assertIn("- [ ]", md)
        for option, expected in (("json", data), ("markdown", md)):
            with redirect_stdout(StringIO()) as stdout:
                self.assertEqual(p.main(self.args + ["--format", option]), 0)
            self.assertEqual(stdout.getvalue(), expected)

    def test_redaction_with_hostile_text_in_every_report_surface(self):
        canary = "PRIVATE_SENTINEL"
        opaque = "-".join("b" * n for n in (8, 4, 4, 4, 12))
        secret = str(self.root / canary) + "#" + opaque
        doc = dict(manifest(group(secret, (0, secret, 1, secret))), replay_build=secret,
                   replay_version=secret, source_file=secret, players=[secret], class_paths=[secret],
                   level_names_and_times=[dict(name=secret)], game_specific_data=[secret],
                   unparsed=[dict(group_path=secret, field_name=secret, handle=2)])
        self.right.write_text(json.dumps(doc), encoding="utf-8")
        for fmt in ("json", "markdown"):
            with redirect_stdout(StringIO()) as out, redirect_stderr(StringIO()) as err:
                self.assertEqual(p.main(self.args + ["--format", fmt]), 0)
            for marker in (canary, opaque, str(self.root)):
                self.assertNotIn(marker, out.getvalue() + err.getvalue())
            self.assertIn("ref-", out.getvalue())

    def test_duplicate_json_and_failed_publication_leave_prior_output(self):
        out = self.root / "out"
        out.write_text("prior", encoding="utf-8")
        for text in ('{"a":0,"a":1}', '{"a":1e3000}', "[]"):
            self.right.write_text(text, encoding="utf-8")
            with redirect_stderr(StringIO()) as err:
                self.assertEqual(p.main(self.args + ["--out", str(out)]), 2)
            self.assertNotIn(str(self.root), err.getvalue())
            self.assertEqual(out.read_text(encoding="utf-8"), "prior")

    def test_no_aliases_and_no_path_leak_on_error(self):
        prior = self.left.read_bytes()
        with redirect_stderr(StringIO()) as err:
            self.assertEqual(p.main(self.args + ["--out", str(self.left)]), 2)
            self.assertEqual(p.main(self.args + ["--format", "both"]), 2)
        self.assertNotIn(str(self.root), err.getvalue())
        self.assertEqual(self.left.read_bytes(), prior)
        with self.assert_cli_rejected() as err:
            p.main(self.args + ["--format", str(self.root)])
        self.assertNotIn(str(self.root), err.getvalue())

    def test_paired_output_rolls_back_second_failure(self):
        first, second = self.root / "report.json", self.root / "report.md"
        for path in (first, second):
            path.write_text("prior", encoding="utf-8")
        replace = p.atomic_io.os.replace

        def fail_second(source, target):
            if target == second:
                raise OSError(str(self.root))
            return replace(source, target)

        with patch.object(p.atomic_io.os, "replace", side_effect=fail_second), redirect_stderr(StringIO()) as err:
            self.assertEqual(p.main(self.args + ["--format", "both", "--out", str(self.root / "report")]), 2)
        self.assertNotIn(str(self.root), err.getvalue())
        for path in (first, second):
            self.assertEqual(path.read_text(encoding="utf-8"), "prior")

    def test_private_export_cleaned_and_subprocess_errors_suppressed(self):
        target = self.root / ("input" + ".vrf")
        target.touch()
        paths = []
        header = {"header": {"replay_version": dict(branch=p.PREFIX + "13.11", major=5, minor=3, patch=2,
                                                      changelist=70)}}

        def fake(cmd, **kw):
            if cmd[1] == "inspect":
                self.assertIn("--redact-identifiers", cmd)
                return subprocess.CompletedProcess(cmd, 0, stdout=json.dumps(header).encode())
            self.assertIn("--checkpoints", cmd)
            self.assertEqual(kw["stderr"], subprocess.DEVNULL)
            export = Path(cmd[cmd.index("--out") + 1])
            paths.append(export.parent)
            export.mkdir()
            (export / "manifest.json").write_text(json.dumps(manifest()), encoding="utf-8")
            return subprocess.CompletedProcess(cmd, 0)

        with patch.object(p.subprocess, "run", side_effect=fake):
            self.assertEqual(p.read(target, "vrfkit").branch, p.PREFIX + "13.11")
        self.assertEqual(len(paths), 1)
        self.assertFalse(paths[0].exists())
        with patch.object(p.subprocess, "run", side_effect=subprocess.CalledProcessError(1, str(self.root))):
            with redirect_stderr(StringIO()) as err:
                self.assertEqual(p.main(self.args[:3] + [str(target), "--vrfkit", "vrfkit"]), 2)
        self.assertNotIn(str(self.root), err.getvalue())

    def test_inspection_only_future_header_preserved(self):
        path = self.root / ("input" + ".vrf")
        path.touch()
        header = {"header": {"replay_version": dict(branch=p.PREFIX + "14.00", major=5, minor=3, patch=2,
                                                      changelist=88)}}
        results = [subprocess.CompletedProcess([], 0, stdout=json.dumps(header).encode()),
                   subprocess.CompletedProcess([], 1)]
        with patch.object(p.subprocess, "run", side_effect=results):
            target = p.read(path, "vrfkit")
        self.assertEqual(target.branch, p.PREFIX + "14.00")
        self.assertIn("export_unavailable", target.issues)
        self.assertEqual(p.compare(sample(manifest()), target)["changes"], [])


if __name__ == "__main__":
    unittest.main()
