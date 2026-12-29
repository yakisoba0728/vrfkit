"""Independent projectile positions, ordered proof and ambiguous command controls."""
from __future__ import annotations

import math
from pathlib import Path
from unittest.mock import patch

import pyarrow as pa
import struct
import unittest

import support  # noqa: F401
from blind_cue_fixtures import command, edit, roster
from blind_fixtures import actor
from movement_evidence import Actors
import projectile_contacts as p
from wire_bits import WireError
from wire_fixtures import array, field_row, packed


RICOCHET = "/Game/Characters/Hunter/S0/Ability_Q/FXC_Hunter_Q_SonarBoltRicochet"
HAUNT = p.character_asset("BountyHunter/S0/Ability_E/Projectile_E_BountyHunter_Divebomb")
SOUND = p.AUDIO_BASE + "BountyHunter_SFX/E_Haunt/Play_BH_E_Haunt_Projectile_Bounce"


def setup(asset=RICOCHET, path=p.RECON, *, time=1000, packet=100, legacy=False):
    build = p.fx.PREFIX + ("12.06" if legacy else "13.05")
    r = roster(build, legacy=legacy)
    r.actors = Actors([r.actors.opens[2], actor(130, path, 4, time, packet)])
    r.registry.update({301: (asset.rsplit("/", 1)[1] + "_C", 303), 303: (asset, None)})
    return r


def audio():
    r = setup(p.AUDIO, HAUNT)
    r.registry.update({501: (SOUND.rsplit("/", 1)[1], 503), 503: (SOUND, None)})
    params = r.declared[p.REPLAY + ":" + p.ONE_SHOT]
    params.update({2: ("FloatValues", 1776347100), 3: ("58", 2145146086), 4: ("Float", 3654548506)})
    r.declared[p.fx.TAGS].update({148: ("FXC.Intensity", 0), 149: ("FXC.StartEvent", 0)})
    rows = [row for _, row in command()]
    raw, width = array([(0, [(3, 16, packed(148)), (4, 32, struct.pack("<f", 0.75))])])
    rows.insert(2, dict(rows[2], raw_bits=raw, bit_count=width, value_str=None,
                        field_name=p.ONE_SHOT + ".FloatValues", compatible_checksum=1776347100))
    raw, width = array([(0, [(11, 16, packed(149)), (12, 16, packed(501))]),
                        (1, [(11, 16, packed(150)), (12, 16, packed(130))])])
    rows[3] = dict(rows[3], raw_bits=raw, bit_count=width, value_str=None)
    return r, list(enumerate(rows))


class Commands(unittest.TestCase):
    def test_controller_build_and_direct_context_are_both_checked(self):
        for legacy in (False, True):
            r = setup(legacy=legacy)
            c = p._cue(r, command(), RICOCHET)
            self.assertEqual((c.first.row, c.last.row, c.projectile.actor, c.role), (60, 66, 130, "ricochet"))
            self.assertEqual(c.location, (87.5, -20, 8))
            self.assertTrue(c.live)
            r.build = p.fx.PREFIX + ("13.11" if legacy else "12.05")
            with self.assertRaises(WireError):
                p._cue(r, command(), RICOCHET)

    def test_future_projectile_does_not_supply_a_live_cue(self):
        r = setup(packet=121)
        c = p._cue(r, command(), RICOCHET)
        self.assertFalse(c.live)
        self.assertEqual(c.status, "later")
        r = setup(time=1001, packet=121)
        with self.assertRaises(WireError):
            p._cue(r, command(), RICOCHET)

    def test_wrong_receiver_duplicate_tag_gap_and_projection_conflict(self):
        rows = command()
        wrong = setup()
        wrong.registry[10] = "ReplayEffect", 130
        bad = [(wrong, rows), (setup(path=p.SHOCK), rows), (setup(), command(tag=151)),
               (setup(), rows[:3] + rows[4:]), (setup(), rows + rows[-1:]),
               (setup(), edit(rows, 4, raw_bits=bytes([1]))), (setup(), edit(rows, 0, packet_id=121)),
               (setup(), edit(rows, 2, value_str="[]")), (setup(), edit(rows, 2, checkpoint_index=0)),
               (setup(), edit(rows, 3, compatible_checksum=12)), (setup(), command(clock=0.))]
        for r, batch in bad:
            with self.assertRaises(WireError):
                p._cue(r, batch, RICOCHET)

    def test_ordered_event_context_pair_and_intensity(self):
        r, rows = audio()
        cue = p._cue(r, rows, p.AUDIO)
        self.assertEqual((cue.role, cue.sound, cue.intensity), ("audio_bounce", SOUND, 0.75))
        self.assertTrue(cue.bounce)
        for invalid in (edit(rows, 2, value_str="[]"), edit(rows, 3, bit_count=rows[3][1]["bit_count"] - 1),
                        edit(rows, 4, value_str="(0,0,0)")):
            with self.assertRaises(WireError):
                p._cue(r, invalid, p.AUDIO)
        r.declared[p.fx.TAGS][149] = ("FXC.EffectContext", 0)
        with self.assertRaises(WireError):
            p._cue(r, rows, p.AUDIO)

    def test_same_leaf_wrong_package_and_forged_outer_are_rejected(self):
        for name in ("Elsewhere", "Case"):
            r, rows = audio()
            r.registry[503] = ("/Game/" + name + "/" + SOUND.rsplit("/", 1)[1], None)
            with self.assertRaises(WireError):
                p._cue(r, rows, p.AUDIO)
        r, rows = audio()
        r.registry[503] = (SOUND, 501)
        with self.assertRaises(WireError):
            p._cue(r, rows, p.AUDIO)

    def test_colliding_rejected_request_still_disputes_an_increment(self):
        r, rows = audio()
        b = p._Reader(r)
        b.observe(p.ONE_SHOT, rows)
        b.observe(p.ONE_SHOT, [(i + len(rows), v) for i, v in edit(rows, 2, value_str="[]")])
        b.counters.append(p.Collision(p.Position(20, 1000, 121, 4, 130, 6), 2, 1, False))
        g, = p._groups(b)
        self.assertEqual(len(g.cues), 1)
        self.assertTrue(g.contested)
        self.assertFalse(g.unit)
        self.assertFalse(g.unit_from_zero)

    def test_repeated_heads_split_and_do_not_merge_equal_locations(self):
        rows = command(at=0) + command(at=7)
        groups = list(p._stream(rows))
        self.assertEqual([len(v) for name, v in groups if name == p.ONE_SHOT], [7, 7])
        b = p._Reader(setup())
        for name, entries in groups:
            b.observe(name, entries)
        b.counters.append(p.Collision(p.Position(14, 1000, 121, 4, 130, 6), 2, None, True))
        group, = p._groups(b)
        self.assertEqual(len(group.cues), 2)
        self.assertFalse(group.unit_from_zero)


def at(i, *, t=1000, packet=None, actor=130, channel=4, component=None):
    return p.Position(i, t, i if packet is None else packet, channel, actor, component)


def chain(*, recon=True, launch="SelectBounce_1"):
    path = p.RECON if recon else p.SHOCK
    r = setup(path=path, time=900, packet=90)
    r.actors.add(2, actor(200, p.BOLTS[path], 5, 500, 45))
    r.actors.add(3, actor(130, path, 4, 1100, 140, "close"))
    b = p._Reader(r)
    b.owners[130].append((at(91, t=900), 200))
    s = at(85, t=850, actor=200, channel=5)
    b.states[200].append((s, p.Selection(s, launch)))
    q = b.projectiles[130]
    target = (12., -2., 0.)
    cue = p.Cue(at(101), at(107), q, "live", "ricochet", RICOCHET, None, None, target, (0.,) * 3, 0.5)
    b.cues.extend([cue, cue._replace(first=at(109), last=at(115), role="hit", location=(9., 9., 10.))])
    b.stops.append(p.Stop(at(116), 3))
    b.trails.extend([p.Trail(at(92, t=900), (0.,) * 3), p.Trail(at(119), target)])
    b.counters.append(p.Collision(at(120), 2 if recon else 1, None, True))
    b.movement.append(p.Motion(at(118), (1., 2., 3.), (4., 5., 6.)))
    b.indicators.extend([p.Indicator(at(108), "bounce", (7., 8., 9.)),
                         p.Indicator(at(117), "bounce", (11., 12., 13.)),
                         p.Indicator(at(140, t=1100), "destroy", (11., 12., 13.))])
    return b


def partial(b):
    run = p._Bolts(b)
    assert not list(run.collect())
    value, = run.partial
    return value


class OrderedBolts(unittest.TestCase):
    def test_both_sides_of_a_stop_can_share_one_millisecond(self):
        for recon in (True, False):
            b = chain(recon=recon)
            bolt, = p._Bolts(b).collect()
            self.assertTrue(bolt.selected_matches)
            ric, = bolt.ricochets
            self.assertEqual(ric.cue.location, ric.trail.location)
            self.assertNotEqual(ric.indicator.location, ric.trail.location)
            self.assertNotEqual(ric.movement.location, ric.trail.location)
            end = bolt.terminal
            self.assertEqual(end.indicator.location, end.destroy.location)
            self.assertNotEqual(end.hit.location, end.destroy.location)
            self.assertEqual(ric.indicator.at.time_ms, end.indicator.at.time_ms)
            self.assertLess(ric.indicator.at.packet_id, bolt.stop.at.packet_id)
            self.assertGreater(end.indicator.at.packet_id, bolt.stop.at.packet_id)
            self.assertIsNone(bolt.maximum_range)

    def test_tied_packets_or_nonmonotonic_ordinals_cannot_split_a_stop(self):
        for v in (at(108, packet=116), at(116, packet=108), at(108, t=1001)):
            b = chain()
            b.indicators[0] = b.indicators[0]._replace(at=v)
            part = partial(b)
            self.assertEqual(part.reason, "stop_split")
            self.assertFalse(part.ricochets)

    def test_trail_requires_unique_nonlaunch_bit_identity(self):
        for change in ("missing", "repeated", "signed_zero", "early"):
            b = chain()
            if change == "missing":
                b.trails.pop()
            if change == "repeated":
                b.trails.append(b.trails[-1])
            if change == "signed_zero":
                b.trails[1] = b.trails[1]._replace(location=(12., -2., -0.))
            if change == "early":
                b.trails[1] = b.trails[1]._replace(at=at(105))
            part = partial(b)
            self.assertEqual(part.ricochets, ())
            self.assertIsNotNone(part.terminal)

    def test_partial_evidence_never_invents_a_hit_or_range_limit(self):
        for absent in ("hit", "stop", "destroy", "owner"):
            b = chain()
            if absent == "hit":
                b.cues.pop()
            if absent == "stop":
                b.stops.clear()
            if absent == "destroy":
                b.indicators.pop()
            if absent == "owner":
                b.owners.clear()
            part = partial(b)
            self.assertIsNone(part.terminal)
            self.assertEqual(len(part.ricochets), int(absent in ("hit", "destroy")))

    def test_only_an_explicit_range_command_replaces_the_terminal_pair(self):
        b = chain()
        b.cues.pop()
        b.indicators.pop(1)
        b.counters[0] = b.counters[0]._replace(count=1)
        self.assertEqual(partial(b).reason, "missing_terminal")
        b.maximum.append(at(122))
        bolt, = p._Bolts(b).collect()
        self.assertEqual(bolt.maximum_range, at(122))
        self.assertIsNone(bolt.terminal)
        b.maximum[0] = at(115)
        self.assertEqual(partial(b).reason, "maximum")

    def test_launch_state_is_prior_independent_and_can_be_unknown(self):
        for state, result in (("ClearSelection", None), ("0_Return", False), ("2", False), ("1", True)):
            b = chain(launch="SelectBounce_" + state)
            after = at(93, t=900, actor=200, channel=5)
            b.states[200].append((after, p.Selection(after, "SelectBounce_1")))
            bolt, = p._Bolts(b).collect()
            self.assertIs(bolt.selected_matches, result)
        b = chain()
        b.states[200].append((at(90, t=890), None))
        bolt, = p._Bolts(b).collect()
        self.assertIsNone(bolt.selection)

    def test_disputed_owner_and_contrary_counter_are_not_silent(self):
        b = chain()
        b.owners[130].append((at(93, t=900), 200))
        self.assertIsNone(partial(b).stop)
        b = chain()
        b.counters[0] = b.counters[0]._replace(count=1)
        self.assertEqual(partial(b).reason, "counter_total")
        b = chain()
        b.refused.append(p.Refusal(at(100), p.ONE_SHOT, "disputed", 130))
        self.assertEqual(partial(b).reason, "broken_source")


class CounterGroups(unittest.TestCase):
    def test_only_measured_unit_may_be_strict_and_only_before_stop(self):
        b = chain(recon=False)
        g, = p._groups(b)
        self.assertTrue(g.unit_from_zero)
        self.assertFalse(g.unit)
        self.assertIsNone(g.later_moving)
        b.counters[0] = b.counters[0]._replace(initial=False, previous=0)
        b.stops[0] = p.Stop(at(124, t=1050), 3)
        for i, t, speed in ((121, 1000, 1.), (122, 1001, 0.), (123, 1002, 1.), (125, 1060, 2.)):
            b.movement.append(p.Motion(at(i, t=t), (1.,) * 3, (speed,) * 3))
        g, = p._groups(b)
        self.assertTrue(g.unit)
        self.assertEqual(g.later_moving.at, at(123, t=1002))
        b.refused.append(p.Refusal(at(121), p.STOP, "width", 130))
        g, = p._groups(b)
        self.assertIsNone(g.later_moving)

    def test_precalculated_counter_requires_width_outer_declaration_and_projection(self):
        crc = 4158096383
        for path in p.CURVES:
            for outer, declaration, size, projected, valid in (
                    (130, crc, 32, None, True),
                    (130, crc, 32, 1, True),
                    (130, crc, 31, None, False),
                    (132, crc, 32, None, False),
                    (130, crc + 1, 32, None, False),
                    (130, crc, 32, 2, False)):
                with self.subTest(path=path, outer=outer, crc=declaration, bits=size, value=projected):
                    b = p._Reader(setup(path=path))
                    b.roster.registry[200] = "PrecalculatedProjectileMovement", outer
                    b.roster.declared[p.PRECALC] = {7: ("NumCollisions", declaration)}
                    row = field_row(time_ms=1010, packet_id=120, actor_net_guid=130, channel_index=4,
                                    object_net_guid=200, group_path=p.PRECALC, handle=7,
                                    field_name="NumCollisions", compatible_checksum=crc, value_i64=projected,
                                    raw_bits=struct.pack("<I", 1), bit_count=size)
                    b.observe("NumCollisions", [(0, row)])
                    self.assertEqual(len(b.refused), int(not valid))
                    self.assertEqual([(c.count, c.delta) for c in b.counters], [(1, None)] if valid else [])

    def test_component_switch_decrease_and_corrupt_predecessor_break_deltas(self):
        b = p._Reader(setup())
        b.roster.declared[p.SPEED] = {7: ("NumCollisions", 4158096383)}
        for v in (22, 24):
            b.roster.registry[v] = "FiniteSpeedMovement", 130
        cases = [(22, 1, 32), (22, 3, 32), (22, 2, 32), (24, 1, 32), (24, 2, 31), (24, 1, 32)]
        for i, (obj, n, size) in enumerate(cases, 121):
            row = field_row(time_ms=i + 1000, packet_id=i, actor_net_guid=130, channel_index=4,
                            object_net_guid=obj, group_path=p.SPEED, handle=7, field_name="NumCollisions",
                            compatible_checksum=4158096383, value_i64=n, raw_bits=struct.pack("<I", n), bit_count=size)
            b.observe("NumCollisions", [(i, row)])
        self.assertEqual([v.delta for v in b.counters], [None, 2, None, None, None])
        self.assertEqual([v.initial for v in b.counters], [True] + [False] * 4)
        self.assertEqual(len(b.refused), 1)


def predicted():
    path = min(p.CURVES)
    r = setup(path=path)
    r.registry[200] = "PrecalculatedProjectileMovement", 130
    r.declared[p.PRECALC + p.fx.SUFFIX] = {0: ("MulticastSetPath", 2336552129)}
    _, group, wanted = p.predictions.DECLARATIONS[p.PATH]
    r.declared[group] = wanted.copy()
    fields = [(1, 32, struct.pack("<f", 0)), (2, 192, struct.pack("<3d", 1, 2, 3)), (3, 192, bytes(24))]
    raw, width = array([(0, fields)])
    root = field_row(time_ms=1010, packet_id=120, actor_net_guid=130, channel_index=4, object_net_guid=200,
                     group_path=p.PRECALC + p.fx.SUFFIX, handle=0, field_name=p.PATH,
                     compatible_checksum=2930105559, raw_bits=raw, bit_count=width)
    rows = []
    for (h, n, value), name in zip(fields, ("ElapsedSeconds", "Location", "Velocity"), strict=True):
        child = dict(root, compatible_checksum=None, field_name=p.PATH + "[0]." + name, bit_count=n, raw_bits=value)
        rows.append((h, child))
    return p._Reader(r), rows + [(4, root)]


class SeparatePredictions(unittest.TestCase):
    def test_prediction_can_be_verified_even_when_expansion_is_absent_or_inconsistent(self):
        for kind in ("verified", "absent", "invalid"):
            b, rows = predicted()
            if kind == "absent":
                rows = rows[-1:]
            elif kind == "invalid":
                rows = edit(rows, 2, raw_bits=struct.pack("<3d", -0., 0., 0.))
            b.observe(p.PATH, rows)
            item, = b.paths
            self.assertEqual(item.children, kind)
            self.assertEqual(item.points[0].location, (1., 2., 3.))
            self.assertEqual(len(b.refused), int(kind == "invalid"))
            self.assertFalse(b.movement or b.counters or b.trails or p._groups(b))

    def test_malformed_raw_prediction_missing_outer_and_bad_schema_fail_closed(self):
        for failure in ("raw", "outer", "schema", "value"):
            b, rows = predicted()
            if failure == "raw":
                rows = edit(rows, 3, bit_count=rows[3][1]["bit_count"] - 1)
            if failure == "outer":
                b.roster.registry[200] = ("PrecalculatedProjectileMovement", 2)
            if failure == "schema":
                del b.roster.declared[p.predictions.PATH_GROUP][1]
            if failure == "value":
                rows = edit(rows, 3, value_str="[]")
            b.observe(p.PATH, rows)
            self.assertEqual(len(b.refused), 1)
            self.assertFalse(b.paths)

    def test_forecast_segment_retains_teleport_and_bounce_independently(self):
        parts = [(192, bytes(24))] * 3 + [(32, struct.pack("<f", n)) for n in (2, 9)]
        parts += [(1, bytes([v])) for v in (0, 1, 1)]
        self.assertEqual(p._segment(parts)[-3:], (False, True, True))
        for idx, value in ((0, (191, bytes(24))), (3, (32, struct.pack("<f", math.inf))), (5, (1, b"\x03"))):
            with self.assertRaises(WireError):
                p._segment(parts[:idx] + [value] + parts[idx + 1:])


class Placements(unittest.TestCase):
    def measure(self, other=None):
        b = chain()
        r = b.roster
        path = p.character_asset("Hunter/S0/Ability_Q/GameObject_Hunter_Q_SonarBolt")
        b.instigators[130].append((at(93, t=900), 2))
        for i, a in enumerate([300, 302] if other == "duplicate" else [300]):
            packet = 116 if other == "early" else 125
            r.actors.add(4 + i, actor(a, path, 6 + i, 1000, packet))
            pos = at(130 + i, packet=packet, actor=a, channel=6 + i)
            b.instigators[a].append((pos, 200 if other == "actor" else 2))
            b.owners[a].append((pos, 130 if other != "shared" else 200))
        y = 9. if other != "point" else 9.1
        if other == "zero":
            b.cues[-1] = b.cues[-1]._replace(location=(9., -0.01, 10.))
            y = 0.
        table = pa.table({k: [None] * 4 + [v] * 2 for k, v in zip(("spawn_x", "spawn_y", "spawn_z"),
                                                                      (9., y, 10.), strict=True)})
        with patch.object(p, "read_parquet", return_value=table):
            return tuple(p._placements(b, tuple(p._Bolts(b).collect()), Path()))

    def test_spawn_preserves_destination_bits_when_the_report_rounds_to_negative_zero(self):
        item, = self.measure("zero")
        self.assertEqual(item.reported.location[1], -0.01)
        self.assertEqual(struct.pack("<f", item.spawn[1]), bytes(4))

    def test_mutually_unique_spawn_comparison_separates_shared_and_direct_owner(self):
        for name in ("shared", "direct"):
            item, = self.measure(name)
            self.assertEqual(item.reported.role, "hit")
            self.assertIs(item.direct_owner, name == "direct")
            self.assertIs(item.shared_owner, name == "shared")
        for failure in ("point", "actor", "duplicate", "early"):
            self.assertEqual(self.measure(failure), ())
