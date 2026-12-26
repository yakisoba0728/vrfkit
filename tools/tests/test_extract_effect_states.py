"""Exercise continuous effects, communication, spike and independent checkpoint scopes."""
from __future__ import annotations

import hashlib
import json
import struct
from unittest import mock

import pyarrow as pa
import pyarrow.parquet as pq

from support import TempDirTestCase, expected_source_hashes, run_cli
import test_charge_fields as ch
import test_communication_calls as vo
import test_continuous_effects as fx
import test_effect_snapshots as snap
import test_effect_updates as change
import test_location_effects as loc
import test_spike_calls as spike
from wire_fixtures import CHECKPOINT_FIELD_SCHEMA, FIELD_SCHEMA, field_row, packed
import extract_effect_states as tool


def merge(*groups):
    out = {}
    for group in groups:
        for path, entries in group.items():
            out.setdefault(path, {}).update(entries)
    return out


def checkpoints(src, *, corrupt=False):
    data = {name: [] for name in ("fields", "actors", "net_guids", "export_groups", "export_fields")}
    for cp in (0, 1):
        # Two snapshots share an ID and reuse the same numeric handles.
        data["fields"].extend(r for _, r in snap.group([snap.item(ident=82)], cp=cp))
        data["actors"].append(dict(snap.OPEN, checkpoint_index=cp))
        for n, (label, outer) in snap.REG.items():
            data["net_guids"].append(dict(net_guid=n, path=label, outer_net_guid=outer, checkpoint_index=cp))
        for i, (path, slots) in enumerate(snap.declarations(fx.BUILD).items()):
            data["export_groups"].append(dict(checkpoint_index=cp, ordinal=i, path_name_index=i + 4,
                                              group_path=path, declared_slots=37 if path == snap.BASE else max(slots) + 1))
            for h, (key, crc) in slots.items():
                data["export_fields"].append(dict(checkpoint_index=cp, group_ordinal=i, path_name_index=i + 4,
                                                  handle=h, rendered_name=key, compatible_checksum=crc))
    if corrupt == "slots":
        data["export_groups"][-1]["declared_slots"] = 37  # excludes tag handle 503
    elif corrupt:
        data["export_fields"][-1]["path_name_index"] = 0
    for name, rows in data.items():
        schema = CHECKPOINT_FIELD_SCHEMA if name == "fields" else None
        pq.write_table(pa.Table.from_pylist(rows, schema=schema), src / f"checkpoint_{name}.parquet", row_group_size=2)


def history():
    fields = fx.rows(ident=1024)
    fields += [dict(r, time_ms=101, packet_id=11) for r in change.rows("halo")]
    fields += fx.rows(fx.STOP, ident=1024, tm=101, packet=12)
    fields += [field_row(field_name="unrelated")]
    fields += fx.rows(fx.STOP, ident=1024, tm=101, packet=13, code=False)
    fields += fx.rows(fx.CLIENT, ident=20, tm=102, packet=15)
    fields += [r for _, r in snap.group([snap.item()])]
    return fields


def normal(root, fields, **kwargs):
    decl = merge(fx.declarations(), fx.EQUIPMENT, change.declared(), snap.declarations(fx.BUILD))
    reg = fx.REG | fx.MORE | {81: ("FXC_Test_C", 83), 83: ("/Game/Effects/FXC_Test", None)}
    for r in fields:
        if r["field_name"] == snap.ROOT + "[0].EffectType":
            r.update(raw_bits=packed(81))
        if r["field_name"] == snap.ROOT:
            item = snap.item() | {7: packed(81)}
            r.update(raw_bits=snap.group([item])[-1][1]["raw_bits"])
    return fx.fixture(root, fields, declared=decl, registry=reg, **kwargs)


class ToolTests(TempDirTestCase):
    def test_failed_route_closes_the_main_stream(self):
        src = normal(self.tmp(), history())
        with mock.patch.object(tool.stream, "_route", side_effect=ValueError("route failed")):
            with self.assert_parquet_error(ValueError, "route failed"):
                tool.extract(src, src.parent / "states")

    def run_tool(self, src, *, cp=False, code=0):
        out = src.parent / "states"
        result, stdout, stderr = run_cli(tool.main, "--export-dir", src, "--out-dir", out,
                                          *(["--with-checkpoints"] if cp else []))
        self.assertEqual((result, stderr), (code, ""))
        doc = json.loads((out / "receipt.json").read_text(encoding="utf-8"))
        self.assertEqual([doc["counts"], doc["rejection_reasons"]], list(map(json.loads, stdout.splitlines())))
        self.assertEqual(doc["input_sha256_before"], doc["input_sha256_after"])
        self.assertEqual(set(doc["input_sha256_after"]), set(tool.INPUTS + (tool.CHECKPOINTS if cp else ())))
        self.assertEqual(doc["with_checkpoints"], cp)
        self.assertEqual(doc["source_sha256"], expected_source_hashes(tool.__file__))
        self.assertEqual(set(doc["output_sha256"]), {n + ".ndjson" for n in tool.OUTPUTS})
        counts = doc["counts"]
        self.assertEqual(counts["selected_rows"], sum(counts[k] for k in
                         ("command_rows", "snapshot_rows", "communication_rows", "spike_rows", "history")))
        for file in out.glob("*.ndjson"):
            b = file.read_bytes()
            self.assertEqual(len(b.splitlines()), counts[file.stem])
            self.assertEqual(hashlib.sha256(b).hexdigest(), doc["output_sha256"][file.name])
        return out, counts

    def test_two_stops_halo_client_and_initial_state_across_row_groups(self):
        rows = history()
        src = normal(self.tmp(), rows)
        pq.write_table(pa.Table.from_pylist(rows, schema=FIELD_SCHEMA), src / "fields.parquet", row_group_size=2)
        out, counts = self.run_tool(src)
        self.assertEqual(counts["selected_rows"], len(rows) - 1)
        self.assertEqual([counts[n] for n in ("commands", "snapshots", "links", "unmatched_haloes")], [5, 1, 3, 1])
        self.assertEqual(counts["checkpoint_rows"], 0)
        self.assertEqual(counts["initial_items"], 1)
        self.assertEqual(counts["repeat_stops"], 1)
        self.assertEqual(counts["rejected"], 0)
        update, stop, again = fx.load(out, "links")
        self.assertEqual(update["basis"], "same_manager")
        self.assertEqual(update["anchor"]["first_row_ordinal"], 0)
        self.assertEqual(stop["observation"]["stop_effect_type"], 1)
        self.assertIsNone(again["observation"]["stop_effect_type"])
        self.assertEqual(again["prior_stop_row_ordinal"], stop["observation"]["first_row_ordinal"])
        self.assertEqual(fx.load(out, "unmatched_haloes")[0]["halo_rows"], [len(fx.rows())])
        self.assertEqual(fx.load(out, "commands")[-1]["event"]["function"], fx.CLIENT)
        snapshot, = fx.load(out, "snapshots")
        self.assertEqual(snapshot["event"]["items"][0]["container_net_guid"], 81)
        self.assertIsNone(snapshot["checkpoint_index"])
        for record in [*fx.load(out, "commands"), snapshot]:
            first, last = record["first_row_ordinal"], record["last_row_ordinal"]
            self.assertEqual(len(record["windows"]), last - first + 1)
            for j, w in enumerate(record["windows"], first):
                self.assertEqual(w["physical_row_ordinal"], j)
                self.assertEqual(w["bit_count"], rows[j]["bit_count"])
                self.assertEqual(w["raw_bits_hex"], rows[j]["raw_bits"].hex())

    def test_checkpoint_id_does_not_override_the_index_or_borrow_a_layout(self):
        for corruption in (False, True, "slots"):
            src = normal(self.tmp(), history())
            checkpoints(src, corrupt=corruption)
            corrupt = bool(corruption)
            out, counts = self.run_tool(src, cp=True, code=int(corrupt))
            self.assertEqual(counts["checkpoint_rows"], 2 * len(snap.group([snap.item()])))
            self.assertEqual(counts["snapshots"], 3)
            self.assertEqual(counts["rejected"], int(corrupt))
            first, a, b = fx.load(out, "snapshots")
            self.assertEqual((first["checkpoint_index"], a["checkpoint_index"], b["checkpoint_index"]), (None, 0, 1))
            self.assertEqual(a["checkpoint_id"], b["checkpoint_id"])
            self.assertEqual(a["first_row_ordinal"], 0)
            self.assertEqual(a["event"]["items"][0]["container_net_guid"], 41)
            self.assertEqual(b["status"], "effect_checkpoint_declarations" if corrupt else "decoded")
            links = fx.load(out, "links")[3:]
            self.assertEqual(len(links), 2 - corrupt)
            for link in links:
                self.assertEqual(link["basis"], "snapshot")
                self.assertEqual(link["anchor"]["container_net_guid"], 81)
                self.assertEqual(link["observation"]["container_net_guid"], 41)

    def test_physical_gap_missing_function_name_and_corrupt_value_keep_all_raw_windows(self):
        for fn in (fx.PLAY, fx.CLIENT, fx.STOP):
            rows = fx.rows(fn)
            rows[1].update(field_name=None)
            rows[2].update(compatible_checksum=5)
            rows.insert(3, field_row(field_name="Other"))
            out, counts = self.run_tool(normal(self.tmp(), rows), code=1)
            self.assertEqual(counts["selected_rows"], len(rows) - 1)
            self.assertEqual(counts["commands"], counts["rejected"])
            self.assertEqual(counts["links"], 0)
            records = fx.load(out, "commands")
            self.assertTrue(all(q["event"] is None for q in records))
            self.assertTrue(all("channel_index" in w for r in records for w in r["windows"]))
            self.assertEqual([v["raw_bits_hex"] for q in records for v in q["windows"]],
                             [v["raw_bits"].hex() for v in rows if v["raw_bits"] is not None])

    def test_communication_order_and_voice_raw_event(self):
        rows = [r for _, r in vo.voice()] + [dict(vo.halo()[0][1], packet_id=16)]
        pulse = change.pairs(6, (506, struct.pack("<f", 1.)))
        rows += [dict(r, time_ms=100, packet_id=17) for r in change.rows("halo", FloatValues=pulse)]
        src = fx.fixture(self.tmp(), rows, declared=merge(vo.declarations(), change.declared()),
                         registry=vo.REG | {22: ("EffectManager", 20)})
        out, counts = self.run_tool(src)
        self.assertEqual(counts["selected_rows"], len(rows))
        self.assertEqual((counts["communications"], counts["signals"], counts["unmatched_pulses"]), (2, 1, 0))
        line, halo = fx.load(out, "communications")
        self.assertEqual(line["event"]["event_name"], vo.NAME)
        self.assertIsNone(line["participants"]["speaker"])
        self.assertEqual(halo["event"]["action"], 41)
        signal, = fx.load(out, "signals")
        self.assertEqual(signal["preceding"]["first_row_ordinal"], 0)
        self.assertEqual(signal["following"]["first_row_ordinal"], len(vo.voice()) + 1)

    def test_location_calls_and_spike_stop_keep_zero_bits(self):
        src = fx.fixture(self.tmp(), loc.rows() + loc.rows(stop=True), events=loc.actors(),
                         declared=loc.declared(), registry=loc.REGISTRY)
        out, _ = self.run_tool(src)
        self.assertEqual(fx.load(out, "links")[0]["basis"], "replay_controller")
        rows = [r for h in (10, 4, 1, 2, 5) for _, r in spike.command(h)]
        src = fx.fixture(self.tmp(), rows, declared=spike.DECL, registry=spike.REG, events=spike.actors())
        out, counts = self.run_tool(src)
        self.assertEqual((counts["plants"], counts["attempts"]), (1, 1))
        self.assertIn("participant", fx.load(out, "spike")[0])
        end = fx.load(out, "spike")[-1]
        self.assertEqual(end["event"]["function"], spike.STOP)
        self.assertIsNone(end["windows"][0]["raw_bits_hex"])
        self.assertEqual(end["windows"][0]["bit_count"], 0)
        self.assertEqual(fx.load(out, "attempts")[0]["stop_row_ordinal"], len(rows) - 1)

    def test_trigger_and_charge_side_fields_exclude_the_cast_parent_and_account(self):
        rows = [r for r, _ in ch.examples()]
        rows.append(field_row(group_path=ch.STATS, field_name=ch.ROOT_ARRAY, handle=2, actor_net_guid=20,
                              bit_count=64, raw_bits=b"private!"))
        rows.append(field_row(field_name="UniqueId", bit_count=64, raw_bits=b"private!"))
        src = fx.fixture(self.tmp(), rows, declared=ch.DECL, registry=ch.REG, events=ch.roster())
        out, counts = self.run_tool(src)
        self.assertEqual(counts["releases"], 2)
        self.assertEqual(counts["history"], len(rows) - 2)
        self.assertEqual(counts["selected_rows"], len(rows) - 2)
        self.assertNotIn(b"private!".hex().encode(), (out / "history.ndjson").read_bytes())
        self.assertEqual([r["charge_percent"] for r in fx.load(out, "releases")], [.500000001, None])

    def test_requested_checkpoint_inputs_are_required_and_no_partial_stage_is_published(self):
        src = normal(self.tmp(), history())
        out = src.parent / "result"
        result, _, _ = run_cli(tool.main, "--export-dir", src, "--out-dir", out, "--with-checkpoints")
        self.assertEqual(result, 1)
        self.assertFalse(out.exists())

    def test_plant_projection_checks_required_columns_on_empty_exports(self):
        for corrupt, error in (({"group": pa.array([], pa.binary()), "time1": []}, ValueError),
                               ({"group": pa.array([], pa.string())}, KeyError)):
            src = normal(self.tmp(), history())
            pq.write_table(pa.table(corrupt), src / "events.parquet")
            with self.subTest(schema=corrupt.keys()):
                with self.assertRaises(error):
                    tool.extract(src, src.parent / "states")
                self.assertFalse((src.parent / "states").exists())

    def test_independent_replay_record_plant_event_and_two_attempts(self):
        # A replay record names the bomb and its own clock. Two starts
        # can share the same physical millisecond as a stop.
        def record(kind, time, packet):
            context = change.pairs(11, (501, packed(40 if kind == "tick" else 20)))
            return [dict(r, actor_net_guid=40, object_net_guid=46, channel_index=20,
                         time_ms=time, packet_id=packet) for r in change.rows(kind, ObjectValues=context)]

        rows = record("tick", 100, 10) + [r for _, r in spike.command(10)]
        rows.append(spike.field(spike.BOMB, 16, b"\1", 2, p=12))
        rows += record("defuse", 200, 20)
        rows.extend(r for h, t, p in ((4, 200, 22), (5, 205, 23), (4, 205, 24), (5, 210, 25))
                    for _, r in spike.command(h, t=t, p=p))
        src = fx.fixture(self.tmp(), rows, events=spike.actors(), declared=merge(change.declared(), spike.DECL),
                         registry=change.REG | spike.REG | {46: ("EffectManager", 40)},
                         deaths=[dict(group="other", time1=17250), dict(group="spikePlanted", time1=17250)])
        out, counts = self.run_tool(src)
        self.assertEqual(counts["plant_events"], 1)
        self.assertEqual(counts["attempt_stops"], 2)
        self.assertEqual(counts["links"], 0)
        plant, = fx.load(out, "plants")
        self.assertEqual(plant["record_row_ordinal"], 0)
        self.assertEqual(plant["plant_event_ordinal"], 1)
        self.assertTrue(plant["site_agrees"])
        first, second = fx.load(out, "attempts")
        self.assertEqual(first["plant_row_ordinal"], plant["plant_row_ordinal"])
        self.assertEqual(first["stop_row_ordinal"], second["preceding_stop_row_ordinal"])
        self.assertIsNone(second["plant_row_ordinal"])

    def test_manager_sample_links_to_the_release_after_all_starts_are_known(self):
        decl = merge(fx.declarations(), change.declared(), ch.DECL)
        reg = ch.REG | {41: ("FXC_Breach_E_Equipped_C", 43), 43: (ch.ROOT + "FXC_Breach_E_Equipped", None)}
        rows = [ch.row(ch.ITEM, 11, packed(20), time=11, packet=3),
                ch.row(ch.INV, 21, packed(40), time=12, packet=4),
                ch.row(ch.MACHINE, 2, packed(48), time=13, packet=5)]
        rows += [dict(r, channel_index=10) for r in fx.rows(ident=1024, context=40, tm=20, packet=8)]
        rows += [dict(r, channel_index=10, packet_id=47, time_ms=100) for r in change.rows("percentage")]
        rows += [ch.row(ch.ZONE, 11, packed(40), packet=50), ch.row(ch.ZONE, 13, packed(20), packet=50),
                 ch.row(ch.ZONE, 16, struct.pack("<ddd", *ch.POS), packet=50),
                 ch.row(ch.CNC, 1, struct.pack("<d", .75), packet=51), ch.row(ch.MACHINE, 2, packed(50)),
                 ch.row(ch.STATS, 4, b"\5"), ch.row(ch.STATS, 8, struct.pack("<ddd", *ch.POS))]
        src = fx.fixture(self.tmp(), rows, declared=decl, registry=reg, events=ch.roster())
        out, counts = self.run_tool(src)
        self.assertEqual(counts["selected_rows"], len(rows))
        self.assertEqual(counts["release_evidence"], 1)
        series, = fx.load(out, "charges")
        release, = fx.load(out, "releases")
        evidence = release["evidence"]
        self.assertEqual(series["release_rows"], [len(rows) - 4])
        self.assertEqual(evidence["equipped_row_ordinal"], 1)
        self.assertEqual(evidence["charge_row_ordinal"], 2)
        self.assertEqual(evidence["unequip_row_ordinal"], len(rows) - 3)
        self.assertTrue(evidence["location_agrees"])
        self.assertTrue(evidence["percentage_agrees"])

    def test_nonverbal_ping_through_a_controlled_pawn_uses_only_earlier_rows(self):
        from test_controlled_pawns import BODY, CLASSES, FIELDS, INST, OWNER, PS, row
        import test_team_state as t

        actors = [dict(event="open", actor_net_guid=a, class_path=g, channel_index=a // 2, packet_id=1, time_ms=2)
                  for a, g in CLASSES.items()] + [loc.actors()[0]]
        decl = merge(loc.declared(), t.schema(t.OLD),
                     {g: {h: (k, crc) for k, (h, crc) in FIELDS.items()} for g in CLASSES.values()})
        reg = loc.REGISTRY | t.REG | {
            41: ("FXC_Test_Ping_C", 43), 43: ("/Game/UI/InGame/QuickComms/Pings/FXC_Test_Ping", None)}
        rows = [row(20, OWNER, 8, 9), row(40, OWNER, 8, 10), row(20, BODY, 40, 11),
                row(40, PS, 20, 12), row(60, OWNER, 8, 13), row(60, INST, 40, 14), row(60, PS, 20, 15),
                t.code(0, build=t.OLD)]
        ping = loc.put(loc.rows(fire=False), "ObjectValues", loc.values(15, [(300, 60)]))
        rows.extend(dict(r, packet_id=51) for r in ping)
        rows.append(row(60, OWNER, 16, 110))
        src = fx.fixture(self.tmp(), rows, declared=decl, registry=reg, events=actors)
        out, counts = self.run_tool(src)
        self.assertEqual(counts["controlled_pawns"], 1)
        self.assertEqual(counts["controlled_pings"], 1)
        self.assertEqual(counts["attributed_pings"], 1)
        self.assertEqual(counts["history"], 9)
        reg, = fx.load(out, "registrations")
        request, = fx.load(out, "pings")
        self.assertEqual(request["participant"]["controlled_pawn"], reg["evidence"])
        self.assertEqual(request["participant"]["body"]["character_net_guid"], 40)
        self.assertEqual(request["context_net_guid"], 60)

    def test_different_manager_preserves_transfer_and_bomb_history(self):
        import test_effect_custody as carried

        bomb = dict(event="open", actor_net_guid=90, class_path=carried.BOMB,
                    time_ms=20, packet_id=2, channel_index=12)
        rows = [carried.owner(20, 30), carried.equip(20, 31), carried.owner(20, 32, 90)]
        rows += fx.rows(packet=40, tm=40, context=66)
        rows += [carried.owner(24, 50), carried.equip(24, 51)]
        rows += fx.rows(fx.STOP, actor=24, packet=55, tm=55)
        reg = carried.REG | {41: ("FXC_Test_Inspect_C", 43), 43: ("/Game/Tests/FXC_Test_Inspect", None)}
        decl = merge(fx.declarations(), fx.EQUIPMENT, {carried.BOMB: carried.OWNER})
        src = fx.fixture(self.tmp(), rows, registry=reg, events=[*fx.actors(), bomb], declared=decl)
        out, counts = self.run_tool(src)
        self.assertEqual(counts["transfers"], 1)
        rec, = fx.load(out, "links")
        self.assertIsNone(rec["anchor"])
        self.assertEqual(rec["basis"], "different_manager")
        self.assertEqual(rec["transfer"]["play_owner_row_ordinal"], 0)
        self.assertEqual(rec["transfer"]["stop_owner_row_ordinal"], 3 + len(fx.rows()))
        custody, = fx.load(out, "custody")
        self.assertEqual(custody["owner_row_ordinal"], 2)

    def test_instigator_and_projectile_manager_require_prior_writes(self):
        from test_effect_projectiles import PROFILES

        root, _, name, ability, cue = PROFILES[0]
        item = root + ability + "." + ability + "_C"
        source = root + name + "." + name + "_C"
        player = "/Game/Characters/Guide/Guide_PC.Guide_PC_C"
        actors = [dict(fx.actors()[0], class_path=player), dict(fx.actors()[2], class_path=item)]
        actors.append(dict(actors[1], actor_net_guid=70, channel_index=7, class_path=source))
        actors.append(dict(actors[-1], event="close", packet_id=15, time_ms=120))
        origin = {11: ("Owner", 1022089157), 13: ("Instigator", 220456479)}
        decl = merge(fx.declarations(), fx.EQUIPMENT, {source: origin, item: origin})
        reg = fx.MORE | fx.REG | {41: (cue + "_C", 43), 43: (root + cue, None), 72: ("EffectManager", 70)}
        rows = [fx.put(fx.INVENTORY, 60, obj=28)]
        for a, path, channel, owner in ((60, item, 4, 20), (70, source, 7, 60)):
            for h, v in ((11, owner), (13, 20)):
                rows.append(dict(fx.put(fx.GUN, v), field_name=origin[h][0], handle=h, group_path=path,
                                 actor_net_guid=a, channel_index=channel, compatible_checksum=origin[h][1]))
        rows += [dict(r, channel_index=7) for r in fx.rows(actor=70, context=20)]
        rows += fx.rows(fx.STOP, packet=14, tm=120)
        src = fx.fixture(self.tmp(), rows, registry=reg, events=actors, declared=decl)
        out, counts = self.run_tool(src)
        self.assertEqual(counts["projectile_links"], 1)
        rec, = fx.load(out, "links")
        self.assertEqual(rec["projectile"]["source_at_play"], [3, 4])
        self.assertEqual(rec["projectile"]["play_close_actor_ordinal"], 3)
        self.assertEqual(rec["basis"], "different_manager")

    def test_an_unpaired_pulse_is_retained_and_a_bad_owner_keeps_its_error(self):
        pulse = change.pairs(6, (506, struct.pack("<f", 1.)))
        rows = change.rows("halo", FloatValues=pulse)
        rows.append(dict(fx.put(fx.GUN, 20), bit_count=6))
        out, counts = self.run_tool(normal(self.tmp(), rows), code=1)
        self.assertEqual(counts["unmatched_pulses"], 1)
        self.assertEqual(counts["rejected"], 1)
        owner, = fx.load(out, "history")
        self.assertNotEqual(owner["status"], "decoded")
        self.assertEqual(owner["raw_bits_hex"], packed(20).hex())
        self.assertIsNone(owner["value"])

    def test_preserve_name_only_and_handle_only_routes(self):
        for row in (dict(spike.command(5)[0][1], field_name=None),
                    dict(spike.command(10)[0][1], group_path="Elsewhere"),
                    dict(vo.halo()[0][1], field_name=None),
                    dict(vo.halo()[0][1], group_path="Elsewhere")):
            kind = "spike" if row["actor_net_guid"] == 10 else "communications"
            src = fx.fixture(self.tmp(), [row], declared=spike.DECL | vo.declarations(),
                             registry=spike.REG, events=spike.actors() if kind == "spike" else fx.actors())
            out, counts = self.run_tool(src, code=1)
            self.assertEqual(counts["rejected"], 1)
            rec, = fx.load(out, kind)
            self.assertIsNone(rec["event"])
            self.assertEqual(rec["windows"][0]["field_name"], row["field_name"])
            self.assertEqual(rec["windows"][0]["group_path"], row["group_path"])
