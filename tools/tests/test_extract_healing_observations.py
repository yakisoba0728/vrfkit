import collections, contextlib, copy, io, json, struct, unittest
import pyarrow as pa, pyarrow.parquet as pq

from support import TempDirTestCase, run_cli
import extract_healing_observations as tool
from wire_fixtures import (
    CHECKPOINT_FIELD_SCHEMA as CHECKPOINT_SCHEMA,
    FIELD_SCHEMA as SCHEMA,
    array,
    field_row,
    packed,
)


def ref(v):
    return packed(v), 8 * len(packed(v))


def row(name, crc=None, raw=b"", bits=0, **kw):
    return field_row(dict(time_ms=1000, packet_id=3, channel_index=3, actor_net_guid=40, object_net_guid=41,
                          group_path=tool.OUTER_GROUP, handle=6, field_name=name, compatible_checksum=crc,
                          bit_count=bits, raw_bits=raw), **kw)


def fixture(value=-0.0, causer=True):
    f = struct.pack("<f", value)
    cr, cw = ref(60)
    fields = [(2, cw, cr), (3, 32, f), (4, 32, f), (5, 1, b"\1")]
    parent, pw = array([(0, fields)])
    rows = [
        row("MulticastNotifyHeal.HealTaken", 1894010429, f, 32, value_f64=value),
        row(
            "MulticastNotifyHeal.LifeChangeBySection[0].ChangedComponent",
            None,
            cr,
            cw,
            value_i64=60,
        ),
        row(
            "MulticastNotifyHeal.LifeChangeBySection[0].LifeResult",
            None,
            f,
            32,
            value_f64=value,
        ),
        row(
            "MulticastNotifyHeal.LifeChangeBySection[0].DeltaLife",
            None,
            f,
            32,
            value_f64=value,
        ),
        row(
            "MulticastNotifyHeal.LifeChangeBySection[0].bAliveAfterChange",
            None,
            b"\1",
            1,
            value_bool=True,
        ),
        row("MulticastNotifyHeal.LifeChangeBySection", 163390906, parent, pw),
    ]
    # Typed as the parser types them: the packed ObjectNetGuid in value_i64.
    for n, h, c, v in [
        ("EventInstigator", 7, 3087885251, 12),
        ("EventInstigatorPawn", 8, 3901949544, 50),
    ]:
        z, w = ref(v)
        rows.append(row("MulticastNotifyHeal." + n, c, z, w, value_i64=v))
    if causer:
        z, w = ref(70)
        rows.append(
            row("MulticastNotifyHeal.HealCauser", 546618027, z, w, value_i64=70)
        )
    return rows


def manifest():
    return {
        "net_field_export_groups": [
            {
                "path": tool.OUTER_GROUP,
                "fields": [
                    {
                        "handle": 6,
                        "name": "MulticastNotifyHeal",
                        "compatible_checksum": 791426194,
                    }
                ],
            },
            {
                "path": tool.PARAM_GROUP,
                "fields": [
                    {"handle": h, "name": n, "compatible_checksum": c}
                    for h, (n, c) in tool.DECL.items()
                ],
            },
        ],
        "players": [
            {"character_net_guid": 40, "subject": "recipient"},
            {"character_net_guid": 50, "subject": "source"},
        ],
    }


class Tests(TempDirTestCase):
    def make(self, rows=None, actors=None, checkpoint=None):
        p = self.tmp()
        (p / "manifest.json").write_text(json.dumps(manifest()), encoding="utf-8")
        pq.write_table(
            pa.Table.from_pylist(fixture() if rows is None else rows, schema=SCHEMA), p / "fields.parquet"
        )
        checkpoint_rows = [
            {"checkpoint_index": 0, "checkpoint_id": "cp-0", **item}
            for item in (checkpoint or [])
        ]
        pq.write_table(
            pa.Table.from_pylist(checkpoint_rows, schema=CHECKPOINT_SCHEMA),
            p / "checkpoint_fields.parquet",
        )
        actor_schema = pa.schema(
            [
                ("time_ms", pa.uint32()),
                ("packet_id", pa.uint32()),
                ("channel_index", pa.uint32()),
                ("actor_net_guid", pa.uint32()),
                ("event", pa.string()),
                ("class_path", pa.string()),
            ]
        )
        pq.write_table(
            pa.Table.from_pylist(actors or [], schema=actor_schema),
            p / "actors.parquet",
        )
        guid_schema = pa.schema([("net_guid", pa.uint32()), ("path", pa.string())])
        pq.write_table(
            pa.Table.from_pylist(
                [{"net_guid": 60, "path": "HealthDamageSection"}], schema=guid_schema
            ),
            p / "net_guids.parquet",
        )
        return p

    def set_quality(self, p, enabled):
        data = manifest()
        data["quality"] = {"checkpoints_enabled": enabled, "checkpoints": None}
        (p / "manifest.json").write_text(json.dumps(data), encoding="utf-8")

    def test_section_reports_refuse_a_snapshot_table_that_appears_before_publication(self):
        from unittest.mock import patch
        import section_timeline

        for reader in (tool, tool.sections, section_timeline):
            with self.subTest(reader=reader.__name__):
                folder = self.make()
                self.set_quality(folder, False)
                snapshots = folder / "checkpoint_fields.parquet"
                data = snapshots.read_bytes()
                snapshots.unlink()
                output = folder / "previous.json"
                output.write_bytes(b"previous")
                calls = collections.Counter()
                digest = reader.sha

                def replace(path):
                    calls[path.name] += 1
                    if path.name == "manifest.json" and calls[path.name] == 2:
                        snapshots.write_bytes(data)
                    return digest(path)

                with patch.object(reader, "sha", replace):
                    code, _, error = run_cli(reader.main, "--export", folder, "--out", output)
                self.assertEqual(code, 1, error)
                self.assertIn("input changed", error)
                self.assertEqual(output.read_bytes(), b"previous")


    def test_default_export_without_checkpoint_table_matches_empty_table(self):
        p = self.make()
        self.set_quality(p, False)
        expected = tool.extract(p)
        (p / "checkpoint_fields.parquet").unlink()
        document = tool.extract(p)
        for key in ("input_sha256_before", "input_sha256_after"):
            del expected["provenance"][key]["checkpoint_fields.parquet"]
        expected["source_hashes"].pop("checkpoint_fields.parquet", None)
        self.assertEqual(document, expected)
        self.assertEqual(document["checkpoint_observations"], [])
        self.assertEqual(document["counts"]["checkpoint_selected_rows"], 0)

    def test_explicit_checkpoints_enabled_without_checkpoint_table_still_fails(self):
        p = self.make()
        self.set_quality(p, True)
        (p / "checkpoint_fields.parquet").unlink()
        with self.assertRaisesRegex(FileNotFoundError, r"checkpoint_fields\.parquet"):
            tool.extract(p)

    def test_cli_orders_and_counts_main_and_checkpoint_rows_across_batches(self):
        rows = [dict(row, packet_id=packet) for packet in range(40, 0, -1) for row in fixture(1.5)]
        p = self.make(rows, checkpoint=rows[:27])
        expected = tool.extract(p)
        self.assertEqual(expected["counts"]["amount_validated"], 40)
        self.assertEqual(expected["counts"]["amount_invalid"], 0)
        self.assertEqual(expected["counts"]["checkpoint_selected_rows"], 27)
        self.assertEqual(expected["summaries"]["validated_observations"], 40)
        self.assertEqual(expected["summaries"]["serialized_heal_amount_sum_by_section_path"],
                         {"HealthDamageSection": 60.0})
        self.assertEqual([x["identity"]["packet_id"] for x in expected["observations"]],
                         list(range(1, 41)))
        path = p / "result.json"
        code, stdout, err = run_cli(tool.main, "--export", p, "--out", path)
        self.assertEqual((code, err), (0, ""))
        for name, value in expected["counts"].items():
            self.assertIn(f"  {name}: {json.dumps(value, sort_keys=True)}", stdout.splitlines())
        self.assertIn("export_scan.py", expected["provenance"]["implementation_sha256"])
        self.assertEqual(path.read_bytes(), (json.dumps(expected, sort_keys=True, indent=2) + "\n").encode())

    def test_signed_zero_missing_causer_keeps_valid_amount_and_edges(self):
        p = self.make(fixture(causer=False))
        d = tool.extract(p)
        o = d["observations"][0]
        self.assertEqual(o["amount"]["status"], "validated")
        self.assertEqual(struct.pack("<f", o["amount"]["heal_taken"]), b"\0\0\0\x80")
        self.assertEqual(o["source_corroboration"]["status"], "absent")
        self.assertEqual(
            o["source_corroboration"]["event_instigator_pawn"]["value"], 50
        )
        self.assertTrue(o["recipient_corroboration"]["static_manifest_character"])
        self.assertIn(
            "serialized_heal_amount_sum",
            next(k for k in d["summaries"] if "recipient" in k),
        )

    def test_source_and_recipient_statuses_are_tallied_and_printed_with_zeros(self):
        opened = [{"time_ms": 10, "packet_id": 1, "channel_index": c, "actor_net_guid": g,
                   "event": "open", "class_path": "/Game/X.X_C"} for c, g in ((8, 40), (9, 70))]
        for actors, source, recipient in (
                (None, "no_prior_actor_open", "no_prior_actor_open"),
                (opened, "no_manifest_character_reference", "active")):
            with self.subTest(source=source):
                p = self.make(actors=actors)
                counts = tool.extract(p)["counts"]
                self.assertEqual(counts["source_status"],
                                 {s: int(s == source) for s in tool.SOURCE_STATUSES})
                self.assertEqual(counts["recipient_lifecycle_status"],
                                 {s: int(s == recipient) for s in tool.LIFECYCLE_STATUSES})
                out = p / "out.json"
                with contextlib.redirect_stdout(io.StringIO()) as printed:
                    self.assertEqual(tool.main(["--export", str(p), "--out", str(out)]), 0)
                self.assertIn(f'"{source}": 1', printed.getvalue())
                self.assertIn('"actor_closed": 0', printed.getvalue())

    def test_duplicate_and_disjoint_groups_are_ambiguous(self):
        rows = fixture()
        duplicate = copy.deepcopy(rows[0])
        other = copy.deepcopy(rows[0])
        other["actor_net_guid"] = 99
        other["object_net_guid"] = 100
        p = self.make(rows[:1] + [other] + rows[1:] + [duplicate])
        obs = tool.extract(p)["observations"]
        target = next(x for x in obs if x["identity"]["actor_net_guid"] == 40)
        self.assertIn("duplicate_same_coordinate_member", target["ambiguity_reasons"])
        code, stdout, err = run_cli(tool.main, "--export", p, "--out", p / "ambiguous.json")
        self.assertEqual((code, err), (0, ""))
        self.assertIn("  ambiguous_groups: 2", stdout.splitlines())
        self.assertIn("  amount_invalid: 2", stdout.splitlines())
        self.assertIn("disjoint_physical_segments", target["ambiguity_reasons"])
        rows = fixture()
        rows.insert(6, row("Unrelated", raw=b"\0", bits=1))
        p2 = self.make(rows)
        d = tool.extract(p2)
        self.assertIn("disjoint_physical_segments", d["observations"][0]["ambiguity_reasons"])
        self.assertEqual(d["summaries"]["validated_observations"], 0)

    def test_same_time_lifecycle_is_unresolved_and_direct_edges_remain(self):
        actors = [
            {
                "time_ms": 1000,
                "packet_id": 1,
                "channel_index": 9,
                "actor_net_guid": 70,
                "event": "open",
                "class_path": "/Game/Characters/X/Abilities/A.A_C",
            }
        ]
        p = self.make(actors=actors)
        s = tool.extract(p)["observations"][0]["source_corroboration"]
        self.assertEqual(s["status"], "lifecycle_boundary_same_time")
        self.assertEqual(s["event_instigator"]["value"], 12)

    def test_raw_typed_mismatch_fails_atomically(self):
        rows = fixture(1.0)
        rows[0]["value_f64"] = 2.0
        p = self.make(rows)
        out = p / "out.json"
        out.write_text("old", encoding="utf-8")
        self.assertEqual(tool.main(["--export", str(p), "--out", str(out)]), 1)
        self.assertEqual(out.read_text(encoding="utf-8"), "old")

    def test_checkpoint_rows_are_preserved_separately(self):
        first = {
            "checkpoint_index": 2,
            "checkpoint_id": "cp-a",
            **copy.deepcopy(fixture()[0]),
        }
        second = {
            "checkpoint_index": 7,
            "checkpoint_id": "cp-b",
            **copy.deepcopy(fixture()[0]),
        }
        cp = [first, second]
        p = self.make(checkpoint=cp)
        d = tool.extract(p)
        self.assertEqual(d["counts"]["checkpoint_selected_rows"], 2)
        self.assertEqual(
            [
                (x["checkpoint_index"], x["checkpoint_id"])
                for x in d["checkpoint_observations"]
            ],
            [(2, "cp-a"), (7, "cp-b")],
        )

    def test_optional_declarations_may_be_jointly_absent_with_no_source_rows(self):
        p = self.make(fixture(causer=False)[:6])
        data = manifest()
        data["net_field_export_groups"][1]["fields"] = [
            x for x in data["net_field_export_groups"][1]["fields"] if x["handle"] <= 5
        ]
        (p / "manifest.json").write_text(json.dumps(data), encoding="utf-8")
        result = tool.extract(p)
        self.assertEqual(result["counts"]["amount_validated"], 1)
        self.assertEqual(
            result["observations"][0]["source_corroboration"]["status"], "absent"
        )

    def test_observed_undeclared_optional_edge_and_changed_declaration_fail(self):
        p = self.make()
        data = manifest()
        data["net_field_export_groups"][1]["fields"] = [
            x for x in data["net_field_export_groups"][1]["fields"] if x["handle"] != 9
        ]
        (p / "manifest.json").write_text(json.dumps(data), encoding="utf-8")
        with self.assertRaisesRegex(tool.IntegrityError, "lacks its declaration"):
            tool.extract(p)
        data = manifest()
        next(
            x for x in data["net_field_export_groups"][1]["fields"] if x["handle"] == 7
        )["compatible_checksum"] = 1
        (p / "manifest.json").write_text(json.dumps(data), encoding="utf-8")
        with self.assertRaisesRegex(tool.InputError, "optional heal parameter"):
            tool.extract(p)

    def test_a_declared_unknown_parameter_is_a_schema_error(self):
        p = self.make(fixture() + [row("MulticastNotifyHeal.HealSource", 12345, b"\0", 1)])
        data = manifest()
        data["net_field_export_groups"][1]["fields"].append(
            {"handle": 6, "name": "HealSource", "compatible_checksum": 12345})
        (p / "manifest.json").write_text(json.dumps(data), encoding="utf-8")
        o = tool.extract(p)["observations"][0]
        self.assertEqual(o["amount"]["status"], "invalid")
        self.assertIn("foreign_or_invalid_schema", o["ambiguity_reasons"])
        self.assertEqual(o["schema_errors"], [{"source_row": 9, "error": "unknown heal parameter row"}])

    def test_another_routes_declarations_do_not_gate_healing(self):
        p = self.make()
        data = manifest()
        field = {"handle": 0, "name": "DamageTaken", "compatible_checksum": 373546733}
        data["net_field_export_groups"].append({
            "path": "/Script/ShooterGame.DamageableComponent:MulticastNotifyDamage_Point",
            "fields": [field, field]})
        (p / "manifest.json").write_text(json.dumps(data), encoding="utf-8")
        self.assertEqual(tool.extract(p)["counts"]["amount_validated"], 1)

    def test_malformed_declaration_objects_fail_controlled(self):
        for label, mutate in (
            ("non-object group", lambda d: d.update(net_field_export_groups=[1])),
            ("non-object outer field", lambda d: d["net_field_export_groups"][0].update(fields=[1])),
            ("non-object param field", lambda d: d["net_field_export_groups"][1].update(fields=[1])),
        ):
            with self.subTest(label=label):
                p = self.make()
                data = manifest()
                mutate(data)
                (p / "manifest.json").write_text(json.dumps(data), encoding="utf-8")
                out = p / "out.json"
                self.assert_export_refused(tool.main, p, out)

    def test_declaration_rejects_aliases_preserves_legacy(self):
        def param(data, name):
            return next(x for x in data["net_field_export_groups"][1]["fields"]
                        if x["name"] == name)

        for label, edit in (
            ("required handle bool", lambda d: param(d, "LifeChangeBySection").update(handle=True)),
            ("required handle float", lambda d: param(d, "LifeChangeBySection").update(handle=1.0)),
            ("outer handle float", lambda d: d["net_field_export_groups"][0]["fields"][0].update(handle=6.0)),
            ("required checksum float",
             lambda d: param(d, "HealTaken").update(compatible_checksum=1894010429.0)),
        ):
            data = manifest()
            edit(data)
            with self.subTest(label=label), self.assertRaises(ValueError):
                tool.declarations(data)
        self.assertEqual(tool.declarations({}), (None, None))
        data = manifest()
        del data["net_field_export_groups"][0]["fields"][0]["handle"]
        got, outer = tool.declarations(data)
        self.assertIsNone(outer)
        self.assertEqual(got[0], tool.DECL[0])
        data = manifest()
        del next(x for x in data["net_field_export_groups"][1]["fields"]
                 if x["handle"] == 0)["handle"]
        with self.assertRaisesRegex(tool.InputError, "required heal parameter declarations differ"):
            tool.declarations(data)

    def test_two_parameter_handles_cannot_claim_the_same_observed_heal_label_and_checksum(self):
        for h in (0, 1, 7, 8, 9):
            doc = manifest()
            fields = doc["net_field_export_groups"][1]["fields"]
            fields.append(dict(next(f for f in fields if f["handle"] == h), handle=90))
            with self.subTest(handle=h), self.assertRaisesRegex(tool.InputError, "duplicate"):
                tool.declarations(doc)

    def test_a_replay_with_no_heal_declaration_and_no_rows_has_zero_observations(self):
        p = self.make(rows=[])
        data = manifest()
        data["net_field_export_groups"] = [
            g for g in data["net_field_export_groups"] if g["path"] != tool.PARAM_GROUP]
        data["net_field_export_groups"][0]["fields"] = [
            f for f in data["net_field_export_groups"][0]["fields"] if f["name"] != tool.ROUTE]
        (p / "manifest.json").write_text(json.dumps(data), encoding="utf-8")
        document = tool.extract(p)
        self.assertEqual(document["observations"], [])
        self.assertEqual(document["counts"]["amount_validated"], 0)
        self.assertEqual(document["counts"]["checkpoint_selected_rows"], 0)

    def test_no_declaration_at_all_also_yields_zero_observations(self):
        p = self.make(rows=[])
        data = manifest()
        data["net_field_export_groups"] = []
        (p / "manifest.json").write_text(json.dumps(data), encoding="utf-8")
        document = tool.extract(p)
        self.assertEqual(document["observations"], [])
        self.assertEqual(document["counts"]["amount_validated"], 0)

    def test_an_exact_outer_entry_does_not_override_conflicting_declarations(self):
        for change in ({"handle": 37, "name": "Other"}, {"handle": 37, "compatible_checksum": 11},
                       {"name": "Other", "compatible_checksum": 7}):
            data = manifest()
            outer = data["net_field_export_groups"][0]["fields"]
            outer.append(dict(outer[0], **change))
            with self.subTest(change=change), self.assertRaisesRegex(ValueError, "outer"):
                tool.declarations(data)

    def test_checkpoint_coordinates_and_child_names_follow_the_same_rules(self):
        for key in ("time_ms", "packet_id", "channel_index", "actor_net_guid",
                    "object_net_guid", "handle", "compatible_checksum"):
            parent = fixture()[0]
            with self.subTest(key=key), self.assertRaises(tool.InputError):
                tool.validate_row_schema(dict(parent, **{key: float(parent[key])}), 6)
        for index in ("00", "\u0660", "8192"):
            child = fixture()[1]
            child["field_name"] = child["field_name"].replace("[0]", "[" + index + "]")
            with self.subTest(index=index), self.assertRaises(tool.InputError):
                tool.validate_row_schema(child, 6)

    def test_checkpoint_claim_needs_the_optional_main_declaration(self):
        for handle, name in ((7, "EventInstigator"), (8, "EventInstigatorPawn"), (9, "HealCauser")):
            edge = next(r for r in fixture() if r["field_name"] == tool.ROUTE + "." + name)
            path = self.make(rows=[], checkpoint=[edge])
            doc = manifest()
            fields = doc["net_field_export_groups"][1]["fields"]
            fields.remove(next(f for f in fields if f["handle"] == handle))
            (path / "manifest.json").write_text(json.dumps(doc), encoding="utf-8")
            with self.subTest(handle=handle):
                item, = tool.extract(path)["checkpoint_observations"]
                self.assertEqual(item["schema_status"], "foreign_or_invalid")
                self.assertIn("declaration", item["schema_error"])
                self.assertEqual(item["field_name"], edge["field_name"])

    def test_selected_owner_reference_cannot_cross_a_packet_boundary_out_of_order(self):
        cls = "/Game/Abilities/Other.Other_C"
        actor = {"event": "open", "actor_net_guid": 70, "time_ms": 100, "packet_id": 1,
                 "channel_index": 9, "class_path": cls}
        for t, packet in ((900, 4), (900, 0), (1001, 1)):
            owner = row("Owner", None, *ref(50), time_ms=t, packet_id=packet, channel_index=9,
                        actor_net_guid=70, object_net_guid=None, group_path=cls, handle=0, value_i64=50)
            with self.subTest(t=t, packet=packet), self.assertRaisesRegex(tool.IntegrityError, "clock"):
                tool.extract(self.make([owner, *fixture()], [actor]))

    def test_owner_history_cannot_select_one_of_two_incomparable_updates(self):
        cls = "/Game/Abilities/Other.Other_C"
        actor = dict(event="open", actor_net_guid=70, time_ms=50, packet_id=1,
                     channel_index=9, class_path=cls)
        refs = [row("Owner", None, *ref(guid), time_ms=t, packet_id=p, channel_index=9,
                    actor_net_guid=70, object_net_guid=None, group_path=cls, handle=0, value_i64=guid)
                for guid, t, p in ((40, 300, 5), (50, 700, 3))]
        for order in (refs, refs[::-1]):
            with self.subTest(time=order[0]["time_ms"]), self.assertRaisesRegex(tool.IntegrityError, "clock"):
                tool.extract(self.make(order + [dict(r, packet_id=6) for r in fixture()], [actor]))

    def test_actor_lookup_requires_both_sides_of_the_event_to_be_consistent(self):
        opened = dict(event="open", actor_net_guid=70, time_ms=80, packet_id=2,
                      channel_index=9, class_path="/Game/Abilities/Other.Other_C")
        closed = dict(opened, time_ms=150, packet_id=4, event="close")
        for event in ((90, 1), (120, 5)):
            with self.subTest(event=event):
                self.assertEqual(tool.active_instance({70: [opened, closed]}, 70, event),
                                 (None, "lifecycle_time_regression"))

    def test_a_missing_owner_clock_cannot_supply_a_manifest_source(self):
        cls = "/Game/Abilities/Other.Other_C"
        actor = {"event": "open", "actor_net_guid": 70, "time_ms": 100, "packet_id": 1,
                 "channel_index": 9, "class_path": cls}
        for key in ("time_ms", "packet_id"):
            owner = row("Owner", None, *ref(50), time_ms=900, packet_id=1, channel_index=9,
                        actor_net_guid=70, object_net_guid=None, group_path=cls, handle=0, value_i64=50)
            owner[key] = None
            with self.subTest(key=key), self.assertRaisesRegex(ValueError, key):
                tool.extract(self.make([owner, *fixture()], [actor]))

    def test_a_wake_cannot_change_a_causers_class(self):
        cls = "/Game/Test.Original_C"
        opened = dict(actor_net_guid=70, time_ms=10, packet_id=1, channel_index=9, event="open", class_path=cls)
        actors = [opened, dict(opened, event="dormant", time_ms=11, packet_id=2),
                  dict(opened, time_ms=12, packet_id=3, class_path="/Game/Test.Different_C")]
        source = tool.extract(self.make(actors=actors))["observations"][0]["source_corroboration"]
        self.assertEqual(source["status"], "actor_reopened_without_unique_active_instance")
        self.assertIsNone(source["actor"])

    def test_a_changed_outer_heal_checksum_is_not_an_absent_declaration(self):
        p = self.make(rows=[])
        data = manifest()
        data["net_field_export_groups"] = [
            g for g in data["net_field_export_groups"] if g["path"] != tool.PARAM_GROUP]
        data["net_field_export_groups"][0]["fields"][0]["compatible_checksum"] = 1
        (p / "manifest.json").write_text(json.dumps(data), encoding="utf-8")
        with self.assertRaisesRegex(tool.InputError, "outer heal declaration differs"):
            tool.extract(p)

    def test_a_checkpoint_heal_row_without_a_declaration_still_fails(self):
        p = self.make(rows=[])
        data = manifest()
        data["net_field_export_groups"] = []
        (p / "manifest.json").write_text(json.dumps(data), encoding="utf-8")
        checkpoint = [{"checkpoint_index": 0, "checkpoint_id": "cp-0", **fixture()[0]}]
        pq.write_table(
            pa.Table.from_pylist(checkpoint, schema=CHECKPOINT_SCHEMA),
            p / "checkpoint_fields.parquet")
        with self.assertRaisesRegex(tool.IntegrityError, "lacks its declaration"):
            tool.extract(p)

    def test_an_observed_heal_row_without_a_declaration_still_fails(self):
        p = self.make()
        data = manifest()
        data["net_field_export_groups"] = [
            g for g in data["net_field_export_groups"] if g["path"] != tool.PARAM_GROUP]
        data["net_field_export_groups"][0]["fields"] = [
            f for f in data["net_field_export_groups"][0]["fields"] if f["name"] != tool.ROUTE]
        (p / "manifest.json").write_text(json.dumps(data), encoding="utf-8")
        with self.assertRaisesRegex(tool.IntegrityError, "lacks its declaration"):
            tool.extract(p)

    def test_the_legacy_outer_heal_handle_three_is_accepted(self):
        rows = fixture()
        for r in rows:
            if r["group_path"] == tool.OUTER_GROUP:
                r["handle"] = 3
        p = self.make(rows=rows)
        data = manifest()
        data["net_field_export_groups"][0]["fields"][0]["handle"] = 3
        (p / "manifest.json").write_text(json.dumps(data), encoding="utf-8")
        document = tool.extract(p)
        self.assertEqual(document["counts"]["amount_validated"], 1)
        self.assertEqual(document["observations"][0]["amount"]["status"], "validated")

    def test_foreign_schema_is_preserved_but_not_validated(self):
        rows = fixture()
        rows[0]["group_path"] = "/Script/Foreign"
        p = self.make(rows)
        o = tool.extract(p)["observations"][0]
        self.assertEqual(o["amount"]["status"], "invalid")
        self.assertIn("foreign_or_invalid_schema", o["ambiguity_reasons"])
        self.assertEqual(o["source_rows"][0]["group_path"], "/Script/Foreign")

    def test_owner_evidence_is_raw_validated_and_reopen_is_rejected(self):
        cls = "/Game/Characters/X/Abilities/A.A_C"
        actors = [
            {
                "time_ms": 100,
                "packet_id": 1,
                "channel_index": 9,
                "actor_net_guid": 70,
                "event": "open",
                "class_path": cls,
            },
            {
                "time_ms": 200,
                "packet_id": 2,
                "channel_index": 9,
                "actor_net_guid": 70,
                "event": "open",
                "class_path": cls,
            },
        ]
        z, w = ref(50)
        owner = row(
            "Owner",
            None,
            z,
            w,
            time_ms=300,
            packet_id=3,
            channel_index=9,
            actor_net_guid=70,
            object_net_guid=None,
            group_path=cls,
            handle=0,
            value_i64=50,
        )
        p = self.make(fixture() + [owner], actors)
        s = tool.extract(p)["observations"][0]["source_corroboration"]
        self.assertEqual(s["status"], "actor_reopened_without_unique_active_instance")
        bad = copy.deepcopy(owner)
        bad["value_i64"] = 51
        p2 = self.make(fixture() + [bad], actors[:1])
        with self.assertRaises(tool.IntegrityError):
            tool.extract(p2)

    def test_a_dormant_wake_in_the_actor_table_keeps_the_source_active(self):
        cls = "/Game/Characters/X/Abilities/A.A_C"
        actors = [
            {"time_ms": t, "packet_id": p, "channel_index": 9, "actor_net_guid": 70,
             "event": event, "class_path": cls}
            for t, p, event in ((100, 1, "open"), (200, 2, "dormant"), (300, 3, "open"))
        ]
        p = self.make(actors=actors)
        s = tool.extract(p)["observations"][0]["source_corroboration"]
        self.assertNotEqual(s["status"], "actor_reopened_without_unique_active_instance")
        self.assertIsNotNone(s["actor"])

    def test_heal_histories_share_only_the_same_physical_reference(self):
        cls = "/Game/Characters/X/Abilities/A.A_C"
        actors = [{"time_ms": 100, "packet_id": 1, "channel_index": 9, "actor_net_guid": 70,
                   "event": "open", "class_path": cls}]

        def owner(t, value):
            raw, width = ref(value)
            return row("Owner", None, raw, width, time_ms=t, packet_id=2 if t < 1000 else 4, channel_index=9,
                       actor_net_guid=70, object_net_guid=None, group_path=cls, handle=0, value_i64=value)

        later = [dict(r, time_ms=1200, packet_id=1200) for r in fixture()]
        rows = [owner(900, 50), *fixture(), owner(1100, 40), *later]
        observations = tool.extract(self.make(rows, actors))["observations"]
        first, second = [o["source_corroboration"] for o in observations]
        self.assertEqual([o["value_i64"] for o in second["reference_history"]], [50, 40])
        self.assertEqual((first["owner"]["value"], second["owner"]["value"]), (50, 40))
        self.assertIs(first["reference_history"][0], second["reference_history"][0])
        self.assertIs(second["reference_history"][1], second["owner"]["source_rows"][0])
        other = tool.extract(self.make([owner(900, 40), *fixture()], actors))["observations"][0]
        self.assertEqual(other["source_corroboration"]["reference_history"][0]["value_i64"], 40)

    def test_a_nested_owner_row_is_not_the_actor_reference(self):
        cls = "/Game/Characters/X/Abilities/A.A_C"
        actors = [{"time_ms": 100, "packet_id": 1, "channel_index": 9, "actor_net_guid": 70,
                   "event": "open", "class_path": cls}]
        z, w = ref(50)
        nested = row("Owner", None, z, w, time_ms=900, packet_id=3, channel_index=9,
                     actor_net_guid=70, object_net_guid=99, group_path=cls, handle=0, value_i64=50)
        s = tool.extract(self.make(fixture() + [nested], actors))["observations"][0]["source_corroboration"]
        self.assertEqual(s["status"], "no_manifest_character_reference")
        self.assertEqual(s["owner"]["status"], "absent")

    def test_an_unrelated_same_time_reference_does_not_suppress_corroboration(self):
        cls = "/Game/Characters/X/Abilities/A.A_C"
        actors = [{"time_ms": 100, "packet_id": 1, "channel_index": 9, "actor_net_guid": 70,
                   "event": "open", "class_path": cls}]
        z, w = ref(50)
        scoped = row("Owner", None, z, w, time_ms=900, packet_id=3, channel_index=9,
                     actor_net_guid=70, object_net_guid=None, group_path=cls, handle=0, value_i64=50)
        unrelated = row("Owner", None, z, w, time_ms=1000, packet_id=4, channel_index=5,
                        actor_net_guid=70, object_net_guid=None, group_path="/Game/Other.O_C",
                        handle=0, value_i64=40)
        s = tool.extract(self.make(fixture() + [scoped, unrelated], actors))[
            "observations"][0]["source_corroboration"]
        self.assertEqual(s["status"], "corroborated_static_manifest_character")

    def test_a_later_same_time_reference_in_the_same_instance_does_not_suppress(self):
        cls = "/Game/Characters/X/Abilities/A.A_C"
        actors = [{"time_ms": 100, "packet_id": 1, "channel_index": 9, "actor_net_guid": 70,
                   "event": "open", "class_path": cls}]
        z, w = ref(50)
        scoped = row("Owner", None, z, w, time_ms=900, packet_id=3, channel_index=9,
                     actor_net_guid=70, object_net_guid=None, group_path=cls, handle=0, value_i64=50)
        later = row("Owner", None, z, w, time_ms=1000, packet_id=4, channel_index=9,
                    actor_net_guid=70, object_net_guid=None, group_path=cls, handle=0, value_i64=40)
        s = tool.extract(self.make(fixture() + [scoped, later], actors))[
            "observations"][0]["source_corroboration"]
        self.assertEqual(s["status"], "corroborated_static_manifest_character")

    def test_a_zero_owner_reference_is_null_not_present(self):
        cls = "/Game/Characters/X/Abilities/A.A_C"
        actors = [{"time_ms": 100, "packet_id": 1, "channel_index": 9, "actor_net_guid": 70,
                   "event": "open", "class_path": cls}]
        z, w = ref(0)
        cleared = row("Owner", None, z, w, time_ms=900, packet_id=3, channel_index=9,
                      actor_net_guid=70, object_net_guid=None, group_path=cls, handle=0, value_i64=0)
        s = tool.extract(self.make(fixture() + [cleared], actors))["observations"][0]["source_corroboration"]
        self.assertEqual((s["owner"]["status"], s["owner"]["value"]), ("null", 0))

    def test_output_may_not_alias_an_input(self):
        p = self.make()
        source = p / "fields.parquet"
        before = source.read_bytes()
        self.assertEqual(tool.main(["--export", str(p), "--out", str(source)]), 1)
        self.assertEqual(source.read_bytes(), before)

    def test_typed_instigator_edges_are_present_and_raw_checked(self):
        p = self.make()
        d = tool.extract(p)
        s = d["observations"][0]["source_corroboration"]
        for key, value in (("event_instigator", 12), ("event_instigator_pawn", 50)):
            with self.subTest(edge=key):
                self.assertEqual(s[key]["status"], "present")
                self.assertEqual(s[key]["value"], value)
                self.assertEqual(
                    d["counts"]["source_edge_status"][key],
                    {"present": 1, "null": 0, "absent": 0, "duplicate": 0, "invalid": 0},
                )
        # The established target is stated, including that it never joins.
        semantics = s["event_instigator"]["semantics"]
        self.assertIn("PlayerController", semantics)
        self.assertIn("does not join", semantics)

    def test_reference_typed_corruption_fails_atomically(self):
        for name in ("EventInstigator", "EventInstigatorPawn", "HealCauser"):
            with self.subTest(field=name):
                rows = fixture()
                target = next(
                    r for r in rows if r["field_name"] == "MulticastNotifyHeal." + name
                )
                target["value_i64"] += 1
                p = self.make(rows)
                out = p / "out.json"
                out.write_text("old", encoding="utf-8")
                self.assertEqual(tool.main(["--export", str(p), "--out", str(out)]), 1)
                self.assertEqual(out.read_text(encoding="utf-8"), "old")

    def test_a_schema_error_cannot_corroborate_a_heal_source_or_manifest_subject(self):
        cases = (("HealCauser", "causer"), ("EventInstigator", "event_instigator"),
                 ("EventInstigatorPawn", "event_instigator_pawn"))
        for field, edge in cases:
            for declared_elsewhere in (False, True):
                with self.subTest(edge=edge, shadow=declared_elsewhere):
                    rows = fixture()
                    target = next(r for r in rows if r["field_name"] == tool.ROUTE + "." + field)
                    target["compatible_checksum"] = 17
                    folder = self.make(rows)
                    if declared_elsewhere:
                        data = manifest()
                        data["net_field_export_groups"][1]["fields"].append(
                            {"handle": 12, "name": field, "compatible_checksum": 17})
                        (folder / "manifest.json").write_bytes(json.dumps(data).encode())
                    doc = tool.extract(folder)
                    observation, = doc["observations"]
                    source = observation["source_corroboration"]
                    self.assertEqual((source[edge]["status"], source[edge]["value"]), ("invalid", None))
                    self.assertEqual(doc["counts"]["source_edge_status"][edge]["invalid"], 1)
                    self.assertTrue(observation["schema_errors"])
                    if edge == "event_instigator_pawn":
                        self.assertIsNone(source[edge]["static_manifest_subject"])
                    if edge == "causer":
                        self.assertEqual(source["status"], "invalid")

    def test_actor_and_clock_numeric_aliases_do_not_supply_a_recipient(self):
        actor = dict(actor_net_guid=40, channel_index=3, event="open", time_ms=10,
                     packet_id=1, class_path="/Game/Characters/X.X_C")
        for key in ("actor_net_guid", "time_ms", "packet_id"):
            folder = self.make(actors=[actor])
            path = folder / "fields.parquet"
            table = pa.Table.from_pylist(fixture(), schema=SCHEMA)
            wrong = table.column(key).cast(pa.float64())
            pq.write_table(table.set_column(table.schema.get_field_index(key), key, wrong), path)
            with self.subTest(key=key):
                obs, = tool.extract(folder)["observations"]
                recipient = obs["recipient_corroboration"]
                self.assertNotEqual(recipient["lifecycle_status"], "active")
                if key == "actor_net_guid":
                    self.assertIsNone(recipient["subject"])
                    self.assertFalse(recipient["static_manifest_character"])

    def test_empty_section_fields_still_require_text_route_names(self):
        for name in ("fields", "checkpoint_fields"):
            folder = self.make(rows=[])
            path = folder / (name + ".parquet")
            schema = SCHEMA if name == "fields" else CHECKPOINT_SCHEMA
            table = pa.Table.from_pylist([], schema=schema)
            index = schema.get_field_index("field_name")
            pq.write_table(table.set_column(index, "field_name", pa.array([], type=pa.binary())), path)
            for reader in (tool, tool.sections):
                with self.subTest(name=name, reader=reader.__name__), self.assertRaisesRegex(
                        tool.InputError, "field_name"):
                    reader.extract(folder)


    def test_an_invalid_edge_is_counted_not_just_labelled(self):
        # A malformed reference window keeps the amount, marks the edge
        # invalid, and reaches the counts.
        rows = fixture()
        target = next(
            r for r in rows if r["field_name"] == "MulticastNotifyHeal.EventInstigator"
        )
        target["bit_count"] += 8
        p = self.make(rows)
        d = tool.extract(p)
        o = d["observations"][0]
        self.assertEqual(o["amount"]["status"], "validated")
        self.assertEqual(o["source_corroboration"]["event_instigator"]["status"], "invalid")
        self.assertEqual(d["counts"]["source_edge_status"]["event_instigator"]["invalid"], 1)
        self.assertEqual(d["counts"]["source_edge_status"]["causer"]["present"], 1)

    def test_untyped_instigator_from_an_older_export_fails_loudly(self):
        # A stale export carries the raw window only: that stops the run
        # rather than turning the edge "invalid" behind a successful exit.
        for name in ("EventInstigator", "EventInstigatorPawn"):
            with self.subTest(field=name):
                rows = fixture()
                target = next(
                    r for r in rows if r["field_name"] == "MulticastNotifyHeal." + name
                )
                target["value_i64"] = None
                p = self.make(rows)
                with self.assertRaisesRegex(tool.IntegrityError, "untyped"):
                    tool.extract(p)

    def test_selected_batch_ordinals_include_filtered_rows_and_boundary(self):
        path = self.tmp() / "fields.parquet"
        filler = row("Unrelated", raw=b"\0", bits=1)
        first, second = fixture()[:2]
        columns = [
            pa.array(
                [filler[field.name]] * 65534
                + [first[field.name], filler[field.name], second[field.name]],
                type=field.type,
            )
            for field in SCHEMA
        ]
        pq.write_table(
            pa.Table.from_arrays(columns, schema=SCHEMA), path, row_group_size=65536
        )
        got = list(tool.iter_selected_fields(path, False))
        self.assertEqual([ordinal for ordinal, _ in got], [65534, 65536])


    def test_nullable_coordinate_groups_sort_without_a_type_error(self):
        rows = fixture()
        second = copy.deepcopy(rows)
        for item in second:
            item["object_net_guid"] = None
        document = tool.extract(self.make(rows + second))
        self.assertEqual(
            [o["identity"]["object_net_guid"] for o in document["observations"]],
            [41, None],
        )
        self.assertEqual(document["counts"]["amount_validated"], 2)


    def test_a_null_lifecycle_clock_is_unresolved_not_a_type_error(self):
        for field in ("time_ms", "packet_id"):
            with self.subTest(field=field):
                opened = {"time_ms": 10, "packet_id": 1, "channel_index": 9,
                          "actor_net_guid": 70, "event": "open",
                          "class_path": "/Game/X.X_C", "_ordinal": 0}
                opened[field] = None
                rows = collections.defaultdict(tool._Lifecycle, {70: tool._Lifecycle([opened])})
                self.assertEqual(tool.active_instance(rows, 70, (40, 4)),
                                 (None, "missing_lifecycle_clock"))
                self.assertEqual(tool._evidence(rows, 70, (40, 4)), [])
                p = self.make(actors=[{k: v for k, v in opened.items() if k != "_ordinal"}])
                source = tool.extract(p)["observations"][0]["source_corroboration"]
                self.assertEqual(source["status"], "missing_lifecycle_clock")
                self.assertEqual(source["lifecycle_evidence"], [])

class EarlierPawnTests(TempDirTestCase):
    """The recipient pawn 40 is the one a player had before reconnecting:
    SpawnedCharacter goes 40 -> 0 -> 45 and the manifest keeps 45."""

    make = Tests.make

    def test_recipient_on_an_earlier_pawn_is_joined_to_its_player(self):
        state = "/Game/GameModes/Bomb/BombPlayerState.BombPlayerState_C"
        history = [
            row("SpawnedCharacter", time_ms=t, packet_id=t, actor_net_guid=7,
                object_net_guid=None, group_path=state, handle=0, value_i64=v)
            for t, v in ((10, 40), (20, 0), (30, 45))
        ]
        p = self.make(history + fixture())
        data = manifest()
        data["players"] = [
            {"actor_net_guid": 7, "subject": "recipient", "character_net_guid": 45},
            {"actor_net_guid": 8, "subject": "source", "character_net_guid": 50},
        ]
        (p / "manifest.json").write_text(json.dumps(data), encoding="utf-8")
        d = tool.extract(p)
        recipient = d["observations"][0]["recipient_corroboration"]
        self.assertTrue(recipient["static_manifest_character"])
        self.assertEqual(recipient["subject"], "recipient")
        self.assertEqual(d["player_identity"]["non_final_spawned_character_pawns"], 1)
        self.assertEqual(d["counts"]["amount_validated"], 1)


def linear_active_instance(rows, guid, event):
    """The original per-observation whole-list scan, kept as the oracle."""
    seq = rows.get(guid, [])
    if any(x["time_ms"] is None or x["packet_id"] is None for x in seq):
        return None, "missing_lifecycle_clock"
    if any(b["time_ms"] < a["time_ms"] or b["packet_id"] < a["packet_id"] for a, b in zip(seq, seq[1:])):
        return None, "lifecycle_time_regression"
    if len({(x["time_ms"], x["packet_id"]) for x in seq}) != len(seq):
        return None, "ambiguous_actor_lifecycle"
    if any(x["time_ms"] == event[0] for x in seq):
        return None, "lifecycle_boundary_same_time"
    # In an otherwise ordered trace, inserting the event must preserve both clocks.
    if any((x["time_ms"] - event[0]) * (x["packet_id"] - event[1]) < 0 for x in seq):
        return None, "lifecycle_time_regression"
    prior = [x for x in seq if (x["time_ms"], x["packet_id"]) < event]
    if not prior:
        return None, "no_prior_actor_open"
    active, dormant = None, False
    for boundary in prior:
        if boundary["event"] == "open":
            if active is not None:
                if not dormant:
                    return None, "actor_reopened_without_unique_active_instance"
                if boundary["channel_index"] != active["channel_index"]:
                    active = boundary
                dormant = False
            else:
                active = boundary
                dormant = False
        elif boundary["event"] == "close":
            if active is None:
                return None, "actor_close_without_open"
            if (boundary["channel_index"] != active["channel_index"]
                    or boundary.get("actor_net_guid") != active.get("actor_net_guid")):
                return None, "actor_close_identity_mismatch"
            active = None
            dormant = False
        elif boundary["event"] == "dormant":
            if active is not None:
                if boundary["channel_index"] != active["channel_index"]:
                    return None, "ambiguous_actor_lifecycle"
                dormant = True
    return (active, "active") if active is not None else (None, "actor_closed")


class IndexedLifecycleTests(unittest.TestCase):
    def test_indexed_lookup_equals_linear_scan(self):
        import random
        rng = random.Random(7)
        seen = set()
        for _ in range(500):
            seq, time, packet = [], 0, 0
            for ordinal in range(rng.randint(0, 6)):
                time += rng.choice((1, 1, 2, 0, -1))
                packet += rng.choice((1, 1, 0, -1, 2))
                row = {"time_ms": time, "packet_id": packet, "_ordinal": ordinal,
                       "channel_index": rng.choice((9, 9, 10)),
                       "event": rng.choice(("open", "close", "open", "close", "dormant"))}
                if rng.random() < 0.05:
                    row[rng.choice(("time_ms", "packet_id"))] = None
                seq.append(row)
            plain, indexed = {7: seq}, collections.defaultdict(tool._Lifecycle, {7: tool._Lifecycle(seq)})
            missing_clock = any(x["time_ms"] is None or x["packet_id"] is None for x in seq)
            with self.subTest(seq=seq):
                for t in range(-1, 9):
                    for p in range(-1, 9):
                        event = (t, p)
                        expected = linear_active_instance(plain, 7, event)
                        evidence = [] if missing_clock else [
                            x for x in seq if (x["time_ms"], x["packet_id"]) <= event]
                        self.assertEqual(
                            (tool.active_instance(indexed, 7, event),
                             tool._evidence(indexed, 7, event)),
                            (expected, evidence), event)
                        self.assertEqual(
                            (tool.active_instance(plain, 7, event),
                             tool._evidence(plain, 7, event)),
                            (expected, evidence), ("plain-list", event))
                        seen.add(expected[1])
        self.assertEqual(seen, set(tool.LIFECYCLE_STATUSES))
        self.assertEqual(tool.active_instance({}, 1, (0, 0)), (None, "no_prior_actor_open"))

    def test_list_events_match_tuple_events_including_same_time_ties(self):
        opened = {"time_ms": 1000, "packet_id": 1, "channel_index": 9,
                  "actor_net_guid": 70, "event": "open",
                  "class_path": "/Game/X.X_C", "_ordinal": 0}
        tied = {**opened, "_ordinal": 1}
        for seq in ([opened], [opened, tied]):
            for history in (list(seq), tool._Lifecycle(seq)):
                rows = {70: history}
                for event in ([1000, 0], [1000, 1], [1000, 2], [999, 1], [1001, 0]):
                    with self.subTest(seq=len(seq), event=event, history=type(history)):
                        for lookup in (tool.active_instance, tool._evidence):
                            self.assertEqual(lookup(rows, 70, event), lookup(rows, 70, tuple(event)))
                self.assertEqual(history, seq)
        self.assertEqual(tool.active_instance({70: [opened]}, 70, [1000, 0]),
                         (None, "lifecycle_boundary_same_time"))
        self.assertEqual(tool._evidence({70: [opened]}, 70, [1000, 2]), [opened])
        self.assertEqual(tool.active_instance({70: [opened, tied]}, 70, [1000, 1]),
                         (None, "ambiguous_actor_lifecycle"))

    def test_a_wake_after_dormancy_is_active_and_keeps_the_lifetime(self):
        opened = {"time_ms": 10, "packet_id": 1, "channel_index": 9, "actor_net_guid": 70,
                  "event": "open", "class_path": "/Game/X.X_C", "_ordinal": 0}
        dormant = {**opened, "time_ms": 20, "packet_id": 2, "event": "dormant", "_ordinal": 1}
        woken = {**opened, "time_ms": 30, "packet_id": 3, "_ordinal": 2}
        rows = collections.defaultdict(tool._Lifecycle, {70: tool._Lifecycle([opened, dormant, woken])})
        active, status = tool.active_instance(rows, 70, (40, 4))
        self.assertEqual(status, "active")
        self.assertEqual(active["_ordinal"], 0)

    def test_a_wake_on_another_channel_becomes_the_active_open(self):
        opened = {"time_ms": 10, "packet_id": 1, "channel_index": 9, "actor_net_guid": 70,
                  "event": "open", "class_path": "/Game/X.X_C", "_ordinal": 0}
        dormant = {**opened, "time_ms": 20, "packet_id": 2, "event": "dormant", "_ordinal": 1}
        woken = {**opened, "time_ms": 30, "packet_id": 3, "channel_index": 10, "_ordinal": 2}
        rows = collections.defaultdict(tool._Lifecycle, {70: tool._Lifecycle([opened, dormant, woken])})
        active, status = tool.active_instance(rows, 70, (40, 4))
        self.assertEqual((status, active["channel_index"], active["_ordinal"]), ("active", 10, 2))

    def test_only_the_active_channel_and_a_monotone_packet_clock_can_explain_a_wake(self):
        opened = dict(time_ms=10, packet_id=7, channel_index=9, actor_net_guid=70, event="open")
        slept = dict(opened, time_ms=20, packet_id=8, event="dormant")
        wake = dict(opened, time_ms=30, packet_id=9)
        for invalid, expected in ((dict(slept, channel_index=10), "ambiguous_actor_lifecycle"),
                                  (dict(slept, packet_id=6), "lifecycle_time_regression")):
            with self.subTest(row=invalid):
                self.assertEqual(tool.active_instance({70: [opened, invalid, wake]}, 70, (40, 10)),
                                 (None, expected))

    def test_a_close_on_another_channel_is_an_identity_mismatch(self):
        opened = {"time_ms": 10, "packet_id": 1, "channel_index": 9, "actor_net_guid": 70,
                  "event": "open", "class_path": "/Game/X.X_C", "_ordinal": 0}
        dormant = {**opened, "time_ms": 20, "packet_id": 2, "event": "dormant", "_ordinal": 1}
        woken = {**opened, "time_ms": 30, "packet_id": 3, "channel_index": 10, "_ordinal": 2}
        closed = {**opened, "time_ms": 40, "packet_id": 4, "channel_index": 9,
                  "event": "close", "_ordinal": 3}
        rows = collections.defaultdict(tool._Lifecycle, {70: tool._Lifecycle([opened, dormant, woken, closed])})
        active, status = tool.active_instance(rows, 70, (50, 5))
        self.assertEqual((active, status), (None, "actor_close_identity_mismatch"))
