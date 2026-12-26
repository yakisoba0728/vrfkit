"""Synthetic classification audit over the original preserved rows."""
from collections import Counter
import json
import unittest
from unittest.mock import patch

import pyarrow as pa

from support import TempDirTestCase, malformed_manifests, read_parquet, run_cli, write_rows
import check_preserved_windows as audit
from test_gameplay_effects import GROUP, body, generate, native, row, tail
from test_extract_ground_volumes import manifest_groups, window_row
from test_recovered_rpcs import ARMOR, command, unresolved
from wire_fixtures import BitWriter, field_row

U = "__vrfkit_unresolved_class_net_cache_payload__"
T = "__vrfkit_unparsed_rep_layout_tail__"
BARE = "AbilitiesAndBuffsComponent"
PATCH = "/Script/DynamicVolume.GroundVolumeComponent"
BUILD = "++Ares-Core+release-13.01"


def pair():
    bits = body()
    return [row(BARE, U, 0xffffffff, tail(bits), 30, 10),
            row(BARE, "_cnc_h1", 1, bits, 30, 10)]


def counters(whole, tails, pairs, width):
    # The net failure counter includes preserved post-RepLayout windows.
    return {"net": {"unresolved_rpc_payloads_preserved": whole + tails,
                    "rpc_stream_failures": whole + tails, "skipped_bits": width},
            "sink": {"rep_layout_cnc_tails_preserved": tails,
                     "cnc_bruteforce_payloads_attempted": pairs, "cnc_bruteforce_payloads_unwalked": 0}}


def setup(root, main, checkpoints=(), **kwargs):
    source = generate(root, main, checkpoints, build=BUILD, **kwargs)
    manifest = source / "manifest.json"
    data = json.loads(manifest.read_text(encoding="utf-8"))
    quality = {}
    for which, records in ((quality, main), (quality.setdefault("checkpoints", {}), checkpoints)):
        counts = Counter(r["field_name"] for r in records)
        pairs = sum(r["field_name"] == U and r["group_path"] == BARE for r in records)
        width = sum(r["bit_count"] for r in records if r["field_name"] in (U, T))
        which.update(counters(counts[U], counts[T], pairs, width))
    data["quality"] = quality
    data["net_field_export_groups"].extend(manifest_groups())
    data["net_field_export_groups"].append({"path": ARMOR, "fields": [
        dict(handle=0, name="MulticastClearDamageOwner", compatible_checksum=3028079814)]})
    manifest.write_text(json.dumps(data), encoding="utf-8")

    def extend(name, extra):
        path = source / (name + ".parquet")
        table = read_parquet(path)
        write_rows(path, [*table.to_pylist(), *extra], table.schema)

    extend("checkpoint_export_groups", [
        dict(checkpoint_index=0, ordinal=3, path_name_index=71, group_path=PATCH + "_ClassNetCache",
             declared_slots=2)])
    extend("net_guids", [dict(net_guid=40, path="AttachedDamageSection", outer_net_guid=22)])
    extend("actors", [dict(event="open", actor_net_guid=22, class_path="Example.LightArmorItem_C")])
    return source


def bare_patch():
    return field_row(group_path="PatchVolume", field_name=U, handle=0xffffffff, time_ms=10,
                     packet_id=2, channel_index=3, actor_net_guid=20, object_net_guid=30, **window_row())


def arm():
    return unresolved("AttachedDamageSection", command(0, 2))


def checkpoint():
    return row(GROUP, T, 0, tail(body()), 32, 30, checkpoint_index=0, checkpoint_id="synthetic")


class PreservedTests(TempDirTestCase):
    def test_disjoint_primary_rows_in_both_streams(self):
        main = [arm(), *pair(), native(body()), bare_patch(),
                row(GROUP, T, 0, tail(body()), 32, 28),
                {**bare_patch(), "field_name": T, "group_path": PATCH, "handle": 0}]
        src = setup(self.tmp(), main, [checkpoint()])
        result = audit.check(src)
        self.assertTrue(result["ok"])
        main_result = result["fields"]
        self.assertEqual(main_result["routes"], {
            "rpc": 1, "abilities_parent": 1, "patch_cnc": 1, "rep_layout_tail": 1, "patch_tail": 1})
        self.assertEqual(main_result["counts"]["input_bits"],
                         sum(q["bit_count"] for q in main if q["field_name"] in (U, T)))
        self.assertEqual(main_result["counts"]["decoded"], 5)
        self.assertEqual(main_result["counts"]["whole"], 3)
        self.assertEqual(main_result["counts"]["tails"], 2)
        self.assertEqual(sum(main_result["route_bits"].values()), main_result["counts"]["input_bits"])
        self.assertEqual(main_result["route_bits"]["abilities_parent"], main[1]["bit_count"])
        self.assertEqual(main_result["counts"]["paired_children"], 1)
        self.assertEqual(result["checkpoint_fields"]["routes"], {"rep_layout_tail": 1})
        self.assertEqual(run_cli(audit.main, "--export-dir", str(src))[0], 0)

    def test_checkpoint_field_and_registry_labels_must_agree(self):
        for name in ("export_fields", "export_groups", "net_guids", "actors"):
            with self.subTest(table=name):
                src = setup(self.tmp(), [], [checkpoint()])
                path = src / ("checkpoint_" + name + ".parquet")
                write_rows(path, [dict(row, checkpoint_id="changed") for row in read_parquet(path).to_pylist()])
                code, _, errors = run_cli(audit.main, "--export-dir", src)
                self.assertEqual(code, 1)
                self.assertNotIn(str(src), errors)

    def test_reused_rpc_records_must_have_real_unsigned_ordinals_and_exact_coordinate_types(self):
        for key, alias in (("physical_row_ordinal", False), ("physical_row_ordinal", 0.),
                           ("channel_index", 1.), ("actor_net_guid", 22.)):
            src = setup(self.tmp(), [arm()])
            registry, actors = audit.registries(src, False)
            record, = audit.rpc.observations(src, audit.rpc.schema_for(src), registry[None], actors[None])
            if key == "physical_row_ordinal":
                record[key] = alias
            else:
                record["identity"][key] = float(record["identity"][key])
            with self.subTest(key=key, value=alias):
                self.assertFalse(audit.check(src, records=[record])["ok"])

    def test_preserved_primary_and_child_projections_are_raw_only(self):
        for rows, i in ((pair(), 0), (pair(), 1), ([bare_patch()], 0), ([arm()], 0)):
            rows[i]["value_bool"] = False
            with self.subTest(name=rows[i]["group_path"], i=i):
                result = audit.check(setup(self.tmp(), rows))["fields"]
                self.assertEqual(result["counts"]["rejected"], 1)
                self.assertFalse(result["routes"])

    def test_patch_primaries_with_missing_coordinates_cannot_be_counted(self):
        for key in ("time_ms", "packet_id", "actor_net_guid", "channel_index"):
            bad = dict(bare_patch(), **{key: None})
            with self.subTest(key=key):
                self.assertEqual(audit.check(setup(self.tmp(), [bad]))["fields"]["errors"],
                                 {"window_coordinates": 1})

    def test_nonintegral_coordinates_never_match_a_preserved_parent(self):
        for key in ("time_ms", "packet_id", "actor_net_guid", "handle", "channel_index"):
            parent, child = pair()
            parent[key] = float(parent[key])
            with self.subTest(key=key), patch.object(audit, "selected", return_value=enumerate([parent, child])):
                src = setup(self.tmp(), pair())
                self.assertFalse(audit.check(src)["fields"]["ok"])

    def test_bad_parent_or_bad_child_never_counts_as_success(self):
        for change in (dict(packet_id=9), dict(channel_index=6), dict(actor_net_guid=12),
                       dict(object_net_guid=22), dict(time_ms=42), dict(compatible_checksum=5),
                       dict(handle=0), dict(bit_count=1), dict(raw_bits=b"")):
            parent, child = pair()
            src = setup(self.tmp(), [parent, {**child, **change}])
            self.assertFalse(audit.check(src)["ok"], change)
        for change in (dict(raw_bits=b""), dict(handle=0), dict(compatible_checksum=5),
                       dict(bit_count=1), dict(raw_bits=None)):
            parent, child = pair()
            self.assertFalse(audit.check(setup(self.tmp(), [{**parent, **change}, child]))["ok"])

    def test_orphan_inserted_row_and_duplicate_child(self):
        parent, child = pair()
        for main in ([child], [parent], [parent, field_row(), child],
                     [parent, child, child], [child, parent]):
            self.assertFalse(audit.check(setup(self.tmp(), main))["ok"])
        last = audit.check(setup(self.tmp(), [parent]))["fields"]
        self.assertEqual((last["counts"]["windows"], last["counts"]["rejected"]), (1, 1))
        self.assertEqual(last["first_error_ordinal"], {"missing_child": 0})

    def test_missing_child_preserves_next_primary_and_its_ordinal(self):
        parent, child = pair()
        src = setup(self.tmp(), [parent, arm(), child, *pair()])
        main = audit.check(src)["fields"]
        self.assertEqual((main["counts"]["windows"], main["counts"]["decoded"],
                          main["counts"]["rejected"]), (3, 2, 1))
        self.assertEqual(main["routes"], {"rpc": 1, "abilities_parent": 1})
        self.assertEqual(main["first_error_ordinal"], {"missing_child": 0, "orphan_child": 2})

    def test_overlapping_call_cannot_also_count_as_an_effect_or_patch(self):
        for rows in (pair(), [bare_patch()]):
            record = {"physical_row_ordinal": 0}
            result = audit.check(setup(self.tmp(), rows), records=[record])
            self.assertFalse(result["ok"])
            self.assertEqual(result["fields"]["errors"], {"overlap": 1})
            self.assertFalse(result["fields"]["routes"])

    def test_ground_rejection_and_empty_body_stay_in_the_denominator(self):
        row = bare_patch()
        bad = setup(self.tmp(), [{**row, "compatible_checksum": 1}])
        self.assertEqual(audit.check(bad)["fields"]["errors"], {"route_identity": 1})
        for data, width in ((b"", 0), (bytes([1]), 1), (bytes([0]), 1)):
            src = setup(self.tmp(), [{**row, "raw_bits": data, "bit_count": width}])
            main = audit.check(src)["fields"]
            self.assertFalse(main["ok"])
            self.assertEqual((main["counts"]["input_bits"], main["counts"]["rejected"]), (width, 1))

    def test_cli_does_not_print_source_paths_or_player_identifiers(self):
        path = self.tmp() / "synthetic-private-replay"
        code, stdout, stderr = run_cli(audit.main, "--export-dir", str(path))
        self.assertNotEqual(code, 0)
        self.assertNotIn(path.name, stdout + stderr)

    def test_wall_trap_uses_its_own_class_and_the_same_effect_schema(self):
        cls = "/Game/Characters/Nox/S0/Ability_Q/GameObject_Nox_WallTrap.GameObject_Nox_WallTrap_C"
        rows = [row("AbilitySystemComp", U, 0xffffffff, tail(body()), 34, 10)]
        checked = audit.check(setup(self.tmp(), rows, target=cls))
        self.assertTrue(checked["ok"])
        self.assertEqual(checked["fields"]["routes"], {"trap_cnc": 1})
        self.assertFalse(audit.check(setup(self.tmp(), rows))["ok"])

    def test_valid_but_different_body_cannot_substitute_for_child(self):
        parent, child = pair()
        other = body(key=3)
        self.assertEqual(len(other), child["bit_count"])
        child["raw_bits"] = other.to_bytes()[0]
        self.assertFalse(audit.check(setup(self.tmp(), [parent, child]))["ok"])

    def test_handle_width_length_padding_and_inner_body(self):
        for data in (tail(body(), 2), BitWriter().write(1, 6).packed(2).extend(body()),
                     tail(body()).write(0, 1), tail(BitWriter().write(1, 1))):
            parent, child = pair()
            parent["raw_bits"], parent["bit_count"] = data.to_bytes()
            self.assertFalse(audit.check(setup(self.tmp(), [parent, child]))["ok"])
        parent, child = pair()
        raw = parent["raw_bits"]
        self.assertTrue(parent["bit_count"] % 8)
        parent["raw_bits"] = raw[:-1] + bytes([raw[-1] | 128])
        self.assertFalse(audit.check(setup(self.tmp(), [parent, child]))["ok"])

    def test_orphan_route_bad_rpc_and_wrong_checkpoint_scope(self):
        unknown = {**arm(), "group_path": "Unexpected"}
        invalid = {**arm(), "raw_bits": bytes([3, 0])}
        src = setup(self.tmp(), [unknown, invalid, arm()], [checkpoint()], wrong_checkpoint=True)
        result = audit.check(src)
        self.assertFalse(result["ok"])
        self.assertEqual(result["fields"]["counts"]["decoded"], 1)
        self.assertEqual(result["fields"]["counts"]["rejected"], 2)
        self.assertEqual(result["checkpoint_fields"]["counts"]["rejected"], 1)
        self.assertNotEqual(run_cli(audit.main, "--export-dir", str(src))[0], 0)

    def test_manifest_counter_drift_in_either_stream(self):
        for where, owner, key in (("fields", "net", "unresolved_rpc_payloads_preserved"),
                                  ("fields", "net", "skipped_bits"),
                                  ("checkpoint_fields", "net", "rpc_stream_failures"),
                                  ("checkpoint_fields", "net", "skipped_bits"),
                                  ("fields", "sink", "cnc_bruteforce_payloads_attempted"),
                                  ("fields", "sink", "cnc_bruteforce_payloads_unwalked"),
                                  ("checkpoint_fields", "sink", "rep_layout_cnc_tails_preserved")):
            src = setup(self.tmp(), pair(), [checkpoint()])
            path = src / "manifest.json"
            data = json.loads(path.read_text(encoding="utf-8"))
            (data["quality"] if where == "fields" else data["quality"]["checkpoints"])[owner][key] += 1
            path.write_text(json.dumps(data), encoding="utf-8")
            result = audit.check(src)
            self.assertFalse(result["ok"])
            self.assertIn(key, result[where]["mismatches"])

    def test_malformed_manifest_fails_cleanly_without_leaking_paths(self):
        root = self.tmp() / "synthetic-private-replay"
        root.mkdir()
        src = setup(root, [])
        path = src / "manifest.json"
        data = json.loads(path.read_text(encoding="utf-8"))
        cases = (
            *malformed_manifests(data),
            ("quality list", json.dumps({**data, "quality": []})),
            ("quality owner list", json.dumps({**data, "quality": {**data["quality"], "net": []}})),
            ("quality checkpoints list",
             json.dumps({**data, "quality": {**data["quality"], "checkpoints": []}})),
        )
        for label, text in cases:
            with self.subTest(label=label):
                path.write_text(text, encoding="utf-8", newline="\n")
                code, stdout, stderr = run_cli(audit.main, "--export-dir", src)
                self.assertEqual(code, 1, stdout + stderr)
                self.assertIn("preserved-windows:", stderr)
                self.assertNotIn("Traceback", stdout + stderr)
                self.assertNotIn("synthetic-private-replay", stdout + stderr)
                self.assertEqual(stdout, "")

        minimal = {k: data[k] for k in ("replay_build", "quality", "net_field_export_groups")}
        minimal["net_field_export_groups"] = [
            {"path": g["path"], "fields": g["fields"]} for g in data["net_field_export_groups"]]
        path.write_text(json.dumps(minimal), encoding="utf-8", newline="\n")
        code, stdout, stderr = run_cli(audit.main, "--export-dir", src)
        self.assertEqual(code, 0, stdout + stderr)
        self.assertTrue(json.loads(stdout)["ok"])
        self.assertEqual(stderr, "")

    def test_dictionary_and_plain_masks_select_the_same_rows(self):
        names = [U, T, audit.CHILD, "other", None, U, audit.CHILD, None]
        groups = [BARE, "G", BARE, BARE, BARE, "G", None, None]
        plain = pa.record_batch([pa.array(groups), pa.array(names)],
                                names=["group_path", "field_name"])
        encoded = pa.record_batch(
            [pa.array(groups).dictionary_encode(), pa.array(names).dictionary_encode()],
            names=["group_path", "field_name"])
        expected = [True, True, True, False, None, True, None, None]
        self.assertEqual(audit._mask(plain).to_pylist(), expected)
        self.assertEqual(audit._mask(encoded).to_pylist(), expected)

    def test_recovered_window_requires_the_same_ordinal_identity_and_bits(self):
        src = setup(self.tmp(), [arm()])
        for edit in ("ordinal", "identity", "bits", "duplicate", "no_call", "rejected"):
            def replace(*args):
                source, = original(*args)
                if edit == "ordinal":
                    source["physical_row_ordinal"] += 1
                if edit == "identity":
                    source["identity"]["time_ms"] += 1
                if edit == "bits":
                    source["raw_bits_hex"] = "00"
                if edit == "duplicate":
                    yield source
                if edit == "no_call":
                    source["call"] = None
                if edit == "rejected":
                    source["status"] = "unrecognized"
                yield source

            original = audit.rpc.observations
            with patch.object(audit.rpc, "observations", replace):
                self.assertFalse(audit.check(src)["ok"], edit)


if __name__ == "__main__":
    unittest.main()
