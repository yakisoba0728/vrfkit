"""Blind manager populations, sparse updates and duration comparisons."""
from __future__ import annotations

import struct
from types import SimpleNamespace

import support
import blind_effect_fixtures as effects
import blind_fixtures as f
import blind_populations as stream
from blind_assets import GUIDE
from movement_evidence import Actors
from replication_schema import Declarations
from wire_fixtures import FIELD_SCHEMA, packed


def refresh_rows(*, elapsed=15, source=130, offset=0):
    def rpc(fn, n, time, packet, clock):
        rows = effects.at(effects.command(fn, n=n + offset), time_ms=time, packet_id=packet)
        key = "StartMovementTime" if fn == effects.PLAY else "StopMovementTime"
        effects.change(rows, key, value_f64=clock, raw_bits=struct.pack("<f", clock))
        return [r for _, r in rows]

    def manager(time, packet, duration, members):
        coords = dict(t=time, packet=packet, actor_net_guid=20, object_net_guid=28, channel_index=3)
        patches = [(0, members)] if members else []
        return [r for _, r in f.delta(len(patches), patches, **coords)] + [f.longest(duration, **coords)]

    first = f.item(1 + offset, 9 + offset, source, .125, 1.)
    first[10] = f.member(packed(141), "value_i64", 141)
    second = f.item(2 + offset, 10 + offset, source, .75, 1. + elapsed/128)
    return [
        rpc(effects.PLAY, 9, 100, 10, 1.),
        manager(100, 11, .125, first),
        rpc(effects.PLAY, 10, 225, 14, 1.),
        rpc(effects.STOP, 9, 225, 15, 1.125),
        manager(225, 16, .75, {h: second[h] for h in (3, 4, 8, 9)}),
        rpc(effects.STOP, 10, 975, 17, 1.75 + elapsed/128),
        manager(975, 18, 0., {}),
    ]


class PopulationTests(support.TempDirTestCase):
    def refresh(self, groups, release="13.11", *, source=GUIDE.causers[0]):
        roster = effects.roster(f.PREFIX + release)
        roster.declared.update(f.declarations())
        roster.actors = Actors([*effects.fx.actors(), f.actor(130, source, 9)])
        root = self.tmp()
        support.write_rows(root / "fields.parquet", [r for group in groups for r in group],
                           FIELD_SCHEMA, row_group_size=7)
        return stream.main_stream(root, roster)

    def test_refresh_requires_two_independent_closed_effects_and_a_live_source(self):
        pop = self.refresh(refresh_rows())
        self.assertEqual([w["status"] for w in pop.writes], ["decoded"] * 6)
        first, second = pop.entries
        self.assertEqual(first["end"]["parent_row_ordinal"], second["first_parent_ordinal"])
        self.assertEqual(second["end"]["time_ms"], 975)
        self.assertEqual(second["values"]["CausingActor"], 130)
        self.assertEqual(second["inherited"], dict.fromkeys(
            ("SourceID", "bLocalEffect", "bTransient", "BlindConfig", "CausingActor"), first["first_parent_ordinal"]))
        self.assertEqual(set(pop.writes[2]["delta"]["writes"][0]),
                         {"BlindId", "EffectID", "InitialDuration", "StartNetMovementTime"})

        for release in ("13.10", "china-13.11"):
            self.assert_rejected_refresh(self.refresh(refresh_rows(), release))
        self.assert_rejected_refresh(self.refresh(refresh_rows(), source=f.BODY))
        self.assert_rejected_refresh(self.refresh(refresh_rows(source=0)))
        for elapsed in (0, 14, 16):
            self.assert_rejected_refresh(self.refresh(refresh_rows(elapsed=elapsed)))

    def assert_rejected_refresh(self, pop):
        self.assertEqual([w["status"] for w in pop.writes if w["kind"] == "array"][1], "blind_partial_new")
        self.assertEqual(len(pop.entries), 1)
        self.assertIsNotNone(pop.entries[0]["invalidated_at"])

    def test_refresh_rejects_missing_or_duplicate_calls_bad_clocks_and_missing_duration(self):
        for i in (0, 2, 3, 5):
            for copies in (0, 2):
                with self.subTest(group=i, copies=copies):
                    rows = refresh_rows()
                    rows[i] *= copies
                    self.assert_rejected_refresh(self.refresh(rows))
            rows = refresh_rows()
            name = "StartMovementTime" if i in (0, 2) else "StopMovementTime"
            effects.change(list(enumerate(rows[i])), name, value_f64=1.5, raw_bits=struct.pack("<f", 1.5))
            self.assert_rejected_refresh(self.refresh(rows))
        for i in (1, 4, 6):
            rows = refresh_rows()
            rows[i].pop()
            self.assert_rejected_refresh(self.refresh(rows))
        self.assert_rejected_refresh(self.refresh(refresh_rows()[:-1]))

    def test_refresh_cannot_cross_effect_managers_or_share_a_command_packet(self):
        rows = refresh_rows()
        for i in (2, 5):
            for row in rows[i]:
                row["object_net_guid"] = 32
        self.assert_rejected_refresh(self.refresh(rows))
        rows = refresh_rows()
        for row in rows[2]:
            row["packet_id"] = 15
        self.assert_rejected_refresh(self.refresh(rows))
        rows = refresh_rows()
        rows[2], rows[3] = rows[3], rows[2]
        self.assert_rejected_refresh(self.refresh(rows))
        rows = refresh_rows()
        rows[4][-1].update(value_f64=1., raw_bits=struct.pack("<f", 1.))
        self.assert_rejected_refresh(self.refresh(rows))

    def test_only_corroborated_refresh_survives_an_unrelated_refusal(self):
        rows = refresh_rows()
        more = refresh_rows(offset=20)
        more[3].clear()
        for group in more:
            for row in group:
                row["time_ms"] += 1000
                row["packet_id"] += 20
        pop = self.refresh(rows + more)
        self.assertEqual([w["status"] for w in pop.writes if w["kind"] == "array"],
                         ["decoded"] * 4 + ["blind_partial_new", "decoded"])
        self.assertEqual([entry["values"]["EffectID"] for entry in pop.entries], [9, 10, 29])
        self.assertEqual([entry["invalidated_at"] is None for entry in pop.entries], [True, True, False])

    def play(self, rows, *, scope=None, build=f.MODERN):
        declared = Declarations(f.declarations(), {f.GROUP: 15 if scope is not None else None})
        return stream.read(rows, build, {scope: declared}, {scope: {208: ("BlindManagerComponent", 200)}},
                           {scope: Actors([f.actor()])})

    def test_fourth_append_retains_the_three_preceding_blinds(self):
        rows = f.delta(3, [(i, f.item(i, 80 + i)) for i in range(3)])
        rows += f.delta(4, [(3, f.item(3, 83))], index=70, t=90, packet=5)
        accepted = self.play(rows, build=f.PREFIX + "13.11")
        self.assertEqual([w["status"] for w in accepted.writes], ["decoded", "decoded"])
        self.assertEqual(len(accepted.entries), 4)
        self.assertEqual(list(accepted.writes[-1]["delta"]["writes"]), [3])
        refused = self.play(rows, build=f.PREFIX + "china-13.11")
        self.assertEqual([w["status"] for w in refused.writes], ["decoded", "blind_profile_capacity"])
        self.assertEqual([e["invalidated_at"] for e in refused.entries], [70] * 3)

    def test_missing_time_ms_closes_the_input(self):
        out = self.tmp()
        schema = FIELD_SCHEMA.remove(FIELD_SCHEMA.get_field_index("time_ms"))
        support.write_rows(out / "fields.parquet", [row for _, row in f.delta()], schema)
        roster = SimpleNamespace(build=f.MODERN, declared=f.declarations(),
                                 registry={208: ("BlindManagerComponent", 200)},
                                 actors=Actors([f.actor()]))
        with self.assert_parquet_error(KeyError, "time_ms"):
            stream.main_stream(out, roster)

    def test_unmeasured_shape_keeps_the_parent_and_breaks_the_state_chain(self):
        for size, extra, why in [(0, True, "extra_zero"), (1, False, "missing_zero"),
                                 (3, False, "missing_zero"), (4, True, "capacity")]:
            with self.subTest(size=size, extra=extra):
                rows = f.delta() + f.delta(size, [], extra=extra, index=70) + f.delta(1, [], extra=True, index=80)
                pop = self.play(rows)
                accepted, refused, later = pop.writes
                self.assertEqual((accepted["status"], accepted["array_shape"]), ("decoded", "measured"))
                self.assertEqual(refused["status"], "blind_profile_" + why)
                self.assertEqual(refused["array_shape"], refused["status"])
                self.assertEqual(refused["windows"][0]["physical_row_ordinal"], 70)
                self.assertEqual(refused["delta"], dict(size=size, writes={}, extra_zero=extra))
                self.assertNotIn("state", refused)
                self.assertEqual(pop.entries[0]["invalidated_at"], 70)
                self.assertEqual(later["status"], "blind_incomplete")

    def test_unknown_config_refuses_attribution_after_a_valid_shape(self):
        registry = {759: ("Unknown_C", 761), 761: ("/Game/Unknown", None)}
        pop = stream._configured(self.play(f.delta()), {None: registry})
        self.assertEqual(pop.writes[0]["array_shape"], "measured")
        self.assertEqual(pop.entries[0]["status"], "blind_asset")
        self.assertIsNone(pop.entries[0]["config_path"])

    def test_duration_with_unchanged_overlap_and_explicit_clear(self):
        rows = f.delta() + [(61, f.longest(1.75))]
        rows += f.delta(2, [(1, f.item(3, 96, 430, 1.25, 5.25))], index=80, t=1080, packet=90)
        rows += f.delta(0, [], index=95, t=1810, packet=112) + [(96, f.longest(0., t=1810, packet=112))]
        groups = self.play(rows)
        self.assertEqual([w["kind"] for w in groups.writes], ["array", "longest", "array", "array", "longest"])
        self.assertEqual(set(w["status"] for w in groups.writes), {"decoded"})
        self.assertEqual([(w["first_row_ordinal"], w["last_row_ordinal"])
                          for w in groups.writes], [(51, 60), (61, 61), (71, 80), (95, 95), (96, 96)])
        self.assertEqual(len(groups.entries), 2)
        first, second, third = [w["duration"] for w in groups.writes if w["kind"] == "array"]
        self.assertTrue(first["adjacent"])
        self.assertTrue(first["max_equal"])
        self.assertTrue(first["expiry_equal"])
        self.assertEqual(second, {"adjacent": False, "row_ordinal": 61, "value": 1.75,
                                  "max_equal": True, "expiry_equal": False})
        self.assertEqual(third["value"], 0.)
        self.assertTrue(third["adjacent"])
        self.assertEqual(sum(len(w["windows"]) for w in groups.writes), len(rows))

    def test_corrupt_delta_breaks_the_chain_and_keeps_physical_evidence(self):
        rows = f.delta() + [(61, f.longest(1.75))]
        bad = f.delta(2, [(1, f.item(number=2, effect=96))], index=80)
        bad[1][1]["value_i64"] = 0
        rows += bad + f.delta(1, [], extra=True, index=83)
        pop = self.play(rows)
        self.assertEqual([w["status"] for w in pop.writes], ["decoded", "decoded",
                                                            "blind_child_value", "blind_incomplete"])
        self.assertEqual(pop.entries[0]["invalidated_at"], 80)
        self.assertEqual(pop.writes[2]["windows"][1]["physical_row_ordinal"], 72)
        self.assertEqual(len(pop.writes[2]["windows"]), 10)

    def test_orphan_child_and_missing_declaration(self):
        rows = f.delta()
        pop = self.play(rows[:-1] + [(60, f.longest(1.75))])
        self.assertEqual(len(pop.writes), 2)
        self.assertNotEqual(pop.writes[0]["status"], "decoded")
        self.assertEqual(pop.writes[1]["status"], "decoded")
        self.assertEqual(pop.entries, [])
        invalid = stream.read(rows, f.MODERN, {}, {}, {})
        self.assertEqual(invalid.writes[0]["status"], "blind_scope")

    def test_gaps_and_end_of_stream_flush_orphans(self):
        rows = f.delta()
        writes = self.play(rows[:2] + rows[3:-1]).writes
        self.assertEqual([len(w["windows"]) for w in writes], [2, 6])
        self.assertEqual([w["status"] for w in writes], ["blind_declaration", "blind_declaration"])

    def test_rejected_parent_invalidates_the_retained_duration(self):
        bad = f.delta(index=75)
        bad[-1][1]["compatible_checksum"] = 0
        rows = f.delta() + [(61, f.longest(1.75))] + bad + f.delta(0, [], index=80)
        result = self.play(rows)
        self.assertEqual(result.writes[2]["status"], "blind_declaration")
        self.assertIsNone(result.writes[-1]["duration"]["value"])

    def test_compare_only_the_prior_duration_for_this_actor(self):
        missing = self.play(f.delta()).writes[0]["duration"]
        self.assertIsNone(missing["value"])
        self.assertIsNone(missing["max_equal"])
        for key, value in (("time_ms", 100), ("packet_id", 55)):
            rows = f.delta() + [(61, f.longest(1.75) | {key: value})]
            self.assertIsNone(self.play(rows).writes[0]["duration"]["value"])
            self.assertFalse(self.play(rows).writes[0]["duration"]["adjacent"])
            before = [(40, f.longest(1.75) | {key: value})] + f.delta()
            self.assertIsNone(self.play(before).writes[1]["duration"]["value"])
        self.assertIsNone(self.play(f.delta() + [(63, f.longest(1.75))]).writes[0]["duration"]["value"])
        rows = f.delta() + [(61, f.longest(1.75))]
        rows += [(64, f.longest(1.75) | {"value_f64": 4.})] + f.delta(0, [], index=66)
        pop = self.play(rows)
        self.assertIsNone(pop.writes[-1]["duration"]["value"])
        self.assertNotEqual(pop.writes[-2]["status"], "decoded")

    def test_checkpoint_boundary_does_not_merge_adjacent_physical_rows(self):
        first = f.delta(index=70)[0][1] | {"checkpoint_index": 0, "checkpoint_id": "same"}
        rows = [(60, first)]
        rows += [(i, row | {"checkpoint_index": 1, "checkpoint_id": "same"})
                 for i, row in f.delta(index=70)]
        both = {k: Declarations(f.declarations(), {f.GROUP: 15}) for k in (0, 1)}
        reg = {k: {208: ("BlindManagerComponent", 200)} for k in both}
        actors = {k: Actors([f.actor()]) for k in both}
        result = stream.read(rows, f.MODERN, both, reg, actors)
        self.assertEqual([(w["checkpoint_index"], w["status"]) for w in result.writes],
                         [(0, "blind_declaration"), (1, "decoded")])
        self.assertEqual([(w["first_row_ordinal"], w["last_row_ordinal"]) for w in result.writes],
                         [(60, 60), (61, 70)])
        self.assertEqual([len(w["windows"]) for w in result.writes], [1, 10])
        self.assertEqual([(e["checkpoint_index"], e["first_parent_ordinal"]) for e in result.entries],
                         [(1, 70)])
        self.assertEqual(sum(len(w["windows"]) for w in result.writes), len(rows))

    def test_same_blind_in_independent_snapshots(self):
        rows = [(i, row | {"checkpoint_index": j, "checkpoint_id": "same"})
                for j in range(2) for i, row in f.delta(index=60 + 10 * j)]
        both = {k: Declarations(f.declarations(), {f.GROUP: 15}) for k in (0, 1)}
        reg = {k: {208: ("BlindManagerComponent", 200)} for k in both}
        actors = {k: Actors([f.actor()]) for k in both}
        result = stream.read(rows, f.MODERN, both, reg, actors)
        self.assertEqual([(r["checkpoint_index"], r["entry_index"]) for r in result.entries], [(0, 0), (1, 0)])
        self.assertEqual([r["first_parent_ordinal"] for r in result.entries], [60, 70])
        self.assertEqual(len(stream.read(rows, f.MODERN, both, reg, {0: actors[0]}).entries), 1)
