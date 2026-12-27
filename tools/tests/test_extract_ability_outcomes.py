"""An ability cast, its target counters and independently sent heals."""
from __future__ import annotations

import hashlib
import json
import struct
from types import SimpleNamespace

import pyarrow as pa
import pyarrow.parquet as pq

from support import TempDirTestCase, expected_source_hashes, run_cli
import test_ability_bindings as inv
import test_ability_updates as casts
import test_combat_actors as players
import test_controlled_pawns as pawns
from test_extract_combat import load
from test_extract_effect_states import merge
import test_extract_health as health
import test_phase_clocks as phase
import test_phase_samples as clocks
from wire_fixtures import field_row
from wire_bits import WireError

import ability_stream
import extract_ability_outcomes as tool


def game_rows():
    _, row, _ = phase.phase_fixture()
    return [row("Phase", 1, 2, 2), *phase.transition(row, 1, 2, 10, 3),
            *phase.transition(row, 2, 3, 125, 7), *phase.transition(row, 3, 4, 500, 10)]


def inventory():
    rows = [inv.row(h=6), inv.single(v=210)]
    return [dict(q, time_ms=200, packet_id=10, actor_net_guid=20) for q in rows]


def cast(*, subject=players.ONE, amount=5., **kw):
    rows = casts.fixture(subject=subject, round_number=0, slot=4, player=90, amount=amount, cast_time=1.25, **kw)
    return [dict(q, time_ms=2100, packet_id=30, channel_index=3, actor_net_guid=20) for q in rows]


def more(amount=6.):
    """A sparse patch containing only h16 and h20. Retain the identities."""
    rows = cast()
    raw = struct.pack("<f", amount)
    value = lambda h: (h, 32, raw)
    targets = casts.nest(18, [value(20)])
    effects = casts.nest(13, [value(16), targets])
    _, width, data = casts.nest(2, [effects])
    leaves = [dict(q, value_f64=amount, raw_bits=raw) for q in rows if q["handle"] in (16, 20)]
    leaves.append(dict(rows[-1], raw_bits=data, bit_count=width))
    return [dict(r, time_ms=2300, packet_id=50) for r in leaves]


def sequence(*, follow=True, **kw):
    phases = game_rows()
    rows = [*phases[:4], *players.records()[:2], *health.inputs(), *phases[4:7], *inventory(), *phases[7:],
            *health.notify(tm=2000, packet=18), health.clock(2000, 19, 80.),
            clocks.row(ms=2000, seconds=1.5), clocks.row(ms=2000, seconds=80.000001, h=21),
            *health.notify(tm=2050, packet=22, amount=3., life=5.), *cast(**kw)]
    if follow:
        rows.extend([*health.notify(tm=2150, packet=35, amount=1., life=6.), *more()])
    return rows


def fixture(root, rows, *, events=None, extra=(), declared=None, registry=None):
    roster, _, actors = phase.phase_fixture()
    roster.declared[phase.GAME].update(clocks.DECL)
    src = health.fixture(root, rows, additional=[*actors, *extra], references={
        14: ("InventoryComponent", 20), 46: (casts.COMPONENT, 20), **(registry or {})})
    path = src / "manifest.json"
    doc = json.loads(path.read_bytes())
    entries = {g["path"]: {f["handle"]: (f["name"], f["compatible_checksum"]) for f in g["fields"]}
               for g in doc["net_field_export_groups"]}
    groups = merge(entries, roster.declared, inv.DECL, casts.declaration(), declared or {})
    doc["net_field_export_groups"] = [
        dict(path=k, fields=[dict(handle=h, name=n, compatible_checksum=v) for h, (n, v) in g.items()])
        for k, g in groups.items()]
    path.write_text(json.dumps(doc), encoding="utf-8")
    pq.write_table(pa.Table.from_pylist(events or [inv.event(125)]), src / "events.parquet")
    return src


def sha(value):
    return hashlib.sha256(value).hexdigest()


class OutcomeTests(TempDirTestCase):
    def test_arrow_filter_keeps_damaged_names_by_route_and_skips_unrelated_calls(self):
        roster, _, _ = phase.phase_fixture()
        roster.declared[phase.GAME].update(clocks.DECL)
        routes = phase.Decoder(roster).routes.keys() | clocks.Samples(roster).routes.keys()
        controller = phase.REPLAY + phase.CNC
        for teams in (False, True):
            mask = ability_stream._mask(routes, teams)
            rows = [
                (controller, 0, "InputEvent", False),
                (controller, 3, "Movement", False),
                (controller, 20, "Renamed", True),
                (controller, 21, None, True),
                (controller, 3, phase.START, True),
                (phase.GAME, 60, None, True),
                (phase.GAME, 21, "Renamed", True),
                (phase.GAME, 115, None, True),
                (phase.GAME, 69, "DisplayRemainingTime", False),
                (phase.GAME, 70, "TeamEconomy", teams),
                (ability_stream.PLAYER_STATE_GROUPS[0], 20, None, True),
                (ability_stream.GROUP, 4, None, True),
            ]
            groups, slots, fields, expected = zip(*rows)
            for dictionary in (True, False):
                def strings(values):
                    column = pa.array(["unused", *values])
                    return (column.dictionary_encode() if dictionary else column).slice(1)

                batch = pa.record_batch([strings(groups), pa.array(slots, pa.uint32()), strings(fields)],
                                        names=["group_path", "handle", "field_name"])
                with self.subTest(teams=teams, dictionary=dictionary):
                    self.assertEqual(mask(batch).fill_null(False).to_pylist(), list(expected))

    def report(self, rows, *, code=0, **opts):
        root = self.tmp()
        src, dst = fixture(root, rows, **opts), root / "result"
        ret, out, err = run_cli(tool.main, "--export-dir", src, "--out-dir", dst)
        self.assertEqual((ret, err), (code, ""))
        doc = json.loads((dst / "receipt.json").read_bytes())
        self.assertEqual(doc["schema_version"], 1)
        self.assertEqual(doc["replay_build"], players.BUILD)
        self.assertEqual(doc["input_sha256_before"], doc["input_sha256_after"])
        self.assertEqual(set(doc["input_sha256_before"]),
                         {"fields.parquet", "actors.parquet", "events.parquet", "net_guids.parquet", "manifest.json"})
        self.assertEqual(doc["source_sha256"], expected_source_hashes(tool.__file__))
        self.assertTrue({"ability_healing.py", "phase_samples.py", "phase_clocks.py", "extract_health.py",
                         "extract_ability_outcomes.py", "ability_views.py", "ability_stream.py",
                         "ability_history.py", "ability_updates.py", "ability_bindings.py", "ability_totals.py",
                         "extract_kill_ledger.py", "controlled_pawns.py"} <= set(tool.SOURCES))
        self.assertEqual([json.loads(v) for v in out.splitlines()],
                         [doc[k] for k in ("counts", "rejection_reasons", "heal_bindings", "heal_results")])
        self.assertEqual(doc["counts"]["rejected"], sum(doc["rejection_reasons"].values()))
        self.assertEqual(sha((dst / "health" / "receipt.json").read_bytes()), doc["health_receipt_sha256"])
        self.assertEqual(set(doc["output_sha256"]), {k + ".ndjson" for k in
                         ("rounds", "phases", "transitions", "repeats", "clocks", "references",
                          "inventory", "updates", "frames", "casts", "changes", "heals")})
        for path in dst.rglob("*"):
            if not path.is_file():
                continue
            data = path.read_bytes()
            for secret in (players.ONE, players.TWO):
                self.assertNotIn(secret.encode(), data)
                self.assertNotIn(secret.encode().hex().encode(), data)
                self.assertNotIn(sha(secret.encode()).encode(), data)
            for row in rows:
                if row["group_path"] == casts.GROUP and row["handle"] in (2, 3) and len(row["raw_bits"]) >= 40:
                    self.assertNotIn(row["raw_bits"].hex().encode(), data)
            if path.parent == dst and path.suffix == ".ndjson":
                self.assertEqual(sha(data), doc["output_sha256"][path.name])
                self.assertEqual(doc["counts"][path.stem], len(data.splitlines()))
        return SimpleNamespace(doc=doc, counts=doc["counts"], path=dst,
                               **{name: load(dst, name) for name in tool.OUTPUTS})

    def test_ability_scan_collects_health_calls_and_fallback_matches(self):
        receipt, _ = self.assert_fields_passes_and_fallback(
            tool.extract, fixture(self.tmp(), sequence()), 2, 3, limit="extract_ability_outcomes.PENDING_LIMIT")
        self.assertGreater(receipt["counts"]["heals"], 0)

    def test_sparse_target_changes_preserve_exact_scope_and_first_clock(self):
        rows = sequence()
        report = self.report(rows)
        c = report.counts
        self.assertEqual([c[k] for k in ("rounds", "phases", "transitions", "repeats", "clocks",
                                         "inventory", "updates", "frames", "casts", "changes", "heals")],
                         [1, 10, 3, 0, 2, 2, 2, 2, 1, 2, 3])
        self.assertEqual((c["cast_rows"], c["verified_frames"], c["controlled_updates"], c["extra_zero_arrays"]),
                         (19, 2, 0, 0))
        self.assertEqual([c[k] for k in ("bound_heals", "matched_heals", "unmatched_bound_heals", "healing_targets",
                                         "exact_prefixes", "first_heal_clocks", "sampled_effect_times",
                                         "equal_effect_times")],
                         [3, 3, 0, 2, 2, 1, 1, 1])
        self.assertEqual((c["health_rejected"], c["rejected"]), (0, 0))
        self.assertEqual(report.doc["heal_results"], {"unique_sum": 2})
        self.assertEqual(report.doc["heal_bindings"], {"bound": 3})
        self.assertEqual([r["value"] for r in report.phases], [1, 1, 2, 2, 2, 3, 3, 3, 4, 4])
        self.assertEqual([r["old_phase"] for r in report.transitions], [1, 2, 3])
        self.assertEqual([r["value"] for r in report.clocks], [1.5, 80.000001])
        self.assertEqual([r["value"] for r in report.inventory],
                         [16, [[report.inventory[1]["physical_row_ordinal"], 210]]])
        u, v = report.updates
        for r in (u, v):
            self.assertTrue(r["redacted"])
            windows = rows[r["first_row_ordinal"]:r["last_row_ordinal"]+1]
            self.assertEqual(r["widths"], [x["bit_count"] for x in windows])
            self.assertEqual(r["handles"], [x["handle"] for x in windows])
            self.assertEqual(r["body"]["player_state_net_guid"], 30)
            self.assertIsNone(r["possession"])
        self.assertEqual([s["path"] for s in u["shapes"]], [[], [0, 9], [0, 13], [0, 13, 0, 18]])
        self.assertEqual([s["path"] for s in v["shapes"]], [[], [0, 13], [0, 13, 0, 18]])
        summary, = report.casts
        self.assertEqual(summary["source_player_state_net_guid"], 30)
        self.assertEqual(summary["source_character_net_guid"], 20)
        self.assertEqual(summary["clock"]["reported_phase"]["projected_ms"], 1750.)
        observation = summary["clock"]["observation"]
        self.assertTrue(observation["round_event_agrees"])
        self.assertEqual((observation["prior_phase"], observation["through_ms_phase"]), (4, 4))
        self.assertEqual(summary["first_row_ordinal"], u["first_row_ordinal"])
        self.assertEqual(report.doc["reported_observed_pair"]["4/4"], 1)
        self.assertEqual(report.doc["reported_observed_pair"]["5/2"], 0)
        self.assertEqual([c[k] for k in ("first_effect", "repeated_effect", "effect_time_change", "statistic_change",
                                         "round_event_agreement", "projection_close_32")], [1, 1, 0, 0, 1, 0])
        self.assertEqual(summary["first_round_phase"], 4)
        self.assertEqual(summary["values"], report.frames[1]["values"])
        self.assertEqual([f["values"]["effects"][0]["value"] for f in report.frames], [5., 6.])
        self.assertEqual([f["source_player_state_net_guid"] for f in report.frames], [30]*2)
        self.assertEqual([h["counter"]["value_row_ordinal"] for h in report.heals],
                         [u["last_row_ordinal"]-1]*2+[v["last_row_ordinal"]-1])
        self.assertEqual([h["first_row_ordinal"] for h in report.heals],
                         [x["first_row_ordinal"] for x in load(report.path/"health", "links")])
        first, second = report.changes
        self.assertEqual([z["targets"][0]["heal_prefix"]["calls"] for z in (first, second)], [2, 1])
        self.assertEqual((first["previous_value"], second["previous_value"], second["difference"]), (None, 5., 1.))
        timing = first["first_heal"]
        self.assertEqual((timing["phase"], timing["time_ms"], timing["difference_ms"]), (4, 2000, 0.))
        self.assertEqual(timing["first_call_ordinal"], report.heals[0]["first_row_ordinal"])
        self.assertTrue(timing["sample"]["elapsed"]["equal"])
        self.assertTrue(timing["sample"]["world"]["transform_equal_f32"])
        self.assertIsNone(second["first_heal"])

    def test_unreported_calls_receipts_and_witnesses_remain_visible(self):
        rows = sequence(follow=False, amount=2.)
        rows.insert(14, field_row())
        report = self.report(rows)
        self.assertEqual(report.counts["matched_heals"], 1)
        self.assertEqual(report.counts["unmatched_bound_heals"], 1)
        self.assertIsNone(report.heals[-1]["counter"])
        only = report.changes[0]["targets"][0]["heal_prefix"]
        self.assertEqual((only["all_preceding"], only["one_more"], only["first_minus_observation_ms"]),
                         (5., 5., -100))
        self.assertEqual(sum(x.get("redacted", False) for x in report.references), 2)
        self.assertTrue(all(x["raw_bits_hex"] is None for x in report.references if x["field_name"] == "UniqueId"))
        for name in ("phases", "clocks", "references", "inventory"):
            for record in getattr(report, name):
                if not record.get("redacted"):
                    self.assertEqual(record["raw_bits_hex"], rows[record["physical_row_ordinal"]]["raw_bits"].hex())

    def test_missing_binding_mismatched_subject_and_empty_targets(self):
        report = self.report(sequence(subject=players.TWO))
        self.assertEqual(report.counts["verified_frames"], 0)
        self.assertEqual(report.doc["heal_results"], {"no_caster": 2})
        self.assertIsNone(report.casts[0]["source_character_net_guid"])
        self.assertEqual(report.casts[0]["values"]["player"]["player_state_net_guid"], 90)
        orphan = self.report([r for r in sequence() if r["field_name"] != "Contents"])
        self.assertEqual(orphan.doc["heal_bindings"], {"no_inventory": 3})
        self.assertEqual(orphan.doc["heal_results"], {"no_preceding_call": 1, "prior_unresolved": 1})
        self.assertEqual(orphan.counts["matched_heals"], 0)
        self.assertFalse(orphan.counts["first_heal_clocks"])
        empty = self.report(sequence(follow=False, target=False))
        self.assertIsNone(empty.changes[0]["first_heal"])
        self.assertEqual(empty.counts["healing_targets"], 0)
        self.assertEqual(empty.counts["unmatched_bound_heals"], 2)

    def test_wrong_stat_or_broken_later_source_does_not_receive_credit(self):
        report = self.report(sequence(key="DamageDealt", stat=1))
        self.assertEqual(len(report.changes), 2)
        self.assertEqual(report.counts["healing_targets"], 0)
        self.assertTrue(all("first_heal" not in item for item in report.changes))
        self.assertTrue(all(h["counter"] is None for h in report.heals))
        rows = sequence()
        last = max(i for i, r in enumerate(rows) if r["field_name"].endswith(".HealTaken"))
        rows[last]["raw_bits"] = bytes(4)
        bad = self.report(rows, code=1)
        self.assertEqual(bad.counts["health_rejected"], 1)
        self.assertEqual(bad.counts["heals"], 2)
        self.assertEqual(bad.doc["heal_results"], {"rejected_input": 2})
        self.assertEqual(bad.counts["matched_heals"], 0)
        self.assertTrue(next(iter(bad.doc["rejection_reasons"])).startswith("health."))

    def test_rejected_cast_splits_state_and_never_publishes_account_bytes(self):
        patch = more()
        patch[1]["value_f64"] = 12.
        report = self.report([*sequence(follow=False), *patch, *more(8.)], code=1)
        self.assertEqual([r["status"] for r in report.updates],
                         ["decoded", "effect_scalar_value", "cast_incomplete_item"])
        self.assertEqual(report.counts["rejected"], 2)
        self.assertEqual((report.counts["updates"], report.counts["frames"], report.counts["casts"]), (3, 1, 1))
        self.assertIsNone(report.updates[1]["shapes"])
        self.assertEqual(report.doc["heal_results"], {"rejected_input": 1})
        for change in ({"field_name": "Renamed"}, {"group_path": "OutOfPlace"}):
            rows = sequence(follow=False)
            rows[-1].update(change)
            miss = self.report(rows, code=1)
            self.assertEqual(miss.counts["cast_rows"], 16)
            self.assertEqual(miss.counts["frames"], 0)
            self.assertTrue(miss.updates[0]["redacted"])
        rows = sequence(follow=False)
        rows[4]["field_name"] = "Renamed"
        report = self.report(rows, code=1)
        self.assertIn("combat_identity_name", report.doc["rejection_reasons"])
        self.assertIsNone(report.references[0]["raw_bits_hex"])
        self.assertIsNone(report.frames[0]["values"]["player"])

    def test_missing_transition_and_rejected_writes_do_not_support_heals(self):
        rows = sequence()
        del rows[3]
        bad = self.report(rows, code=1)
        self.assertEqual(bad.counts["transitions"], 0)
        self.assertEqual(bad.counts["matched_heals"], 0)
        self.assertIsNone(bad.casts[0]["clock"])
        for name in ("GamePhaseElapsedTime", "ClientGamePhaseBegin.NewPhase", "ItemSlots", "Contents"):
            rows = sequence(follow=False)
            row = next(r for r in rows if r["field_name"] == name)
            row["field_name"] = "Damaged"
            bad = self.report(rows, code=1)
            self.assertEqual(bad.counts["rejected"], 1)
            self.assertEqual(bad.doc["heal_results"], {"rejected_input": 1})
            self.assertIsNone(bad.changes[0]["first_heal"])

    def test_repeated_broadcast_empty_trailer_and_sample_disagreement(self):
        rows = sequence(follow=False)
        # One existing target, no leaf writes. The capacity alone cannot
        # initialize a target on a consumer without earlier state.
        _, width, raw = casts.nest(2, [casts.nest(13, [(18, 24, bytes([2, 0, 0]))])])
        delta = dict(rows[-1], raw_bits=raw, bit_count=width, time_ms=2400, packet_id=60)
        missing = self.report([*game_rows(), delta], code=1)
        self.assertEqual(missing.counts["frames"], 0)
        rows.append(delta)
        pos = next(i for i, q in enumerate(rows) if q["field_name"].endswith(".HealTaken"))
        rows.insert(pos, dict(game_rows()[-2], time_ms=1500, packet_id=14))
        i = next(i for i, q in enumerate(rows) if q["field_name"] == "GamePhaseElapsedTime")
        rows[i] = clocks.row(ms=2000, seconds=1.25)
        report = self.report(rows)
        self.assertEqual(report.counts["extra_zero_arrays"], 1)
        self.assertEqual(report.repeats, [dict(phase=4, time_ms=1500, row_ordinal=pos,
                                              transition_row_ordinal=pos-2)])
        self.assertEqual(report.counts["transitions"], 3)
        check = report.changes[0]["first_heal"]["sample"]["elapsed"]
        self.assertEqual((check["row_ordinal"], check["difference"], check["equal"]), (i, -.25, False))
        self.assertEqual((report.counts["sampled_effect_times"], report.counts["equal_effect_times"]), (1, 0))
        self.assertEqual(report.counts["matched_heals"], 2)

    def test_no_cast_is_a_valid_absence(self):
        report = self.report(game_rows())
        self.assertEqual([report.counts[k] for k in ("updates", "casts", "heals", "changes", "frames", "rejected")],
                         [0]*6)
        self.assertEqual(report.doc["heal_bindings"], {})
        self.assertEqual(report.doc["heal_results"], {})

    def test_invalid_event_prevents_publication_and_identifiers_stay_private(self):
        root = self.tmp()
        src = fixture(root, sequence(), events=[dict(inv.event(125), word0=1)])
        dst = root / "result"
        ret, out, err = run_cli(tool.main, "--export-dir", src, "--out-dir", dst)
        self.assertEqual((ret, out), (1, ""))
        self.assertEqual(err, "ability input or output failed (WireError)\n")
        self.assertFalse(dst.exists())
        self.assertEqual(list(root.glob(".ability-outcomes-*")), [])

    def test_health_rejections_cannot_republish_misnamed_identity_or_cast_windows(self):
        for idx, label in ((4, "Owner"), (4, "SpawnedCharacter"), (4, "MulticastNotifyHeal.HealTaken"),
                           (-1, "PlayerState"), (-1, "MulticastNotifyDamage_Base.DamageTaken")):
            rows = sequence(follow=False)
            rows[idx]["field_name"] = label
            report = self.report(rows, code=1)
            ordinal = idx % len(rows)
            root = report.path / "health"
            candidates = load(root, "history")
            candidates.extend(part for call in load(root, "calls") for part in call["windows"])
            item, = [r for r in candidates if r["physical_row_ordinal"] == ordinal]
            self.assertIsNone(item["raw_bits_hex"])
            self.assertTrue(item["redacted"])
            self.assertEqual(item["bit_count"], rows[idx]["bit_count"])
            self.assertGreater(report.counts["health_rejected"], 0)

    def test_targeting_form_needs_its_own_prior_pawn_and_body_evidence(self):
        root = "/Game/Characters/Rift/"
        body = root + "Rift_PC.Rift_PC_C"
        form = root + "S0/Ability_X/WorldTargeting/Rift_TargetingForm_PC.Rift_TargetingForm_PC_C"
        classes = {30: players.PS, 250: body, 252: form}
        declared = {p: {h: (k, ck) for k, (h, ck) in pawns.FIELDS.items() if k != pawns.BODY}
                    for p in (form, body)}
        opts = dict(declared=declared, registry={46: (casts.COMPONENT, 252)},
                    extra=[players.actor(a, a//2, classes[a]) for a in (250, 252)])
        writes = [players.row(30, "SpawnedCharacter", 250), players.row(30, "Owner", 150)]
        for a, key, value in ((250, "Owner", 150), (250, "PlayerState", 30), (252, "Owner", 150),
                              (252, "Instigator", 250), (252, "PlayerState", 30)):
            writes.append(pawns.row(a, key, value, 6, classes=classes, time_ms=40))
        phases = game_rows()
        start = [*phases[:4], *players.records()[:2]]
        end = [*phases[4:], *[dict(r, actor_net_guid=252, channel_index=126) for r in cast(stat=1, key="DamageDealt")]]
        result = self.report([*start, *writes, *end], **opts)
        self.assertEqual((result.counts["controlled_updates"], result.counts["verified_frames"]), (1, 1))
        update, = result.updates
        evidence = update["possession"]
        self.assertEqual((evidence["source_body"], evidence["shared_owner_net_guid"]), (update["body"], 150))
        self.assertEqual(evidence["pawn_player_state_row_ordinal"], len(start)+6)
        self.assertEqual(update["body"]["spawned_row_ordinal"], len(start))
        self.assertEqual(result.casts[0]["actor_net_guid"], 252)
        for record in (result.frames[0], result.casts[0], result.changes[0]):
            self.assertEqual((record["source_character_net_guid"], record["source_player_state_net_guid"]), (250, 30))
        for n in (0, 2, 4, 5, 6):
            later = self.report([*start, *writes[:n], *writes[n+1:], *end, writes[n]], **opts)
            self.assertEqual((later.counts["controlled_updates"], later.counts["verified_frames"]), (0, 0))
            self.assertIsNone(later.updates[0]["body"])
            self.assertIsNone(later.casts[0]["source_player_state_net_guid"])

    def test_first_heal_takes_earliest_exact_target_in_its_own_phase(self):
        timeline = phase.timeline()
        samples = SimpleNamespace(compare=lambda *args: args)
        a = {"heal_prefix": {"result": "unique_sum", "first_call_ordinal": 13}}
        b = {"heal_prefix": {"result": "unique_sum", "first_call_ordinal": 11}}
        change = dict(previous_value=None, ambiguous=False, targets=[a, b], round=0, time=.0625)
        accepted = {11: (dict(time_ms=260, packet_id=13), 123.5),
                    13: (dict(time_ms=325, packet_id=15), 124.)}

        def check(period=timeline, **edits):
            return tool.first_heal(change | edits, accepted, period, samples, 30)

        self.assertEqual(check(), dict(first_call_ordinal=11, phase=4, state_row_ordinal=9,
                                       time_ms=260, transform_time=123.5, difference_ms=-2.5,
                                       sample=(30, 260, .0625, 123.5)))
        self.assertEqual(check(targets=[a])["phase"], 5)
        self.assertIsNone(check(None))
        for fields in (dict(previous_value=0.), dict(ambiguous=True), dict(round=1), dict(targets=[]),
                       dict(targets=[a, {}]), dict(targets=[a, {"heal_prefix": {"result": "unresolved"}}])):
            self.assertIsNone(check(**fields))
        accepted[11] = (dict(time_ms=260, packet_id=10), None)
        self.assertIsNone(check())

    def test_rejected_same_slot_does_not_leave_the_previous_subject_in_force(self):
        rows = sequence(follow=False)
        rows.insert(6, dict(rows[4], field_name="Other"))
        result = self.report(rows, code=1)
        self.assertEqual(result.doc["rejection_reasons"], {"combat_identity_name": 1})
        self.assertEqual(result.counts["verified_frames"], 0)
        self.assertIsNone(result.frames[0]["values"]["player"])
        self.assertTrue(result.references[2]["redacted"])
        self.assertEqual(result.doc["heal_results"], {"rejected_input": 1})

    def test_health_link_stream_uses_the_matching_call_and_clock(self):
        root = self.tmp()
        calls = [dict(first_row_ordinal=i, function=fn) for i, fn in
                 ((21, "MulticastNotifyHeal"), (35, "MulticastNotifyOverhealDecay"),
                  (48, "MulticastNotifyDamage_Base"), (90, "MulticastNotifyHeal"))]
        links = [dict(first_row_ordinal=i, transform_time=t) for i, t in ((21, 2.), (35, 3.), (90, 8.))]
        reader = SimpleNamespace(heals=[])
        reader.offer = lambda call, _: reader.heals.append(call)

        def store(name, rows):
            (root / name).write_text("".join(json.dumps(r) + "\n" for r in rows), encoding="utf-8")

        store("calls.ndjson", calls)
        store("links.ndjson", links)
        self.assertEqual(list(tool._read_heals(root, reader)), [(21, (calls[0], 2.)), (90, (calls[-1], 8.))])
        store("links.ndjson", links[::-1])
        with self.assertRaisesRegex(WireError, "ability_health_order"):
            list(tool._read_heals(root, reader))
        store("links.ndjson", links[:-1])
        with self.assertRaises(ValueError):
            list(tool._read_heals(root, reader))
