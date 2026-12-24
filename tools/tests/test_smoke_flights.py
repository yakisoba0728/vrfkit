"""Synthetic projectiles and zones including simultaneous launches and explicit nulls."""
from __future__ import annotations

import math
import unittest

import test_smoke_fields as f
from movement_evidence import Actors
from smoke_flights import Flights
from wire_bits import WireError


def record(a, i, t, name, value=True):
    return dict(actor_net_guid=a, physical_row_ordinal=i, packet_id=t, time_ms=t, field_name=name, value=value,
                status="decoded")


def motion(a, i, t, x, z, v):
    return record(a, i, t, f.MOTION, dict(location=dict(x=x, y=0, z=z), linear_velocity=dict(x=v, y=0, z=0)))


def shot(a=30, start=300, *, off=0, stop=1800, mage=False):
    owner, body = (60, 50) if mage else (20, 10)
    return [record(a, off+1, start, "Owner", owner), record(a, off+2, start, "Instigator", body),
            motion(a, off+3, start, 50, 20, 6400 if mage else 3200), motion(a, off+4, start+500, 1650, 20, 3200),
            motion(a, off+5, start+950, 3200, 20, 4300), record(a, off+6, stop, f.STOP),
            motion(a, off+7, stop+40, 4300, 31, 0)]


def zone(a=40, start=2792, *, off=0, owner=30, body=10):
    return [record(a, off+11, start, "Instigator", body), record(a, off+12, start, "Owner", owner),
            motion(a, off+13, start, 1000, 110, 0), motion(a, off+14, start+750, 1000, 98, 0)]


def fixture(fields=None, *, extra=(), closed=(), omit=()):
    events, spawns = [], {}
    for a, path, start in [(30, f.MISSILE, 300), (40, f.ZONE, 2792), *extra]:
        if a not in omit:
            events.append(dict(actor_net_guid=a, class_path=path, event="open", time_ms=start,
                               packet_id=start, channel_index=a))
            spawns[a] = (50., 0., 20.) if path in (f.MISSILE, f.MAGE) else (1000., 0., 110.)
    for a, t in closed:
        events.append(dict(actor_net_guid=a, event="close", time_ms=t, packet_id=t, channel_index=a))
    return Flights(Actors(events), spawns, fields if fields is not None else shot()+zone())


def command(i=0, *, mage=False):
    return dict(physical_row_ordinal=i, actor_net_guid=60 if mage else 20, character_net_guid=50 if mage else 10,
                class_path=f.MITEM if mage else f.ITEM, time_ms=300)


def mage(*, owner=0, start=2792, shield=True, dismiss=False, end=6000):
    records = shot(70, mage=True)+zone(80, start, body=50, owner=owner)
    if shield:
        records.append(record(80, 20, 3600, f.SHIELD))
    if dismiss:
        records.append(record(80, 21, 4008, f.END))
    return fixture(records, extra=[(70, f.MAGE, 300), (80, f.WORLD, start)],
                   closed=[(80, end)] if end else [], omit=[30, 40])


def transition(t, i=14, who=50):
    return dict(time_ms=t, physical_row_ordinal=i, character_net_guid=who)


class FlightTests(unittest.TestCase):
    def test_reference_chain_and_each_original_sample(self):
        data = fixture(closed=[(30, 2900), (40, 3600)])
        observation, = data.launches([command()])
        self.assertEqual((observation["projectile_net_guid"], observation["zone_net_guid"]), (30, 40))
        p, z = data.projectiles[30], data.zones[40]
        self.assertEqual(p["release_rows"], [0])
        self.assertEqual((p["owner_rows"], p["instigator_rows"], p["stop_rows"]), ([1], [2], [6]))
        self.assertEqual((p["first_motion_row"], p["last_motion_row"], p["samples"]), (3, 7, 4))
        self.assertEqual(p["first_velocity"], (3200, 0, 0))
        self.assertIsNone(z["first_velocity"])
        self.assertEqual(p["last_motion_minus_stop_ms"], 40)
        self.assertEqual((p["shifted_timed_zones"], p["timed_zones"], p["candidate_zones"]), ([], [40], [40]))
        self.assertEqual((z["open_minus_stop_ms"], z["pairing"], z["projectile_net_guid"]), (992, "explicit_owner", 30))
        self.assertEqual((z["open_row_ordinal"], z["close_row_ordinal"], z["close_ms"]), (1, 3, 3600))
        self.assertEqual(list(data.shields({})), [])
        paths = list(data.paths())
        self.assertEqual([q["motion_row_ordinal"] for q in paths], [3, 4, 5, 7, 13, 14])
        self.assertEqual([q["age_ms"] for q in paths], [0, 500, 950, 1540, 0, 750])
        self.assertEqual(paths[1]["fit"]["distance_error_cm"], 0.)
        step = paths[2]["fit"]
        self.assertAlmostEqual(step["speed_error_cm_s"], -3.2)
        self.assertAlmostEqual(step["distance_error_cm"], 3150 - 3221.159375)
        self.assertAlmostEqual(step["slow_error_cm"], 110.)
        self.assertAlmostEqual(step["fast_error_cm"], -2930.)
        self.assertAlmostEqual(paths[3]["distance_cm"], math.hypot(4250, 11))
        self.assertIsNone(paths[3]["fit"])
        self.assertIs(paths[3]["before_stop"], False)
        self.assertEqual(paths[-1]["drop_cm"], 12.)
        self.assertEqual(paths[-1]["model_error_cm"], -.5)
        self.assertEqual(paths[-1]["constant_error_cm"], -113.)

    def test_opening_reference_and_velocity_need_the_opening_packet(self):
        for patch in (dict(time_ms=301), dict(packet_id=301), dict(status="bad")):
            rows = shot()
            model = fixture([rows[0] | patch, *rows[1:], *zone()])
            self.assertIsNone(model.projectiles[30]["owner_net_guid"])
            self.assertIsNone(next(model.launches([command()]))["projectile_net_guid"])
        rows = shot()
        for patch in (dict(time_ms=301), dict(packet_id=301)):
            model = fixture([*rows[:2], rows[2] | patch, *rows[3:], *zone()])
            self.assertIsNone(model.projectiles[30]["first_velocity"])
        for subset in (rows[1:], [record(30, 0, 300, "Owner", 20)] + rows):
            self.assertIsNone(fixture(subset).projectiles[30]["owner_net_guid"])

    def test_missing_and_duplicate_stops_and_boundary_time(self):
        rows = shot()
        no_stop = rows[:5]+rows[6:]
        for missing in (no_stop, rows+[record(30, 8, 1900, f.STOP)]):
            data = fixture(missing+zone())
            self.assertIsNone(data.projectiles[30]["zone_net_guid"])
            self.assertIsNone(next(data.paths())["before_stop"])
            self.assertIsNone(next(data.paths())["fit"])
        exact = fixture(rows[:-1] + [motion(30, 7, 1800, 4751, 20, 50)] + zone())
        self.assertIsNone(list(exact.paths())[3]["fit"])
        with self.assertRaises(WireError):
            fixture(rows[::-1])

    def test_class_instigator_and_item_disambiguate_same_tick(self):
        extra = [(32, f.MISSILE, 300), (70, f.MAGE, 300)]
        alt = shot(32, off=100)
        foreign = shot(70, mage=True, off=200)
        for j in (0, 1):
            copies = alt.copy()
            copies[j] = copies[j] | {"value": 90}
            data = fixture(shot()+copies+foreign+zone(), extra=extra)
            result, = data.launches([command()])
            self.assertEqual(result["concurrent_projectiles"], [30, 32])
            self.assertEqual(result["candidate_projectiles"], [30])
            self.assertEqual(result["zone_net_guid"], 40)
        data = fixture(shot()+alt+zone(), extra=extra)
        result, = data.launches([command()])
        self.assertIsNone(result["projectile_net_guid"])
        self.assertIsNone(result["zone_net_guid"])
        data = fixture()
        for z in data.launches([command(), command(9)]):
            self.assertIsNone(z["projectile_net_guid"])
        self.assertEqual(data.projectiles[30]["release_rows"], [0, 9])
        result, = data.launches([command() | {"time_ms": 301}])
        self.assertEqual(result["concurrent_projectiles"], [])

    def test_zone_requires_matching_class_owner_and_instigator(self):
        for v in (zone(owner=0), zone(owner=32), zone(body=50), zone()[2:]):
            data = fixture(shot()+v)
            self.assertIsNone(data.projectiles[30]["zone_net_guid"])
            self.assertIsNone(data.zones[40]["pairing"])
        extra = [(80, f.WORLD, 2792)]
        data = fixture(shot()+zone(80), extra=extra, omit=[40])
        self.assertEqual(data.projectiles[30]["candidate_zones"], [])
        for when, match, shifted in ((2749, False, False), (2750, True, False), (2850, True, False),
                                     (2851, False, False), (4800, False, True)):
            data = mage(start=when)
            self.assertIs(data.zones[80]["projectile_net_guid"] == 70, match)
            self.assertIs(bool(data.projectiles[70]["shifted_timed_zones"]), shifted)
        self.assertEqual(mage(owner=70).zones[80]["pairing"], "explicit_owner")
        self.assertIsNone(mage(owner=30).zones[80]["pairing"])

    def test_null_owner_does_not_resolve_multiple_compatible_projectiles_or_zones(self):
        p = [(70, f.MAGE, 300)]
        z = [(80, f.WORLD, 2792)]
        one = shot(70, mage=True)+zone(80, owner=0, body=50)
        for more, extra in ((shot(72, off=30, mage=True), (72, f.MAGE, 300)),
                            (zone(82, owner=0, body=50, off=60), (82, f.WORLD, 2792))):
            data = fixture(one+more, extra=p+z+[extra], omit=[30, 40])
            for proj in data.projectiles.values():
                self.assertIsNone(proj["zone_net_guid"])
            for area in data.zones.values():
                self.assertIsNone(area["projectile_net_guid"])
                self.assertIsNone(area["pairing"])

    def test_shield_compares_against_later_of_open_and_reactivation(self):
        data = mage(dismiss=True)
        self.assertEqual(data.zones[80]["owner_net_guid"], 0)
        self.assertEqual(data.zones[80]["pairing"], "null_owner_timing")
        self.assertEqual(data.zones[80]["shield_rows"], [20])
        self.assertEqual(data.zones[80]["dismiss_rows"], [21])
        m, = data.launches([command(mage=True)])
        self.assertEqual(m["zone_net_guid"], 80)
        series = [transition(299, 4), transition(1200), transition(2792, 16),
                  transition(2800, 17), transition(2820, 18, 10), transition(6001, 40)]
        proof, = data.shields({20: [transition(2000)], 60: series})
        self.assertEqual(proof["close_minus_dismiss_ms"], 1992)
        self.assertEqual((proof["shield_row"], proof["dismiss_row"]), (20, 21))
        r = proof["reactivations"]
        self.assertEqual([q["state_row"] for q in r], [14, 16, 17])
        self.assertEqual([q["before_open"] for q in r], [True, False, False])
        self.assertEqual([q["shield_delay_ms"] for q in r], [808, 808, 800])
        self.assertEqual([q["shifted_delay_ms"] for q in r], [400, -1192, -1200])
        late, = mage(end=None, shield=False).shields({60: [transition(6100)]})
        self.assertIsNone(late["reactivations"][0]["shield_delay_ms"])
        self.assertIsNone(late["close_minus_dismiss_ms"])
