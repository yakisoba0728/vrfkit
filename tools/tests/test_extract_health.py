"""Run the health extractor against wire fixtures spanning Parquet row groups."""
from __future__ import annotations

import hashlib
import json

import pyarrow as pa
import pyarrow.parquet as pq

from support import TempDirTestCase, run_cli
import test_combat_actors as players
import test_damage_calls as hits
from test_extract_combat import call as hit, load
from test_extract_effect_states import merge
import test_health_calls as wire
import test_health_sources as evidence
from wire_fixtures import FIELD_SCHEMA, field_row

import extract_health as tool


def notify(fn=wire.HEAL, *, tm=500, packet=15, amount=2., life=2., **options):
    if fn != wire.RESET:
        options.update(controller=150, pawn=20, amount=amount, changes=[(84, life, amount, True)])
    return [dict(row, channel_index=7) for _, row in wire.call(fn, packet=packet, time=tm, **options)]


def inputs():
    return [row for _, row in evidence.inputs()[:-1]]


def clock(tm, packet, value):
    return dict(evidence.clock(tm, value), packet_id=packet)


def sequence():
    first = [(84, 0., 3., True), (86, 5., -5., True)]
    second = [(86, 5., 0., True), (84, 0., 0., True)]
    return [field_row(), *players.records()[:2], *inputs(), *hit(), *notify(), clock(500, 16, 10.),
            *notify(tm=520, packet=17, life=4.), clock(520, 18, 10.015625),
            *notify(wire.DECAY, tm=540, packet=19, amount=1., life=3.), clock(540, 20, 10.0625),
            *notify(wire.RESET, tm=580, packet=21, changes=first, serial=10),
            *notify(wire.RESET, tm=580, packet=22, changes=second, serial=11), clock(580, 23, 10.125),
            *[dict(row, time_ms=700, packet_id=25) for row in hit(fn=hits.DIRECT)],
            clock(702, 26, 10.25)]


def fixture(root, rows, *, build=players.BUILD, declarations=None, references=None, additional=()):
    export = root / "export"
    export.mkdir()

    def write(name, data, schema=None):
        pq.write_table(pa.Table.from_pylist(data, schema=schema), export / (name + ".parquet"), row_group_size=3)

    if declarations is None:
        declarations = merge(players.declarations(), wire.decl(), hits.decl())
        declarations[evidence.HERO] = declarations[players.PC].copy()
        for opened in evidence.OPEN.values():
            entries = declarations.setdefault(opened["class_path"], {})
            entries.update({h: (k, crc) for k, (h, crc) in evidence.SLOTS.items()})
    tables = [dict(path=g, fields=[dict(handle=h, name=k, compatible_checksum=crc)
                                   for h, (k, crc) in slots.items()]) for g, slots in declarations.items()]
    (export / "manifest.json").write_text(json.dumps(dict(replay_build=build, net_field_export_groups=tables)),
                                          encoding="utf-8")
    write("fields", rows, FIELD_SCHEMA)
    write("actors", [*evidence.OPEN.values(), evidence.CLOSE, *additional])
    registry = hits.REG | (references or {})
    write("net_guids", [dict(net_guid=i, path=k, outer_net_guid=a) for i, (k, a) in registry.items()])
    return export


class HealthTests(TempDirTestCase):
    def export(self, rows, *, code=0, **options):
        root = self.tmp()
        src, dst = fixture(root, rows, **options), root / "result"
        ret, out, err = run_cli(tool.main, "--export-dir", src, "--out-dir", dst)
        self.assertEqual((ret, err), (code, ""))
        doc = json.loads((dst / "receipt.json").read_text(encoding="utf-8"))
        self.assertEqual(doc["schema_version"], 1)
        self.assertEqual(doc["replay_build"], options.get("build", players.BUILD))
        self.assertEqual(list(map(json.loads, out.splitlines())), [doc["counts"], doc["rejection_reasons"]])
        self.assertEqual(doc["counts"]["rejected"], sum(doc["rejection_reasons"].values()))
        self.assertEqual(doc["input_sha256_before"], doc["input_sha256_after"])
        self.assertEqual(set(doc["input_sha256_before"]), {"manifest.json", "actors.parquet", "net_guids.parquet",
                                                          "fields.parquet"})
        self.assertEqual(set(doc["source_sha256"]), set(tool.SOURCES))
        self.assertTrue({"extract_health.py", "health_calls.py", "health_sources.py", "health_history.py",
                         "damage_calls.py", "damage_arrays.py", "reload_evidence.py"} <= set(tool.SOURCES))
        self.assertEqual(set(doc["output_sha256"]), {k + ".ndjson" for k in
                                                     ("calls", "history", "links", "balances", "sweeps", "intervals")})
        for path in dst.iterdir():
            data = path.read_bytes()
            for secret in (players.ONE, players.TWO):
                self.assertNotIn(secret.encode(), data)
                self.assertNotIn(secret.encode().hex().encode(), data)
            if path.suffix == ".ndjson":
                self.assertEqual(doc["output_sha256"][path.name], hashlib.sha256(data).hexdigest())
                self.assertEqual(doc["counts"][path.stem], len(data.splitlines()))
        self.assertEqual(doc["counts"]["selected_rows"], doc["counts"]["call_rows"]+doc["counts"]["history"])
        for cmd in load(dst, "calls"):
            i, j = cmd["first_row_ordinal"], cmd["last_row_ordinal"]
            self.assertEqual(len(cmd["windows"]), j-i+1)
            for n, part in enumerate(cmd["windows"], i):
                row = rows[n]
                self.assertEqual(part["physical_row_ordinal"], n)
                for key in ("field_name", "handle", "compatible_checksum", "bit_count"):
                    self.assertEqual(part[key], row[key])
                self.assertEqual(part["raw_bits_hex"], row["raw_bits"].hex() if row["raw_bits"] is not None else None)
        return dst, doc

    def test_dictionary_columns_match_plain_strings(self):
        rows = sequence() + [field_row()]
        plain_root, encoded_root = self.tmp(), self.tmp()
        plain, encoded = fixture(plain_root, rows), fixture(encoded_root, rows)
        path = encoded / "fields.parquet"
        with pq.ParquetFile(path) as reader:
            data = reader.read(use_threads=False)
        for name in ("group_path", "field_name"):
            data = data.set_column(data.schema.get_field_index(name), name, data[name].dictionary_encode())
        pq.write_table(data, path, row_group_size=3)
        left = tool.extract(plain, plain_root / "out")
        right = tool.extract(encoded, encoded_root / "out")
        self.assertEqual((left["counts"], left["rejection_reasons"]),
                         (right["counts"], right["rejection_reasons"]))
        for name in tool.OUTPUTS:
            self.assertEqual((plain_root / "out" / f"{name}.ndjson").read_bytes(),
                             (encoded_root / "out" / f"{name}.ndjson").read_bytes())

    def test_damage_heal_decay_section_cycles_and_all_raw_windows(self):
        rows = sequence()
        dst, doc = self.export(rows)
        counts = doc["counts"]
        self.assertEqual(doc["decoded_functions"], {wire.HEAL: 2, wire.DECAY: 1, wire.RESET: 2,
                                                     hits.DIRECT: 1, hits.POINT: 1})
        self.assertEqual(counts["selected_rows"], len(rows)-4)
        self.assertEqual(counts["history"], len(inputs())+4)
        self.assertEqual([counts[k] for k in ("calls", "links", "balances", "sweeps", "intervals", "rejected")],
                         [7, 5, 11, 1, 1, 0])
        self.assertEqual([counts[k] for k in ("recipients", "senders", "controllers", "origins",
                                              "unique_clocks", "alternating_clocks", "prior_sections",
                                              "balanced", "complete_sweeps", "changing_sweeps")],
                         [5, 3, 3, 3, 5, 0, 9, 7, 1, 0])
        self.assertEqual([counts[k] for k in ("compared_amounts", "opposite_balanced",
                                              "older_sections", "older_balanced")], [5, 2, 7, 0])
        calls = load(dst, "calls")
        self.assertEqual([c["function"] for c in calls], [hits.POINT, wire.HEAL, wire.HEAL, wire.DECAY,
                                                         wire.RESET, wire.RESET, hits.DIRECT])
        self.assertEqual([c["amount_residual"] for c in calls], [0., 0., 0., 0., None, None, 0.])
        self.assertEqual([c["parameters"]["LifeChangeBySection"][0]["LifeResult"] for c in calls[1:4]], [2., 4., 3.])
        for cmd in calls:
            self.assertEqual(cmd["status"], "decoded")
            first = rows[cmd["first_row_ordinal"]]
            for k in ("time_ms", "packet_id", "channel_index", "actor_net_guid", "object_net_guid", "group_path",
                      "handle"):
                self.assertEqual(cmd[k], first[k])
        links = load(dst, "links")
        self.assertEqual([r["first_row_ordinal"] for r in links], [cmd["first_row_ordinal"] for cmd in calls[1:6]])
        self.assertEqual([r["origin"]["ability_net_guid"] for r in links[:3]], [210]*3)
        self.assertEqual([r["controller"]["controller_net_guid"] for r in links[:3]], [150]*3)
        self.assertEqual([r["recipient"]["player_state_net_guid"] for r in links], [90]*5)
        self.assertEqual([r["transform_time"] for r in links], [10., 10.015625, 10.0625, 10.125, 10.125])
        balances = load(dst, "balances")
        self.assertEqual([r["life_result"] for r in balances], [0., 0., 2., 4., 3., 0., 5., 5., 0., 0., 0.])
        self.assertEqual([r["residual"] for r in balances], [None, None, 0., 0., 0., 0., 0., 0., 0., -65., -10.])
        self.assertEqual(balances[4]["opposite_residual"], 2.)
        group, = load(dst, "sweeps")
        self.assertEqual(group["event_indices"], [10, 11])
        self.assertEqual(group["leading_sections"], [84, 86])
        delta, = load(dst, "intervals")
        self.assertEqual(delta["per_transform_second"], 128.)
        self.assertEqual(delta["per_replay_second"], 100.)

    def test_bad_call_cuts_history_without_suppressing_other_calls(self):
        invalid = notify(tm=510, packet=16)
        invalid[2]["raw_bits"] = bytes(4)
        second = notify(tm=530, packet=18)
        dst, doc = self.export(inputs()+notify()+invalid+second, code=1)
        first, bad, again = load(dst, "calls")
        self.assertEqual(doc["counts"]["rejected"], 1)
        self.assertEqual(doc["decoded_functions"][wire.HEAL], 2)
        self.assertEqual(bad["status"], next(iter(doc["rejection_reasons"])))
        self.assertIsNone(bad["function"])
        self.assertIsNone(bad["parameters"])
        self.assertIsNone(bad["amount_residual"])
        self.assertEqual(bad["windows"][2]["actor_net_guid"], invalid[2]["actor_net_guid"])
        self.assertEqual([v["first_row_ordinal"] for v in load(dst, "links")],
                         [first["first_row_ordinal"], again["first_row_ordinal"]])
        self.assertEqual([v["previous"] for v in load(dst, "balances")], [None, None])
        self.assertEqual(load(dst, "intervals"), [])

    def test_name_or_slot_brings_in_rejected_calls_and_unrelated_gaps_split(self):
        for src in (notify(), hit()):
            renamed = [dict(r, field_name="Unknown."+r["field_name"].split(".", 1)[1]) for r in src]
            shifted = [dict(r, handle=199, group_path="Unknown") for r in src]
            broken = src[:3]+[field_row()]+src[3:]
            dst, doc = self.export(renamed + shifted + broken, code=1)
            self.assertEqual(doc["counts"]["call_rows"], len(src)*3)
            self.assertEqual(doc["counts"]["rejected"], 4)
            self.assertEqual([len(r["windows"]) for r in load(dst, "calls")], [len(src), len(src), 3, len(src)-3])
            self.assertFalse(load(dst, "balances"))

    def test_expected_and_declared_slots_are_independent_candidates(self):
        profile = hits.decl()
        profile[wire.CNC][92] = (wire.HEAL, 791426194)
        item = dict(notify()[0], field_name="Unknown")
        fields = [item, field_row(), dict(item, handle=92), dict(item, group_path="Other"),
                  dict(item, handle=0, group_path="Other")]
        dst, doc = self.export(fields, declarations=profile, code=1)
        self.assertEqual(doc["counts"]["rejected"], 2)
        self.assertEqual(doc["counts"]["call_rows"], 2)
        self.assertEqual([v["first_row_ordinal"] for v in load(dst, "calls")], [0, 2])

    def test_extra_clocks_and_unrelated_owners_at_the_same_time(self):
        unrelated = [evidence.clock(a=20), evidence.sample(80, "Owner", 999), evidence.sample(90, "Instigator", 80)]
        dst, doc = self.export(notify()+unrelated+[clock(500, 16, 10.)])
        self.assertEqual(doc["counts"]["history"], 1)
        self.assertEqual(load(dst, "history")[0]["physical_row_ordinal"], len(notify())+3)

    def test_a_bad_call_parameter_named_like_a_clock_is_one_rejection(self):
        row = dict(notify()[0], field_name=evidence.TIME)
        dst, doc = self.export([row], code=1)
        self.assertEqual(doc["counts"]["selected_rows"], 1)
        self.assertEqual(doc["counts"]["rejected"], 1)
        self.assertFalse(load(dst, "history"))

    def test_the_older_control_can_match_when_the_previous_observation_does_not(self):
        dst, doc = self.export(notify()+notify(life=4., packet=16)+notify(life=4., packet=17))
        self.assertEqual(doc["counts"]["older_balanced"], 1)
        self.assertEqual(doc["counts"]["balanced"], 1)
        self.assertEqual(load(dst, "balances")[-1]["residual"], 2.)

    def test_bad_owner_and_clock_are_cuts_only_in_their_own_streams(self):
        bad = evidence.sample(210, "Owner", 20, bit_count=7)
        rows = inputs()+[bad]+notify()+[dict(clock(500, 16, 10.), value_f64=4.)]
        dst, doc = self.export(rows, code=1)
        self.assertEqual(doc["counts"]["rejected"], 2)
        self.assertEqual(doc["counts"]["calls"], 1)
        proof, = load(dst, "links")
        self.assertIsNotNone(proof["recipient"])
        self.assertIsNotNone(proof["controller"])
        self.assertIsNone(proof["origin"])
        self.assertIsNone(proof["transform_time"])
        self.assertEqual(proof["clock_rows"], [len(rows)-1])
        self.assertEqual([w["value"] for w in load(dst, "history")[-2:]], [None, None])

    def test_clock_pairing_uses_whole_ticks(self):
        left, right = clock(500, 16, 10.), clock(500, 18, 10.03125)
        fields = inputs()+notify()+[left]+notify(packet=17, life=4.)+[right]
        dst, doc = self.export(fields)
        self.assertEqual(doc["counts"]["alternating_clocks"], 2)
        self.assertEqual([v["transform_time"] for v in load(dst, "links")], [10., 10.03125])
        value, = load(dst, "intervals")
        self.assertEqual(value["per_transform_second"], 64.)
        self.assertIsNone(value["per_replay_second"])
        dst, doc = self.export(inputs()+notify()+[left, right])
        self.assertEqual(doc["counts"]["ambiguous_clocks"], 1)
        self.assertIsNone(load(dst, "links")[0]["transform_time"])

    def test_earlier_build_placed_and_short_recording(self):
        level = "Ascent_Gameplay_Dynamic"
        reg = {81: ("WindowShieldA1", 91), 83: ("DamageHandlerComponent", 81),
               87: ("ChildRegionDamageSection", 81), 91: ("PersistentLevel", 93),
               93: (level, 95), 95: ("/Game/Maps/Ascent/" + level, None)}
        opening = dict(wire.OPEN, actor_net_guid=81, class_path=None)
        static = [dict(r, object_net_guid=83) for _, r in
                  wire.call(build=wire.OLD, target=81, changes=[(87, 100., 0.5, True)])[:6]]
        dst, doc = self.export(static, build=wire.OLD, declarations=wire.decl(wire.OLD), references=reg,
                               additional=[opening])
        self.assertEqual(doc["counts"]["placed_heals"], 1)
        self.assertEqual(load(dst, "calls")[0]["placed_actor"]["actor_path"], "WindowShieldA1")
        self.assertIsNone(load(dst, "links")[0]["sender"])
        self.assertEqual(doc["counts"]["origins"], 0)
        dst, doc = self.export(notify(wire.RESET), build=wire.VERSION+"12.11")
        self.assertEqual(doc["decoded_functions"][wire.RESET], 1)
        self.assertEqual(doc["counts"]["missing_clocks"], 1)
        self.assertEqual(len(load(dst, "balances")), 2)

    def test_residual_is_a_measurement(self):
        calls = notify()
        # Change only the separately transmitted amount, including its typed value.
        calls[0] = notify(amount=4.)[0]
        decays = notify(wire.DECAY, tm=510, packet=17)
        decays[0] = notify(wire.DECAY, tm=510, packet=17, amount=6.)[0]
        dst, doc = self.export(calls+decays)
        self.assertEqual([r["amount_residual"] for r in load(dst, "calls")], [2., 4.])
        self.assertEqual(doc["counts"]["different_amounts"], 2)
        self.assertEqual(doc["counts"]["balanced"], 0)
        self.assertEqual(doc["counts"]["prior_sections"], 1)

    def test_empty_input_prints_zeros_and_takes_no_other_cache_slots(self):
        dst, doc = self.export([field_row(), field_row(group_path=wire.CNC, field_name="Other", handle=2)])
        self.assertTrue(all(n == 0 for n in doc["counts"].values()))
        self.assertEqual(doc["decoded_functions"], dict.fromkeys((wire.HEAL, wire.RESET, wire.DECAY,
                                                                  hits.POINT, hits.DIRECT), 0))
        self.assertFalse(load(dst, "history"))

    def test_input_failure_and_existing_destination_do_not_publish(self):
        root = self.tmp()
        src = fixture(root, sequence())
        for dest in (src, src / "inside", root):
            ret, _, err = run_cli(tool.main, "--export-dir", src, "--out-dir", dest)
            self.assertEqual(ret, 1)
            self.assertTrue(err)
            self.assertNotIn(str(root), err)
            self.assertFalse((dest / "receipt.json").exists())
        (src / "actors.parquet").write_bytes(b"broken")
        ret, _, err = run_cli(tool.main, "--export-dir", src, "--out-dir", root / "dest")
        self.assertEqual(ret, 1)
        self.assertNotIn(str(root), err)
        self.assertEqual(list(root.iterdir()), [src])
