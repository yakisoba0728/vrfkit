"""Active windows use the receiver lifetime and independent physical confirmations."""
from __future__ import annotations

import struct
import unittest
from types import SimpleNamespace

import support  # noqa: F401
import extract_effect_phases as phases
from movement_evidence import Actors
from wire_bits import InputError
from wire_fixtures import field_row


BUILD = "++Ares-Core+release-13.11"
PC = "/Game/Characters/Sprinter/Sprinter_PC.Sprinter_PC_C"
DECLARED = {
    phases.SCREEN: {11: ("Owner", 1022089157), 22: ("WallActivated", 1405358241)},
    phases.ACTIVATABLE: {2: ("IsActivated", 1939830999)},
    phases.MACHINE: {2: ("CurrentState", 4056670932)},
    phases.BOT: {61: ("IsBurrowed", 2671071791), 62: ("IsArmed", 3166326863)},
    phases.TRAILS: {2: ("Trails", 452421793), 3: ("Trails", 2532514693)},
    phases.BIND: {2: ("TrailManager", 1902105441)},
    phases.USER: {2: ("ProxyManager", 570240597)},
    phases.CONCUSSABLE: {4: ("ConcussLevel", 1438182650)},
    phases.resources.FUEL: phases.resources.FUEL_FIELDS,
}
REGISTRY = {6: ("ActivatableActorComponent", 2), 8: (phases.STATE_MACHINE, 4),
            10: (phases.PRIMARY_STATES[True], 4), 12: (phases.PRIMARY_STATES[False], 4),
            14: ("EquippableStateMachine_PickUpOnCooldown", 4),
            16: ("Comp_AbilityFuelSystem", 2), 18: ("Comp_Actor_Concussable", 2),
            20: ("State_ActorTrailTargeting_BountyHunter", 4), 22: ("Comp_ForceProxyManagerUser", 2)}


def opened(actor, path, *, packet=1, time=10, event="open"):
    return dict(actor_net_guid=actor, channel_index=actor, class_path=path, packet_id=packet,
                time_ms=time, event=event)


def row(g, h, raw, actor=2, component=None, *, time=100, packet=10, **kwargs):
    name, checksum = DECLARED[g][h]
    if isinstance(raw, bool):
        width, raw = 1, bytes([raw])
    else:
        width = len(raw) * 8
    return field_row(group_path=g, handle=h, field_name=name, compatible_checksum=checksum,
                     actor_net_guid=actor, channel_index=actor, object_net_guid=component,
                     time_ms=time, packet_id=packet, raw_bits=raw, bit_count=width) | kwargs


def scan(rows, *, actors=None, registry=REGISTRY, build=BUILD, declared=DECLARED, loops=()):
    if actors is None:
        actors = [opened(2, phases.SCREEN), opened(4, phases.SCREEN_ITEM)]
    r = phases._Reader(SimpleNamespace(actors=Actors(actors), build=build, registry=registry, declared=declared))
    for i, f in enumerate(rows):
        r.observe(i, f)
    transitions = phases._transitions(r, loops)
    spans = phases._spans(transitions, r.refused, r.roster.actors)
    refs = tuple(phases._bind_trails(v, r.trails, r.roster.actors) for v in r.references)
    return phases.History(tuple(r.readings), refs, tuple(r.levitations), tuple(r.trail_windows),
                          tuple(transitions), spans, tuple(loops), tuple(r.refused), None, None)


def screen(on, *, time=100, packet=10):
    return [row(phases.SCREEN, 22, on, time=time, packet=packet),
            row(phases.ACTIVATABLE, 2, on, 2, 6, time=time, packet=packet),
            row(phases.MACHINE, 2, bytes([20 if on else 24]), 4, 8, time=time, packet=packet)]


OWNER = row(phases.SCREEN, 11, b"\x08")


class Screen(unittest.TestCase):
    def test_ordered_pair_primary_confirmation_and_observed_end(self):
        h = scan([OWNER, *screen(True), *screen(False, time=150, packet=11)])
        span, = h.intervals("screen")
        self.assertEqual((span.first.at.row, span.first.component.row, span.first.known_at.row), (1, 2, 3))
        self.assertEqual((span.duration_ms, span.end.at.row, span.censored), (50, 4, None))
        self.assertEqual(list(h.observed(2, 3)), [span])
        self.assertEqual(list(h.observed(2, 4)), [])
        self.assertEqual(list(h.active_at(2, 99)), [])
        self.assertEqual(list(h.active_at(2, 100)), [span])
        self.assertEqual(list(h.active_at(2, 149)), [span])
        self.assertEqual(list(h.active_at(2, 150)), [])
        self.assertEqual(list(h.active_at(4, 100)), [])
        self.assertFalse(span.same_loop)
        self.assertFalse(h.refused)

    def test_secondary_machine_duplicate_and_future_owner_are_independent(self):
        a, b, s = screen(True)
        for rows in ([a, b, OWNER, s], [OWNER, a, b, s, s], [OWNER, a, b, s | {"object_net_guid": 14}],
                     [OWNER, OWNER | {"raw_bits": b"\0"}, a, b, s]):
            h = scan(rows)
            self.assertIsNone(h.transitions[0].primary)
            self.assertIsNone(h.spans[0].end)
            self.assertEqual(list(h.observed(2, 3)), [])

    def test_wrong_order_duplicate_packet_and_clear_do_not_synthesize_off(self):
        a, b, _ = screen(True)
        for rows in ([b, a], [a, b, b], [a, a, b], [a, b | {"packet_id": 11}],
                     [a, b | {"raw_bits": b"\0"}], [a, b | {"object_net_guid": 14}]):
            h = scan(rows)
            self.assertFalse(h.spans)
            self.assertIn("screen_pair", [r.reason for r in h.refused])
        h = scan([a, b, screen(False, time=150, packet=11)[0]])
        self.assertEqual((h.spans[0].end, h.spans[0].censored), (None, "invalidated"))
        self.assertEqual(list(h.active_at(2, 100)), [])
        self.assertIs(h.reading_at(2, None, "WallActivated", 2).value, False)

    def test_submillisecond_order_needs_the_physical_row(self):
        h = scan([*screen(True)[:2], *screen(False, packet=11)[:2]])
        self.assertEqual(h.spans[0].duration_ms, 0)
        self.assertEqual(list(h.observed(2, 1)), list(h.spans))
        self.assertEqual(list(h.active_at(2, 100)), [])

    def test_declaration_width_projection_actor_channel_and_scope_must_agree(self):
        a, b, _ = screen(True)
        for patch in (dict(compatible_checksum=0), dict(handle=23), dict(bit_count=2),
                      dict(group_path=phases.BOT), dict(value_bool=False), dict(channel_index=4),
                      dict(raw_bits=b"\x03"), dict(checkpoint_index=0, checkpoint_id="saved")):
            h = scan([a | patch, b])
            self.assertTrue(h.refused)
            self.assertFalse(h.spans)
        h = scan([a, b], declared=DECLARED | {phases.ACTIVATABLE: {}})
        self.assertFalse(h.spans)


class SparseEvents(unittest.TestCase):
    def test_loop_snapshot_uses_component_tags_and_retains_zero(self):
        tags = phases._loop_parameters
        self.assertEqual(tags({"objects": {"FXC.EffectContext": 8},
                               "floats": {"FXC.Duration": 7.}}), (8, 7.))
        self.assertEqual(tags({"objects": {"FXC.EffectContext": 0},
                               "floats": {"FXC.Duration": 0.}}), (0, 0.))
        self.assertEqual(tags({"objects": None, "floats": None}), (None, None))
        self.assertEqual(tags({"objects": {"FXC.Duration": 8},
                               "floats": {"FXC.EffectContext": 3.},
                               "context_net_guid": 10}), (None, None))

    def test_alarm_reentry_and_close_without_burrowed_false(self):
        on = row(phases.BOT, 61, True)
        off = row(phases.BOT, 61, False, time=120, packet=11)
        trigger = row(phases.BOT, 62, True, time=121, packet=12)
        back = row(phases.BOT, 61, True, time=122, packet=12)
        actors = [opened(2, phases.BOT), opened(2, phases.BOT, packet=16, time=160, event="close")]
        h = scan([on, on, off, trigger, back], actors=actors)
        self.assertEqual(len(h.transitions), 4)
        self.assertEqual([(v.initial, v.duration_ms, v.censored) for v in h.spans],
                         [(True, 20, None), (False, None, "closed")])
        self.assertFalse(scan([on], actors=actors, build="++Ares-Core+release-12.00").spans)

    def test_signed_concussion_is_separate_from_drain_windows(self):
        fuel = phases.resources.FUEL
        amount = row(fuel, 2, struct.pack("<d", 0.), 2, 16)
        draining = row(fuel, 3, True, 2, 16)
        level = row(phases.CONCUSSABLE, 4, struct.pack("<d", -0.125), 2, 18)
        h = scan([amount, draining, level, amount | {"value_f64": 3.},
                  row(fuel, 3, False, 2, 16, time=120, packet=12)], actors=[opened(2, PC)])
        self.assertEqual(h.fuel_at(2, 16, 0), (h.readings[0], None))
        self.assertEqual(h.fuel_at(2, 16, 1), (h.readings[0], h.readings[1]))
        self.assertEqual(h.fuel_at(2, 16, 3), (None, h.readings[1]))
        self.assertEqual(h.fuel_at(2, 18, 3), (None, None))
        self.assertEqual(h.fuel_at(4, 16, 3), (None, None))
        self.assertEqual(h.reading_at(2, 18, "ConcussLevel", 3), h.readings[2])
        self.assertIs(h.fuel_at(2, 16, 4).draining.value, False)
        self.assertEqual(h.readings[2].value, -0.125)
        self.assertEqual([(s.role, s.duration_ms) for s in h.spans], [("draining", 20)])

    def test_invalid_drain_does_not_erase_amount_and_new_writes_recover(self):
        fuel = phases.resources.FUEL
        amount = row(fuel, 2, struct.pack("<d", 7.), 2, 16)
        flag = row(fuel, 3, True, 2, 16)
        h = scan([amount, flag, flag | {"bit_count": 2}, flag], actors=[opened(2, PC)])
        self.assertEqual(h.fuel_at(2, 16, 2), (h.readings[0], None))
        self.assertEqual(h.fuel_at(2, 16, 3), (h.readings[0], h.readings[2]))

    def test_trails_keep_sparse_indices_positive_no_edit_and_clear(self):
        actors = [opened(2, phases.GAME[0]), opened(4, phases.TRAIL_PATH)]
        def edit(raw):
            return row(phases.TRAILS, 2, bytes(raw), 2, 6)

        sparse = [4, 4, 8, 16, 8, 0, 0]
        h = scan([edit(sparse), edit([4, 0, 0]), edit([0, 0]), edit([0, 0, 0]), edit([4, 0, 2]),
                  edit(sparse + [0]), edit([4, 4, 0, 0]), edit([4, 4, 8, 16, 10, 0, 0])], actors=actors)
        a, b, c = h.trail_windows
        self.assertEqual((a.size, a.writes[0].index, a.writes[0].path.actor), (2, 1, 4))
        self.assertEqual((b.size, c.size, b.writes, c.writes), (2, 0, (), ()))
        self.assertEqual(len(h.refused), 5)

    def test_trail_manager_binds_to_the_same_component_and_prior_write(self):
        actors = [opened(2, phases.GAME[0]), opened(4, phases.TRACK)]
        target = row(phases.BIND, 2, b"\x0c", 4, 20)
        write = row(phases.TRAILS, 2, b"\0\0", 2, 6)
        h = scan([target, write, target, target | {"raw_bits": b"\x10"}], actors=actors)
        self.assertEqual([v.status for v in h.references], ["later", "prior", "unknown"])
        self.assertEqual(h.references[0].trail_write, h.trail_windows[0].at)

    def test_proxy_manager_validates_live_class_build_and_component_outer(self):
        manager = phases.levitation.MANAGER
        actors = [opened(2, phases.levitation.ABILITY), opened(4, manager), opened(8, PC),
                  opened(10, manager, time=101, packet=11)]
        fields = [row(phases.USER, 2, bytes([2 * i]), 2, 22) for i in (4, 8, 10, 0, 2, 22, 7)]
        h = scan(fields, actors=actors)
        self.assertEqual([r.status for r in h.references], ["live", "unknown", "later", "null"])
        self.assertEqual(len(h.refused), 3)
        self.assertFalse(scan(fields, actors=actors, build="++Ares-Core+release-13.08").references)
        self.assertFalse(scan(fields, actors=actors, registry={22: ("Comp_ForceProxyManagerUser", 4)}).references)


def update(index, *, definition=13, causer=4, base=None, delete=False, invalid=False):
    change = dict(replication_id=3, definition_net_guid=definition, definition_path=None,
                  start_server_world_time=index / 4, duration=1.5, period=0., stack_count=1,
                  context=dict(source_net_guid=6, causer_net_guid=causer, associated_net_guid=None,
                               extra_word=None))
    delta = dict(array_replication_key=index, base_replication_key=index - 1 if base is None else base,
                 deleted_replication_ids=[3] if delete else [], changed_items=[] if delete else [change])
    return dict(identity=dict(actor_net_guid=2, object_net_guid=4, time_ms=index * 10,
                              packet_id=index, channel_index=22),
                physical_row_ordinal=index * 2, delta=None if invalid else delta, status="rejected")


class EffectChanges(unittest.TestCase):
    def test_deletion_is_the_only_endpoint_and_each_context_is_local(self):
        effects = phases._Effects()
        effects.update(update(1))
        effects.update(update(2, causer=None))
        effects.update(update(3, delete=True))
        effects.update(update(4))
        h = effects.result()
        self.assertEqual([v.lifetime for v in h.changes], [0, 0, 1])
        self.assertEqual([v.causer for v in h.changes], [4, None, 4])
        self.assertEqual([(i, v.observations, v.start_time_changes) for i, v in h.for_recipient(2)],
                         [(0, 2, 1), (1, 1, 0)])
        self.assertEqual([(i, p.row) for i, p in h.deletions()], [(0, 6)])
        self.assertFalse(list(h.for_recipient(4)))

    def test_conflict_gap_and_invalid_window_end_generations_without_deletions(self):
        effects = phases._Effects()
        effects.update(update(1))
        effects.update(update(2, definition=15))
        effects.update(update(3, base=0))
        effects.update(update(4, invalid=True))
        effects.update(update(5, base=0))
        h = effects.result()
        self.assertEqual([item.end_reason for item in h.lifetimes],
                         ["definition_conflict", "key_gap", "rejected_window", "stream_end"])
        self.assertEqual([v.lifetime for v in h.changes], list(range(4)))
        self.assertFalse(list(h.deletions()))
        self.assertEqual(h.refused, ((8, "rejected"),))

    def test_latest_before_does_not_read_the_requested_row_or_retain_an_old_context(self):
        f = phases._Effects()
        for record in (update(1), update(2, causer=None), update(3, delete=True), update(4)):
            f.update(record)
        history = f.result()
        self.assertEqual(list(history.latest_before(2, 2)), [])
        self.assertEqual(list(history.latest_before(2, 4)), [(0, history.changes[0])])
        self.assertEqual(list(history.latest_before(2, 6)), [(1, history.changes[1])])
        self.assertIsNone(history.changes[1].causer)
        self.assertEqual(list(history.latest_before(2, 7)), [])
        self.assertEqual(list(history.latest_before(2, 9)), [(2, history.changes[2])])
        self.assertEqual(list(history.latest_before(4, 9)), [])

    def test_prior_generation_ends_at_each_interruption_without_a_delete(self):
        f = phases._Effects()
        for record in (update(1), update(2, definition=15), update(3, base=0),
                       update(4, invalid=True), update(5, base=0)):
            f.update(record)
        h = f.result()
        self.assertEqual([item.interruption and item.interruption.row for item in h.lifetimes],
                         [4, 6, 8, None])
        self.assertFalse(list(h.deletions()))
        for row, expected in ((4, [0]), (6, [1]), (8, [2]), (9, []), (11, [3])):
            self.assertEqual([c.lifetime for _, c in h.latest_before(2, row)], expected)

    def test_regressing_packet_clock_fails_independently_of_array_keys(self):
        effects = phases._Effects()
        effects.update(update(2))
        with self.assertRaises(InputError):
            effects.update(update(1))


if __name__ == "__main__":
    unittest.main()
