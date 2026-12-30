"""Objective call attribution and timing bounds on ultimate activity."""
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from tests.support.evidence import actor, field, ref
from tests.support.match import PAWN, basic_export, observed, pair, points
from tests.support.spike import GROUPS, POSITION, rpc
from vrfkit_tools.extract.ultimate_evidence import build

BOT = "/Game/Characters/AggroBot/S0/Ability_Q/Pawn_Aggrobot_SeekerNade.Pawn_Aggrobot_SeekerNade_C"


def instigator(pawn=8, when=220, **changes):
    return {**field("Instigator", when, 12, pawn, group=BOT, handle=13, checksum=220456479, bits=ref(pawn)),
            **changes}


def plant(ms=250, pawn=8, **changes):
    return rpc("Planted", ms, POSITION, (pawn, ref(pawn)), **changes)


class ObjectiveTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(TemporaryDirectory())).resolve() / "objective"

    def source(self, rows, events=None, extra=()):
        if events is None:
            events = [observed("spikePlanted", 200)]
        return basic_export(self.root, fields=rows, actors=[actor(12, BOT), *extra], events=events,
                            registry=[dict(net_guid=10, outer_net_guid=2, path="Comp_BombEvents")],
                            groups={**GROUPS, BOT: {13: ("Instigator", 220456479)}})

    def test_direct_and_bot_actions_with_and_without_combat(self):
        for indirect in (False, True):
            guid = 12 if indirect else 8
            fields = [instigator(), *plant(pawn=guid), points(201, 1, 260),
                      *rpc("Defused", 800, (guid, ref(guid))), points(201, 2, 810)]
            source = self.source(fields, [observed("spikePlanted", 200), observed("spikeDefused", 800)])
            for combat in (False, True):
                with self.subTest(indirect=indirect, combat=combat):
                    history = build(source, with_combat=combat)
                    self.assertIs(history.combat_checked, combat)
                    self.assertFalse(history.refused)
                    p, f = history.actions
                    self.assertEqual((p.role, p.event, p.time_ms, p.witness_ms), ("P", 1, 200, 250))
                    self.assertEqual((f.role, f.event, f.time_ms, f.witness_ms), ("F", 2, 800, 800))
                    self.assertEqual((p.first_row + 1, p.last_row + 2), (p.last_row, f.first_row))
                    self.assertEqual(f.first_row, f.last_row)
                    self.assertEqual([(a.player, a.indirect) for a in history.actions], [(6, indirect)] * 2)
                    self.assertEqual([step.actions for step in history.steps], [(p,), (f,)])

    def test_call_and_event_windows_must_be_mutually_unique_before_attribution(self):
        native = observed("spikePlanted", 200)
        for name, fields, events in (
            ("late", plant(251), [native]),
            ("early", plant(250), [observed("spikePlanted", 251)]),
            ("two_calls", [*plant(240), *plant(250)], [native]),
            ("unlinked_rival", [*plant(240), *plant(250, 12)], [native]),
            ("two_native", plant(), [native, observed("spikePlanted", 250)]),
            ("invalid_event", plant(), [dict(native, payload_tag=5)]),
        ):
            with self.subTest(name=name):
                history = build(self.source(fields, events), with_combat=False)
                self.assertFalse(history.actions)
        for kw in (dict(compatible_checksum=1), dict(object_net_guid=14), dict(value_bool=True)):
            with self.subTest(kw=kw):
                history = build(self.source(plant(**kw)), with_combat=False)
                self.assertFalse(history.actions)
                self.assertEqual(len(history.refused), 1)

    def test_bot_only_inherits_a_valid_prior_current_body(self):
        call = plant(pawn=12)
        for name, fields, extra in (
            ("missing", call, []),
            ("later_row", [*call, instigator(when=250)], []),
            ("later_time", [instigator(when=251), *call], []),
            ("later_packet", [instigator(packet_id=251), *call], []),
            ("cleared", [instigator(), instigator(0, 240), *call], []),
            ("corrupt", [instigator(), instigator(when=240, compatible_checksum=1), *call], []),
            ("different_body", [instigator(), pair(6, 14, 230)[0], *call], [actor(14, PAWN)]),
            ("closed", [instigator(), *call], [actor(8, None, 240, "close")]),
        ):
            with self.subTest(name=name):
                history = build(self.source(fields, extra=extra), with_combat=False)
                self.assertFalse(history.actions)

    def test_collisions_are_local_to_the_objective_role(self):
        fields = [*plant(), *rpc("Defused", 250, (8, ref(8))), points(201, 1, 260)]
        events = [observed("spikePlanted", 200), observed("spikeDefused", 200)]
        for extra, roles in (([], ["P", "F"]), ([observed("spikeDefused", 201)], ["P"])):
            with self.subTest(roles=roles):
                history = build(self.source(fields, events + extra), with_combat=False)
                self.assertEqual([a.role for a in history.actions], roles)
                self.assertEqual(history.steps[0].actions, history.actions)


class ActivityTests(unittest.TestCase):
    def read(self, flags, timestamps):
        root = Path(self.enterContext(TemporaryDirectory())).resolve() / "activity"
        rows = [points(200, value, stamp) for stamp, value in flags]
        rows.extend(points(h, n, stamp) for n, stamp in enumerate(timestamps, 1) for h in (201, 202))
        rows.sort(key=lambda row: row["time_ms"])
        return build(basic_export(root, fields=rows), with_combat=False)

    def test_conflict_ends_association_immediately_even_after_a_new_start(self):
        flags = [(100, True), (200, False), (200, True)]
        for restart in (False, True):
            with self.subTest(restart=restart):
                history = self.read(flags + ([(300, True)] if restart else []), (199, 200, 60000))
                interrupted = history.spans[0]
                self.assertTrue(interrupted["interrupted"])
                self.assertIsNone(interrupted["end_ms"])
                self.assertEqual(interrupted["association_through_ms"], 199)
                self.assertEqual(history.steps[0].span_starts, (interrupted["start_row_ordinal"],))
                self.assertEqual(history.steps[1].span_starts, ())
                final = (history.spans[1]["start_row_ordinal"],) if restart else ()
                self.assertEqual(history.steps[-1].span_starts, final)

    def test_clean_close_retains_50_ms_grace_and_open_span_stays_active(self):
        history = self.read([(100, True), (200, False), (400, True)], (250, 251, 349, 350, 60000))
        first, second = history.spans
        self.assertEqual((first["end_ms"], first["interrupted"]), (200, False))
        self.assertIsNone(second["association_through_ms"])
        self.assertFalse(second["interrupted"])
        start, resumed = first["start_row_ordinal"], second["start_row_ordinal"]
        self.assertEqual([s.span_starts for s in history.steps], [(start,), (), (), (resumed,), (resumed,)])
