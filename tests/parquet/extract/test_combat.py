"""Mutually unique alarms, full-call failures, and comparison evidence."""
from __future__ import annotations

import json
from pathlib import Path
import tempfile
import unittest

from tests.support.combat import GROUPS, REGISTRY, alarm, combat_export, damage
from tests.support.evidence import actor, delta, export, field, packed, ref
from tests.support.isolated import typed
from tests.support.match import CACHE, GAME, PAWN, STATE, basic_export, declarations, observed
from vrfkit_tools.extract import write_view
from vrfkit_tools.extract.combat import Combat
from vrfkit_tools.extract.combat_evidence import build
from vrfkit_tools.parquet import Export, life_stream
from vrfkit_tools.parquet.combat_reports import GROUP, History, Patch, Write, apply
from vrfkit_tools.parquet.roster import OWNER, Roster


class CombatTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.folder = Path(directory.name).resolve()
        self.root = self.folder / "input"

    def test_only_a_decoded_return_for_the_dealer_clears_the_prior_death(self):
        from tests.support import lives
        from tests.support.armor import LIGHT

        components = ((26, "Damageable", 8), (200, "ShieldDamageSection", 8),
                      (202, "AttachedDamageSection", 30), (204, "HealthDamageSection", 8))
        registry = REGISTRY + [dict(net_guid=n, path=label, outer_net_guid=a) for n, label, a in components]
        first = damage(350, 351, Character=8, ChangedComponent=204, EventInstigatorPawn=14,
                       DamagerPlayerState=12, KillCreditPlayerState=12, DamageCauser=14)
        for row in first:
            row.update(actor_net_guid=8, channel_index=4, object_net_guid=26)
        events = [observed("characterDeath", 345, 14, 8), observed("characterDeath", 495, 8, 14)]
        people = [actor(12, STATE), actor(14, PAWN), actor(30, LIGHT)]
        invalid = lives.reset()
        invalid[0]["compatible_checksum"] = 1
        for name, (rows, extra), earlier in (
            ("base", lives.down_call(point=False), True),
            ("point", lives.down_call(point=True), True),
            ("other", (lives.revive(target=12), {}), True),
            ("invalid", (invalid, {}), True),
            ("reset", (lives.reset(), {}), False),
            ("resurrection", (lives.revive(), {}), False),
        ):
            with self.subTest(transition=name):
                groups = {**GROUPS, **lives.GROUPS, **extra}
                cache = GAME + CACHE
                groups[cache] = {**GROUPS[cache], **lives.GROUPS[cache], **extra.get(cache, {})}
                path = combat_export(self.root, calls=[*first, *rows, *damage()], events=events, actors=people,
                                     registry=registry, groups=groups)
                source = Export.open(path)
                call, = life_stream.observed(source, Roster.read(source).scan(source))
                self.assertEqual(call["status"] == "decoded", name != "invalid", call["status"])
                if name in ("base", "point"):
                    self.assertIsNone(call["recovers_instantly"])
                    self.assertEqual(call["target"]["player_state_net_guid"], 6)
                prior, later = build(path).deaths
                self.assertEqual((prior.victim, prior.round_number), (later.dealer, later.round_number))
                self.assertLess(prior.hit_row, call["first_row_ordinal"])
                self.assertLess(call["last_row_ordinal"], later.hit_row)
                self.assertIs(later.dealer_died_earlier, earlier)

    def test_real_call_and_review_contract(self):
        source = combat_export(self.root)
        typed("combat_evidence", source=source, probe="""
history = bridge.build(root, with_effects=False)
(death, alarm), = history.confirmed_alarms()
assert alarm.time_ms == death.time_ms and alarm.packet_id < death.packet_id
assert alarm.last_row < death.hit_row < death.character_row < death.last_hit_row < death.kill_parent
assert death.verified_owner == 6 and death.fatal_health and not death.checks
assert death.strict == death.victim_join == "matched"
assert alarm.caller == alarm.caller_body.pawn == death.pawn
assert alarm.caller_body.player == death.victim == 12
assert max(alarm.caller_body.spawn_row, alarm.caller_body.state_row) <= alarm.first_row
assert alarm.sightings == ((8, (250.0, -120.0, 30.0)),)
target, = alarm.target_bodies
assert target.pawn == 8 and target.player == 6
assert (alarm.target_rows[0][0], alarm.target_rows[0][1]) == (alarm.first_row, alarm.first_row + 1)
assert len(set([alarm, alarm, alarm])) == 1
assert history.coverage == "observed"
assert not list(history.conflicts())
""")
        out = self.folder / "combat"
        result = write_view(source, view="combat", out=out)
        self.assertEqual(result.problems, ())
        self.assertEqual(len(list(out.glob("*.ndjson"))), 8)
        self.assertEqual(result.counts["unique_event_matches"], 1)
        self.assertEqual(result.counts["balanced_life"], 1)
        self.assertEqual(result.counts["damage_only"], 2)
        death = json.loads((out / "deaths.ndjson").read_bytes())
        self.assertEqual(death["opposition_evidence"], "opposed")
        self.assertEqual(death["death_events"][0]["lag_ms"], 5)
        self.assertTrue(death["kill_data"][0]["amount_agrees"])

    def test_only_the_typed_join_projects_damage_witnesses(self):
        source = Export.open(combat_export(self.root))
        full = Combat(Roster.read(source), check_round=True).read(source)
        projected = Combat(Roster.read(source), check_round=True, window_names={"Character"}).read(source)
        self.assertEqual(projected.counts, full.counts)
        hit, = full.hits
        other, = projected.hits
        self.assertGreater(len(hit["windows"]), 1)
        expected = [r for r in hit["windows"] if r["name"] == "Character"]
        self.assertEqual(len(expected), 1)
        self.assertEqual(other, dict(hit, windows=expected))

    def test_unmatched_duplicate_missing_and_late(self):
        for calls, sightings in ((alarm() * 2 + damage(), 2), (alarm(502) + damage(), 1),
                                 (alarm() + damage() * 2, 1), (alarm(ms=499) + damage(), 1),
                                 (damage() + alarm(), 1), (alarm() + damage(DamageType=0), 1),
                                 (alarm() + damage(bDamageKilledTarget=False), 1)):
            history = build(combat_export(self.root, calls=calls))
            self.assertEqual(len(history.sightings), sightings)
            self.assertEqual(list(history.confirmed_alarms()), [])
        history = build(combat_export(self.root, calls=alarm(visible=False) + damage(), events=[]))
        (death, call), = history.confirmed_alarms()
        self.assertIsNone(call.sightings)
        self.assertIsNone(call.target_bodies)
        self.assertIsNone(death.verified_owner)
        self.assertIn("native", death.checks)

    def test_optional_alarm_parent_must_match_the_declared_children(self):
        signal = alarm()
        declared = GROUPS[GAME + ":SoundTheAlarm"]
        members = [dict(handle=h, name=declared[h][0], value=v)
                   for h, v in ((1, 8), (2, [250, -120, 30]))]
        text = json.dumps(dict(capacity=1, edits=[dict(index=0, members=members)]))
        signal[2]["value_str"] = text
        history = build(combat_export(self.root, calls=signal + damage()))
        self.assertEqual(len(list(history.confirmed_alarms())), 1)
        for wrong in (text.replace("250", "249"), text.replace("SpottedCharacter", "Unknown"), "{}"):
            signal[2]["value_str"] = wrong
            history = build(combat_export(self.root, calls=signal + damage()))
            self.assertEqual(history.counts["invalid_signals"], 1)
            self.assertFalse(list(history.confirmed_alarms()))

    def test_corrupt_alarm_and_life_child(self):
        signal = alarm()
        signal[0]["value_i64"] = 6
        calls = damage()
        calls[11]["value_f64"] = 1.0
        source = combat_export(self.root, calls=signal + calls)
        typed("combat_evidence", source=source, probe="""
history = bridge.build(root, with_effects=False)
assert history.counts["invalid_signals"] == 1 and history.counts["invalid_damage"] == 1
assert history.coverage == "partial" and not history.deaths and not history.sightings
assert list(history.confirmed_alarms()) == []
""")

    def test_ambiguous_event_independent_of_alarm(self):
        event = observed("characterDeath", 499, 8, 14)
        history = build(combat_export(self.root, events=[event, event]))
        (death, _), = history.confirmed_alarms()
        self.assertIn("native", death.checks)
        self.assertIsNone(death.event_row)
        history = build(combat_export(self.root, calls=alarm() + damage(KillCreditPlayerState=0)))
        self.assertIn("credit", history.deaths[0].checks)
        self.assertIsNone(history.deaths[0].verified_owner)

    def test_sensitive_identity_retained_only_for_lookup(self):
        # Synthetic alphabet produced at run time. Only ordinals may leave the reader.
        token = "-".join(["a" * n for n in (8, 4, 4, 4, 12)])
        text = token.encode("ascii")
        uid = b"\xf8\x05\0\0\0Riot\0%\0\0\0" + text + b"\0"
        subject = b"%\0\0\0" + text + b"\0"
        headers = {
            STATE: {11: ("Owner", 1022089157), 20: ("UniqueId", 1496955607), 198: ("SpawnedCharacter", 1413303948)},
            OWNER: {11: ("Owner", 1022089157)},
            GROUP: {2: ("Rounds", 3363157907), 3: ("RoundNum", 1435409732), 4: ("Reports", 385022507),
                    5: ("RoundNumber", 3499351576), 10: ("Interactions", 1722537436),
                    11: ("ParticipantSubject", 1665285997), 18: ("DamageDealt", 2327969556), 19: ("HitsDealt", 2726147293)},
        }
        rows = [field("UniqueId", 290, 6, group=STATE, handle=20, checksum=1496955607, bits=(uid, 408))]
        for path, actor_id in ((STATE, 6), (OWNER, 30)):
            rows.append(field("Owner", 300, actor_id, 4, group=path, handle=11, checksum=1022089157, bits=ref(4)))
        prefix = "Rounds[0].Reports[0]."
        samples = [(3, "Rounds[0].RoundNum", packed("i", 0), 0), (5, prefix + "RoundNumber", packed("i", 0), 0)]
        last = prefix + "Interactions[0]."
        samples.extend([(11, last + "ParticipantSubject", (subject, 328), token),
                        (18, last + "DamageDealt", packed("f", 25.0), 25.0),
                        (19, last + "HitsDealt", packed("i", 1), 1)])
        interactions = delta((0, [(h, bits) for h, _, bits, _ in samples[2:]]))
        reports = delta((0, [(5, samples[1][2]), (10, interactions)]))
        top = delta((0, [(3, samples[0][2]), (4, reports)]))
        samples.append((2, "Rounds", top, None))
        rows.extend(field(label, 310, 30, value, group=GROUP, handle=h, bits=bits, object_net_guid=32,
                          checksum=3363157907 if h == 2 else None) for h, label, bits, value in samples)
        src = basic_export(self.root, fields=rows, actors=[actor(30, OWNER)], groups=headers)
        dest = self.folder / "results"
        result = write_view(src, view="combat", out=dest)
        self.assertEqual(result.problems, ())
        self.assertEqual(result.counts["identified_interactions"], 1)
        for path in dest.iterdir():
            self.assertNotIn(text, path.read_bytes())
            self.assertNotIn(text.hex().encode(), path.read_bytes())
        report = json.loads((dest / "reports.ndjson").read_bytes())
        self.assertEqual(report["views"][0]["interactions"][0]["dealt"]["basis"], "first")

    def test_sparse_report_reset(self):
        old = {0: {11: Write(1, {"player_state_net_guid": 6}), 19: Write(2, 1)}, 1: {19: Write(5, 7)}}
        for player, same in ((6, True), (8, False)):
            state, _ = apply(old, Patch(1, {0: {11: Write(3, {"player_state_net_guid": player})}}))
            self.assertNotIn(1, state)
            self.assertEqual(19 in state[0], same)
        self.assertEqual(len(old), 2)
        self.assertFalse(build(export(self.root)).deaths)
