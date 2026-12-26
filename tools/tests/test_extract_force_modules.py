"""Cross-stream force report, checkpoint separation and evidence failures."""
import json
import struct

import pyarrow as pa
import pyarrow.parquet as pq

from support import TempDirTestCase, run_cli
from wire_fixtures import BitWriter, CHECKPOINT_FIELD_SCHEMA, FIELD_SCHEMA, field_row
import test_continuous_effects as fx
import test_force_damage as damage
import test_force_modules as force
import test_force_motion as motions
import test_gameplay_effects as gas
import test_input_actions as inputs

import extract_force_modules as tool
import force_damage
import rope_evidence

USER = "/Script/ShooterGame.InteractableUserComponent"
ROPE = "FXC_Ascender_OnRope_C"
DEBUFF = "Default__Debuff_RopeAscender_C"


def effect(end=False, *, reference=101, rid=5):
    if end:
        data = gas.body(4, 2, changes=[], deleted=[rid])
    else:
        fields = gas.fields()
        fields[45] = BitWriter().write(3, 9).write(2, 7).packed(reference).write(0, 2)
        fields[33] = gas.number(-1.)
        data = gas.body(2, 0, changes=[(rid, fields.items())])
    raw, width = data.to_bytes()
    coords = force.common(time=600 if end else 100, packet=107 if end else 11)
    coords["object_net_guid"] = 30
    return field_row(coords, group_path="AbilitiesAndBuffsComponent", field_name="_cnc_h1",
                     handle=1, bit_count=width, raw_bits=raw)


def rope(*, context=101, causer=101, ident=9, deleted=5, pressed=True, pawn=20, press_time=98):
    raw = inputs.window(10, BitWriter().write(254, 8).write(int(pressed), 1))
    state = [dict(r, time_ms=15, packet_id=3) for r in inputs.state(pawn=pawn)]
    press = [dict(r, time_ms=press_time, packet_id=6, actor_net_guid=80) for r in inputs.call(raw)]
    play = [dict(r, object_net_guid=28) for r in fx.rows(context=context)]
    ending = [dict(r, object_net_guid=28) for r in fx.rows(fx.STOP, code=False, ident=ident, tm=600, packet=106)]
    fx.item(ending, "StopMovementTime").update(raw_bits=struct.pack("<f", 1.5))
    change = field_row(dict(force.common(), object_net_guid=32), group_path=USER, field_name="ChangeId",
                       handle=4, compatible_checksum=3631242266, bit_count=32, raw_bits=struct.pack("<i", 2))
    return [*state, *press, *play, effect(reference=causer), force.predicted(), change, *ending,
            effect(True, rid=deleted), force.predicted([], time=600, packet=107)]


def fixture(root, fields, *, corrupt=None, tag=False):
    export = root / "input"
    export.mkdir()

    def save(name, rows, schema=None):
        pq.write_table(pa.Table.from_pylist(rows, schema=schema), export / (name + ".parquet"))

    decl, _ = damage.notification()
    full = {**force.MEMBERS, **fx.declarations(), **decl, gas.GROUP: gas.DECLARED,
            gas.CNC: {1: ("ActiveGameplayEffects", 1607966964)}, USER: {4: ("ChangeId", 3631242266)},
            inputs.tool.CONTROLLER: {0: (inputs.legacy.RPC, 1158893449)},
            inputs.tool.ARGUMENTS: {0: ("PlayerID", 2396673102), 1: ("InputEventData", 2690731358)}}
    groups = [dict(path=p, fields=[dict(handle=h, name=n, compatible_checksum=ck) for h, (n, ck) in d.items()])
              for p, d in full.items()]
    doc = {"replay_build": force.BUILD, "net_field_export_groups": groups}
    (export / "manifest.json").write_text(json.dumps(doc), encoding="utf-8")
    save("fields", fields, FIELD_SCHEMA)
    save("actors", force.actor_rows())
    registry = {**force.REGISTRY, **damage.REGISTRY, 28: ("EffectManager", 20),
                30: ("AbilitiesAndBuffsComponent", 20), 32: ("InteractableUser", 20),
                41: (ROPE, 43), 43: ("/Game/Blueprints/Environment/FXC_Ascender_OnRope", None),
                321: (DEBUFF, 323), 323: ("/Game/Blueprints/Environment/Debuff_RopeAscender", None)}
    if tag:
        registry[113] = ("ForceModule_Tag_WallPen_C", 115)
        registry[115] = ("/Game/Equippables/Guns/_Core/Tags/ForceModule_Tag_WallPen", None)

    def registry_rows():
        return [dict(net_guid=i, path=p, outer_net_guid=o) for i, (p, o) in registry.items()]

    save("net_guids", registry_rows())
    save("events", [dict(group="characterDeath", time1=92, word0=24, word1=20),
                    dict(group="characterDeath", time1=93, word0=20, word1=24)])
    move = []
    for i, r in enumerate(motions.movement()):
        move.append(dict(r, packet_id=2 * i + 2, time_ms=100 + round((i - 4) * 1000 / 128),
                         timestamp=123 + i, pos_z=4. * i))
    # The clear is between the tick at 600 and the next movement sample.
    for i, r in enumerate(move):
        if i >= 5:
            r["packet_id"] = 12 + (i - 5) + (i - 5) // 2
    save("movement", move)
    entries, slots, snaps, guid_rows, actors = [], [], [], [], []
    for cp in (0, 1):
        for j, (p, count) in enumerate(((force.BASE, 12), (gas.CNC, 37))):
            slots.append(dict(checkpoint_index=cp, ordinal=j, path_name_index=11 + j, group_path=p,
                              declared_slots=count))
            for h, (name, crc) in full[p].items():
                entries.append(dict(checkpoint_index=cp, group_ordinal=j, path_name_index=11 + j, handle=h,
                                    rendered_name=name, compatible_checksum=crc))
        snaps.append(dict(force.predicted([] if cp == 0 else None), checkpoint_index=cp, checkpoint_id="repeat"))
        guid_rows.extend(dict(row, checkpoint_index=cp) for row in registry_rows())
        actors.extend(dict(row, checkpoint_index=cp) for row in force.actor_rows())
    if corrupt:
        corrupt(entries, slots, snaps, guid_rows, actors)
    save("checkpoint_fields", snaps, CHECKPOINT_FIELD_SCHEMA)
    save("checkpoint_export_groups", slots)
    save("checkpoint_export_fields", entries)
    save("checkpoint_net_guids", guid_rows)
    save("checkpoint_actors", actors)
    return export


def load(out, file):
    return [json.loads(z) for z in (out / (file + ".ndjson")).read_text(encoding="utf-8").splitlines()]


class IntegrationTests(TempDirTestCase):
    def test_witness_masks_check_both_halves_of_the_actor_time_key(self):
        export = self.tmp()
        for actor, tick in ((5, 2**32 + 2), (2**32 + 6, 2), (6., 2), (6, 2.)):
            table = pa.table({"actor_net_guid": [actor], "time_ms": [tick], "group_path": [USER],
                              "field_name": [damage.POINT + ".DamageTaken"]})
            pq.write_table(table, export / "fields.parquet")
            with self.subTest(route="damage", actor=actor, tick=tick), self.assertRaises(ValueError):
                list(force_damage._calls(export, {(6, 2)}))
            with self.subTest(route="rope", actor=actor, tick=tick), self.assertRaises(ValueError):
                rope_evidence._mask({(6, 2)})(table.to_batches()[0])

    def test_witness_masks_preserve_the_full_unsigned_range_and_skip_nulls(self):
        last = 2**32 - 1
        table = pa.table({"actor_net_guid": [last, last, None], "time_ms": [last, 0, last],
                          "group_path": [USER] * 3, "field_name": [damage.POINT + ".DamageTaken"] * 3})
        export = self.tmp()
        pq.write_table(table, export / "fields.parquet")
        rows, = force_damage._calls(export, {(last, last)})
        self.assertEqual([i for i, _ in rows], [0])
        mask = rope_evidence._mask({(last, last)})(table.to_batches()[0])
        self.assertEqual(mask.to_pylist(), [True, False, False])
        for actor, tick in ((6, 2**32 + 2), (True, 2), (6, -1)):
            with self.subTest(actor=actor, tick=tick), self.assertRaises(ValueError):
                rope_evidence._mask({(actor, tick)})

    def test_rope_witnesses_share_the_input_scan_without_changing_order(self):
        receipt, out = self.assert_fields_passes_and_fallback(
            tool.extract, fixture(self.tmp(), rope()), (2, 1), (3, 1))
        self.assertEqual(receipt["counts"]["rope_linked_presses"], 1)
        records = load(out, "rope_evidence")
        self.assertEqual(records[0]["kind"], "input")
        self.assertEqual(records[1]["kind"], "effect")

    def test_failed_input_witness_write_releases_the_reader(self):
        src = fixture(self.tmp(), rope())
        with self.assert_failed_write_closes_readers(
                rope_evidence, "rope_evidence.ndjson", when=lambda record: record["kind"] == "input") as out:
            tool.extract(src, out)

    def report(self, fields, **options):
        root = self.tmp()
        src = fixture(root, fields, **options)
        out = root / "report"
        receipt = tool.extract(src, out)
        self.assertEqual(receipt["input_sha256_before"], receipt["input_sha256_after"])
        self.assertEqual(set(receipt["output_sha256"]), {f.name for f in out.glob("*.ndjson")})
        return receipt, out

    def test_rope_context_and_gas_causer_with_independent_stop_and_deletion(self):
        fields = rope()
        receipt, out = self.report(fields)
        self.assertEqual(receipt["rejection_reasons"], {})
        start = next(i for i, r in enumerate(fields) if r["field_name"] == force.ACTIVE)
        calls = load(out, "observations")
        self.assertEqual(len(calls), 4)
        self.assertEqual(calls[0]["parameters"][0]["raw_bits_hex"], fields[start]["raw_bits"].hex())
        self.assertEqual([r["checkpoint_index"] for r in calls], [None, None, 0, 1])
        self.assertEqual([r["checkpoint_id"] for r in calls], [None, None, "repeat", "repeat"])
        self.assertEqual(calls[-1]["event"]["actor_open_ordinal"], 2)
        self.assertEqual(calls[0]["motion"]["next"]["timestamp"], 128)
        self.assertEqual(receipt["counts"]["snapshot_rows"], 2)
        entry, = load(out, "ropes")
        self.assertEqual(entry["status"], "cleared")
        self.assertEqual(entry["observed_ms"], 500)
        self.assertEqual(entry["start_row_ordinal"], start)
        self.assertEqual(entry["clear_row_ordinal"], len(fields) - 1)
        self.assertEqual(entry["record"]["source_net_guid"], 101)
        self.assertEqual(entry["play_row_ordinals"], [4])
        self.assertEqual(entry["stop_row_ordinals"], [start + 2])
        self.assertEqual(entry["change_row_ordinals"], [start + 1])
        self.assertEqual(entry["start_minus_next_ticks"], 0.)
        self.assertEqual(entry["stop_minus_next_ticks"], 0.)
        self.assertEqual(entry["displacement_cm"], [0., 0., 252.])
        self.assertEqual(entry["press_row_ordinals"], [3])
        gas_item, = entry["gameplay_effects"]
        self.assertEqual(gas_item, dict(change_row_ordinal=start - 1, delete_row_ordinals=[len(fields) - 2],
                                        object_net_guid=30, replication_id=5))
        self.assertEqual(load(out, "handles"), [])
        self.assertEqual(receipt["counts"]["rope_linked_stops"], 1)
        self.assertEqual(receipt["counts"]["rope_linked_deletions"], 1)

    def test_no_inferred_plays_inputs_endpoints_or_deletions(self):
        for options, key in ((dict(context=117), "play_row_ordinals"), (dict(ident=12), "stop_row_ordinals"),
                             (dict(causer=117), "gameplay_effects"), (dict(pressed=False), "press_row_ordinals"),
                             (dict(pawn=24), "press_row_ordinals"), (dict(press_time=102), "press_row_ordinals")):
            with self.subTest(changed=options):
                receipt, out = self.report(rope(**options))
                record, = load(out, "ropes")
                self.assertEqual(record["status"], "cleared")
                self.assertEqual(record[key], [])
                self.assertEqual(receipt["counts"]["rope_cleared"], 1)
        _, out = self.report(rope(deleted=6))
        self.assertEqual(load(out, "ropes")[0]["gameplay_effects"][0]["delete_row_ordinals"], [])
        _, out = self.report(rope()[:-1])
        span, = load(out, "ropes")
        self.assertEqual(span["status"], "open")
        self.assertEqual(span["stop_row_ordinals"], [])
        self.assertIsNone(span["stop_minus_next_ticks"])
        self.assertIsNone(span["displacement_cm"])

    def test_endpoint_needs_the_packet_clock_flags_and_complete_id(self):
        for suffix, update, key in (
                ("ChangeId", dict(packet_id=12), "change_row_ordinals"),
                ("StartMovementTime", dict(raw_bits=struct.pack("<f", 1.25)), "play_row_ordinals"),
                ("bTransient", dict(raw_bits=b"\1"), "stop_row_ordinals"),
                ("bLocalEffect", dict(raw_bits=b"\1"), "stop_row_ordinals")):
            fields = rope()
            next(r for r in fields if r["field_name"].endswith(suffix)).update(update)
            with self.subTest(changed=suffix):
                receipt, out = self.report(fields)
                self.assertFalse(receipt["rejection_reasons"])
                span, = load(out, "ropes")
                self.assertEqual(span[key], [])
        fields = rope()
        play = [r for r in fields if r["field_name"].startswith(fx.PLAY + ".")]
        fields[4:4] = play
        _, out = self.report(fields)
        span, = load(out, "ropes")
        self.assertEqual(span["play_row_ordinals"], [4, 4 + len(play)])
        self.assertEqual(span["stop_row_ordinals"], [])
        self.assertIsNone(span["stop_minus_next_ticks"])

    def test_bad_endpoint_is_visible_and_does_not_supply_a_witness(self):
        for name, key, kind in (("_cnc_h1", "gameplay_effects", "gas"),
                                ("ChangeId", "change_row_ordinals", "user"),
                                (fx.PLAY + ".ObjectValues", "play_row_ordinals", "effect")):
            fields = rope()
            broken = next(r for r in fields if r["field_name"] == name)
            broken.update(raw_bits=b"\1", bit_count=1)
            receipt, out = self.report(fields)
            with self.subTest(changed=name):
                self.assertTrue(receipt["rejection_reasons"])
                self.assertEqual(receipt["counts"]["rejected_rope_witnesses"], 1)
                self.assertEqual(load(out, "ropes")[0][key], [])
                rejected, = [w for w in load(out, "rope_evidence") if w.get("status", "decoded") != "decoded"]
                self.assertEqual(rejected["kind"], kind)
                original, = [w for w in rejected["parameters"] if w["field_name"] == name]
                self.assertEqual(original["raw_bits_hex"], "01")

    def test_snapshot_cannot_borrow_manager_declaration_or_actor_from_main(self):
        def break_field(fields, slots, snaps, guids, actors):
            fields[-2]["compatible_checksum"] ^= 1

        def break_group(fields, slots, snaps, guids, actors):
            slots[-2]["declared_slots"] = 11

        def break_actor(fields, slots, snaps, guids, actors):
            actors[-2]["channel_index"] = 9

        def break_manager(fields, slots, snaps, guids, actors):
            for r in guids:
                if r["checkpoint_index"] == 1 and r["net_guid"] == 22:
                    r["outer_net_guid"] = 24

        for mutation in (break_field, break_group, break_actor, break_manager):
            report, out = self.report([force.predicted([])], corrupt=mutation)
            self.assertEqual(report["counts"]["rejected"], 1)
            calls = load(out, "observations")
            self.assertEqual(calls[0]["status"], "decoded")
            self.assertEqual(calls[1]["status"], "decoded")
            self.assertNotEqual(calls[-1]["status"], "decoded")
            self.assertIsNone(calls[-1]["event"])
            self.assertTrue(calls[-1]["parameters"][0]["raw_bits_hex"])
            self.assertEqual(len(load(out, "ropes")), 1)

    def test_a_float_victim_cannot_link_a_death_to_a_handle(self):
        root = self.tmp()
        src = fixture(root, force.rpc())
        pq.write_table(pa.table({"group": ["characterDeath"], "time1": [92], "word1": [20.]}),
                       src / "events.parquet")
        out = root / "report"
        code, text, _ = run_cli(tool.main, "--export-dir", src, "--out-dir", out)
        self.assertEqual((code, text), (1, ""))
        self.assertFalse(out.exists())

    def test_tags_keep_exact_hit_indices_and_the_wall_flag(self):
        _, hit = damage.notification()
        fields = [r for _, r in hit] + force.rpc(kind=0, omit=(2, 5, 9))
        fields[-2].update(raw_bits=struct.pack("<f", 2.5))
        fields[-1].update(raw_bits=struct.pack("<i", 4))
        result, out = self.report(fields, tag=True)
        entry, = load(out, "handles")
        self.assertEqual(entry["damage_row_ordinals"], [0])
        self.assertEqual(entry["apply_row_ordinal"], 12)
        self.assertEqual(entry["death_event_ordinals"], [0])
        self.assertEqual(result["counts"]["damage_links"], 1)
        self.assertTrue(load(out, "damage")[0]["parameters"][-1]["value"])
        fields[-1].update(raw_bits=struct.pack("<i", 5))
        _, out = self.report(fields, tag=True)
        self.assertEqual(load(out, "handles")[0]["damage_row_ordinals"], [])

    def test_hit_can_follow_the_tag_and_a_broken_hit_remains_visible(self):
        _, hit = damage.notification()
        tag = force.rpc(kind=0, omit=(2, 5, 9))
        tag[-2].update(raw_bits=struct.pack("<f", 2.5))
        tag[-1].update(raw_bits=struct.pack("<i", 4))
        after = [dict(row, packet_id=13) for _, row in hit]
        receipt, out = self.report([*tag, *after], tag=True)
        self.assertFalse(receipt["rejection_reasons"])
        self.assertEqual(load(out, "handles")[0]["damage_row_ordinals"], [len(tag)])
        after[4].update(raw_bits=b"\1", bit_count=8)
        receipt, out = self.report([*tag, *after], tag=True)
        self.assertTrue(receipt["rejection_reasons"])
        self.assertEqual(receipt["counts"]["rejected_damage"], 1)
        self.assertEqual(load(out, "handles")[0]["damage_row_ordinals"], [])
        self.assertEqual(load(out, "damage")[0]["parameters"][4]["raw_bits_hex"], "01")

    def test_failed_observation_write_closes_the_reader(self):
        src = fixture(self.tmp(), rope())
        with self.assert_failed_write_closes_readers(tool, "observations.ndjson") as out:
            tool.extract(src, out)

    def test_failed_rope_record_write_closes_the_reader(self):
        src = fixture(self.tmp(), rope())
        with self.assert_failed_write_closes_readers(
                rope_evidence, "rope_evidence.ndjson", when=lambda record: record["kind"] != "input") as out:
            tool.extract(src, out)

    def test_rejection_preserves_raw_and_fails_the_cli(self):
        root = self.tmp()
        bad = dict(force.cleanup(), bit_count=1, raw_bits=b"\1")
        out = root / "report"
        src = fixture(root, [bad])
        rc, message, _ = run_cli(tool.main, "--export-dir", src, "--out-dir", out)
        self.assertEqual(rc, 1)
        self.assertIn('"rejected": 1', message)
        raw = load(out, "observations")[0]
        self.assertIsNone(raw["event"])
        self.assertEqual(raw["parameters"][0]["raw_bits_hex"], "01")
        self.assertFalse(any(root.glob(".force-*")))

    def test_malformed_manifest_is_rejected(self):
        self.assert_rejects_bad_manifest(tool.extract, fixture(self.tmp(), rope()))
