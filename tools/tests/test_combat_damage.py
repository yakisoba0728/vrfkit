"""Explicit causer and recipient checks on complete synthetic notifications."""
import struct
import unittest

import support  # noqa: F401
import combat_damage as damage
import damage_calls
from movement_evidence import Actors
import projectile_contacts
import test_damage_calls as fixtures
from wire_fixtures import actor_row, packed


HERO = "/Game/Characters/Vampire/Vampire_PC.Vampire_PC_C"
PROJECTILE = projectile_contacts.RECON


def call(build=fixtures.BUILD, fn=fixtures.POINT, *, source=100):
    rows = fixtures.rows(build, fn, players=())
    ref = packed(source)
    fixtures.put(rows, "DamageCauser", (ref, 8 * len(ref)))
    if fn == fixtures.POINT:
        fixtures.put(rows, "DamageImpactLocation", fixtures.qvec(0, 0, 0, 1))
    return rows


def query(rows, *, build=fixtures.BUILD, changes=(), source=PROJECTILE, packet=2, extra=(), target=80):
    opened = actor_row(100, source, 5, time_ms=100, packet_id=packet)
    actors = [actor_row(target, HERO if target == 80 else None, 6), opened, *extra]
    decoder = damage_calls.Decoder(build, fixtures.decl(build), fixtures.REG | dict(changes),
                                   Actors(actors, include_static=True))
    return damage._read(enumerate(rows, 50), decoder)


class Damage(unittest.TestCase):
    def test_base_omits_impact_and_point_keeps_zero_distinct_from_origin(self):
        for build in (fixtures.OLD, fixtures.INSTANCE, fixtures.BUILD, fixtures.LATE):
            rows = call(build) + call(build, fixtures.DIRECT)
            h = query(rows, build=build)
            self.assertTrue(h.layout_supported)
            self.assertFalse(h.refused)
            point, base = h.projectiles()
            self.assertEqual(point.origin, (11.25, -15.5, 76.))
            self.assertEqual(point.impact, (0., 0., 0.))
            self.assertIsNone(base.impact)
            self.assertEqual(point.last_row + 1, base.at.row)
            self.assertEqual((point.causer.opening, point.receiver_opening), (1, 0))
            self.assertEqual(list(h.character_hits()), [point, base])
            self.assertEqual(list(h.for_causer(100)), list(h.for_receiver(80)))
            self.assertEqual((point.delta, point.health_decreased), (-80., True))
            self.assertEqual((point.killed, point.player_state, point.pawn), (True, 30, 20))

    def test_later_open_and_earlier_close_have_no_verified_hit(self):
        later = query(call(), packet=12)
        ended = actor_row(100, PROJECTILE, 5, time_ms=100, packet_id=10, event="close")
        closed = query(call(), extra=(ended,))
        for h, status in ((later, "later_open"), (closed, "closed")):
            self.assertEqual(h.hits[0].timing, status)
            self.assertFalse(list(h.projectiles()))
            self.assertFalse(list(h.character_hits()))
            self.assertFalse(list(h.for_causer(100)))
            self.assertFalse(list(h.for_receiver(80)))
        self.assertTrue(query(call(), extra=(dict(ended, packet_id=11),)).hits[0].in_lifetime)

    def test_registered_section_and_damage_target_are_independent_checks(self):
        for name, owner in (("HealthDamageSection", 100), ("Health", 80)):
            hit, = query(call(), changes={84: (name, owner)}).hits
            self.assertTrue(hit.character_hit)
            self.assertFalse(hit.health_decreased)
        rows = call()
        fixtures.put(rows, "Character", (packed(0), 8))
        self.assertFalse(query(rows).hits[0].character_hit)
        for key in ("DamageTaken", "NetTimestamp"):
            rows = fixtures.put(call(), key, (struct.pack("<f", 0.), 32))
            self.assertFalse(query(rows).hits[0].character_hit)

    def test_static_target_needs_matching_channel_and_odd_component(self):
        rows = [dict(r, actor_net_guid=81, object_net_guid=83) for r in call()]
        info = {83: ("DamageHandlerComponent", 81)}
        hit, = query(rows, changes=info, target=81).hits
        self.assertIsNone(hit.receiver_class)
        self.assertFalse(hit.character_hit)
        self.assertFalse(query(rows, changes={83: ("Damageable", 81)}, target=81).hits)
        rows[0]["channel_index"] = 7
        self.assertFalse(query(rows, changes=info, target=81).hits)

    def test_only_exact_ability_causers_and_complete_calls_are_retained(self):
        for h in (query(call(source=0)), query(call(source=80)),
                  query(call(), source=PROJECTILE + "_other")):
            self.assertEqual((h.other_causers, h.hits, h.refused), (1, (), ()))
        for rows in (call()[:-1], call()[1:]):
            h = query(rows + call())
            self.assertEqual((len(h.hits), len(h.refused)), (1, 1))
        bad = call()
        fixtures.get(bad, "DamageImpactLocation")["bit_count"] += 1
        self.assertFalse(query(bad).hits)

    def test_duplicate_open_and_missing_layout_do_not_imply_coverage(self):
        h = query(call(), extra=(actor_row(100, PROJECTILE, 9),))
        self.assertFalse(h.hits)
        self.assertEqual(h.refused[0].reason, "causer_conflict")
        h = query([], build=fixtures.PREFIX + "12.11")
        self.assertFalse(h.layout_supported)
        self.assertFalse(h.hits)


if __name__ == "__main__":
    unittest.main()
