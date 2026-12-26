"""Independent clocks, competing flashes and repeated Nox trap hits."""
from __future__ import annotations

import unittest

import support  # noqa: F401  (puts tools/ on sys.path)
from blind_casts import Statistics, associate

TABLE = "/Game/Characters/Global/StringTables/Characters_Global_Strings.Characters_Global_Strings"


def write(index=1, value=1.5, previous=None, target=88, **changes):
    return dict(target_index=0, player_state_net_guid=target, ambiguous=False, value_row_ordinal=100 * index + 4,
                value=value, previous_value=previous, difference=value - previous if previous is not None else None,
                previous_value_row_ordinal=None if previous is None else 4, previous_target_index=None) | changes


def change(i=1, ms=1100, *, targets=None, **changes):
    return dict(time_ms=ms, packet_id=i * 12, first_row_ordinal=i * 100, parent_row_ordinal=i * 100 + 5,
                cast_index=4, source_character_net_guid=10, source_player_state_net_guid=20, round=3, slot=5,
                statistic=0, string_table=TABLE, localized_stat="EnemiesBlinded", effect_index=1, ambiguous=False,
                value=1., time=.9, targets=[write(i)] if targets is None else targets) | changes


def entry(i=0, t=1000, *, actor=40, causer=70, player=88, phase_start=100, **changes):
    body = dict(character_net_guid=10, player_state_net_guid=20)
    target = dict(character_net_guid=actor, player_state_net_guid=player)
    participants = dict(relation="enemy", caster={"body": body},
                        target={"body": target, "controlled_pawn": None})
    src = dict(body=body, instigator_net_guid=10, causer_net_guid=causer, item_net_guid=92,
               inventory={"slot": 5, "item_net_guid": 92})
    return dict(entry_index=i, time_ms=t, first_parent_ordinal=i*100 + 75, actor_net_guid=actor, packet_id=i*10+9,
                values={"CausingActor": causer, "InitialDuration": 1.4}, source=src, participants=participants,
                checkpoint_index=None, invalidated_at=None, phase={"time_ms": phase_start, "round": 3}) | changes


def run(entries, changes, valid=True):
    return associate(entries, Statistics(changes), valid=valid)


class StatisticsTests(unittest.TestCase):
    def test_first_observation_and_new_target_amount(self):
        a = write(2, 2.1, 1.5)
        changes = [change(), change(2, targets=[a]), change(3, targets=[write(3, 2.1, 2.1)]),
                   change(4, localized_stat="HealingDone", statistic=9)]
        stats = Statistics(changes)
        self.assertEqual(len(stats.changes), 3)
        self.assertEqual([q["status"] for q in stats.changes], ["decoded"] * 3)
        self.assertEqual(len(stats.writes), 2)
        first, second = stats.writes
        self.assertEqual(first["amount"], 1.5)
        self.assertAlmostEqual(second["amount"], .6)
        self.assertEqual([w["value_row_ordinal"] for w in stats.writes], [104, 204])
        self.assertEqual(second["change_index"], 1)
        self.assertEqual(stats.changes[1]["targets"][0]["previous_value"], 1.5)

    def test_bad_signature_counts_and_targets_stay_unbound(self):
        for kw in (dict(statistic=17), dict(string_table="other"), dict(value=2.), dict(ambiguous=True),
                   dict(targets=[write(), write()], value=2.), dict(targets=[write(), write()]),
                   dict(targets=[], value=0.), dict(targets=[write(target=89)]),
                   dict(targets=[write(1, 1., 2.)]), dict(targets=[write(1, -1.)]),
                   dict(targets=[write(ambiguous=True)]), dict(targets=[write(value_row_ordinal=99)]),
                   dict(targets=[write(value_row_ordinal=105)]), dict(targets=[write(target=0)])):
            with self.subTest(kw=kw):
                stats = Statistics([change(**kw)])
                self.assertNotEqual(stats.changes[0]["status"], "decoded")
                self.assertEqual(stats.writes, [])
        value = Statistics([change(targets=[write(value_row_ordinal=100)])])
        self.assertEqual(value.changes[0]["status"], "decoded")

    def test_explicit_zero_is_a_statistic_without_duration_evidence(self):
        row = change(targets=[write(value=0.)])
        stats = Statistics([row])
        self.assertEqual(stats.changes[0]["status"], "decoded")
        self.assertEqual(stats.writes[0]["amount"], 0.)
        self.assertIsNone(associate([entry()], stats)[0]["write_index"])

class ComparisonTests(unittest.TestCase):
    def test_both_clock_limits_and_order_are_visible(self):
        for lag in (-50, 0, 2000):
            for elapsed in (.85, .95):
                r = run([entry()], [change(ms=1000+lag, time=elapsed)])[0]
                self.assertEqual((r["basis"], r["write_index"], r["cast_index"]), ("phase", 0, 4))
                self.assertTrue(r["team_agrees"])
                self.assertEqual(r["arrival_ms"], lag)
                self.assertAlmostEqual(r["phase_difference_ms"], elapsed*1000-900)
                self.assertAlmostEqual(r["amount_difference"], .1)
                self.assertEqual((r["earlier_control"], r["later_control"]), (None, None))
        for row in (change(ms=949), change(ms=3001), change(time=.849), change(time=.951)):
            self.assertIsNone(run([entry()], [row])[0]["write_index"])
        ally = change(localized_stat="AlliesBlinded", statistic=17, targets=[write(value=.01)])
        result = run([entry()], [ally])[0]
        self.assertFalse(result["team_agrees"])
        self.assertEqual(result["write_index"], 0)
        for relation in ("ally", "self"):
            e = entry()
            e["participants"]["relation"] = relation
            self.assertTrue(run([e], [ally])[0]["team_agrees"])
        after = change(ms=3100, time=2.9)
        r = run([entry()], [after])[0]
        self.assertIsNone(r["write_index"])
        self.assertEqual(r["later_control"], 0)
        self.assertEqual(run([entry(t=3000)], [change()])[0]["earlier_control"], 0)

    def test_scope_and_actor_provenance(self):
        for kw in (dict(source_character_net_guid=12), dict(source_player_state_net_guid=24),
                   dict(round=2), dict(slot=4), dict(targets=[write(target=90)])):
            self.assertIsNone(run([entry()], [change(**kw)])[0]["write_index"])
        for kw in (dict(source=None), dict(phase=None), dict(participants=None), dict(invalidated_at=82),
                   dict(checkpoint_index=0), dict(actor_net_guid=42, participants=entry()["participants"])):
            self.assertIsNone(run([entry(**kw)], [change()])[0]["write_index"])
        for key in ("target", "caster"):
            e = entry()
            e["participants"][key] = None
            self.assertIsNone(run([e], [change()])[0]["write_index"])
        for key in ("instigator_net_guid", "causer_net_guid", "item_net_guid"):
            e = entry()
            e["source"][key] = 300
            self.assertIsNone(run([e], [change()])[0]["write_index"])
        e = entry()
        e["participants"]["caster"]["body"] = dict(character_net_guid=10, player_state_net_guid=22)
        self.assertIsNone(run([e], [change()])[0]["write_index"])
        e = entry()
        e["participants"]["target"]["controlled_pawn"] = {"pawn_net_guid": 40}
        self.assertIsNone(run([e], [change()])[0]["write_index"])
        self.assertIsNone(run([entry()], [change()], valid=False)[0]["write_index"])

    def test_uniqueness_is_reciprocal_and_controls_use_the_same_test(self):
        first = change()
        second = change(2, ms=1250, cast_index=5, time=.92)
        r = run([entry()], [first, second])[0]
        self.assertEqual(r["phase_writes"], [0, 1])
        self.assertIsNone(r["write_index"])
        hits = [entry(), entry(1, 1020, causer=72)]
        self.assertTrue(all(q["write_index"] is None for q in run(hits, [first, second])))
        result = run(hits, [first, change(3, ms=3060, time=2.91)])
        self.assertTrue(all(v["write_index"] is None and v["later_control"] is None for v in result))
        result = run([entry(), entry(1, 2000, causer=72)], [first, change(2, 2300, time=1.9, cast_index=5)])
        self.assertEqual([r["write_index"] for r in result], [0, 1])
        self.assertEqual(result[0]["nearby_writes"], [0, 1])

    def test_repeated_source_uses_a_unique_independent_cast_and_new_amount(self):
        pair = [entry(), entry(1, 21000)]
        late = change(2, ms=21600, targets=[write(2, 3.1, 1.5)])
        hit = run(pair, [change(), late])[1]
        self.assertEqual((hit["basis"], hit["anchor_entries"]), ("same_causer", [0]))
        self.assertEqual(hit["write_index"], 1)
        self.assertAlmostEqual(hit["amount_difference"], .2)
        self.assertEqual(hit["phase_writes"], [])
        self.assertIsNone(run(pair, [late])[1]["write_index"])
        self.assertIsNone(run([entry(), entry(1, 21000, causer=72)], [change(), late])[1]["write_index"])
        self.assertIsNone(run(pair, [change(), dict(late, cast_index=5)])[1]["write_index"])
        self.assertIsNone(run(pair, [change(), dict(late, time_ms=23001)])[1]["write_index"])
        more = [*pair, entry(2, 21100)]
        self.assertTrue(all(r["write_index"] is None for r in run(more, [change(), late])[1:]))
        other = change(3, ms=21700, targets=[write(3, 3.3, 3.1)])
        self.assertIsNone(run(pair, [change(), late, other])[1]["write_index"])
        conflict = run(pair, [change(), dict(late, time=20.9, cast_index=5)])
        self.assertTrue(all(r["write_index"] is None for r in conflict))
