"""Client metadata, replay role links and measured packet group checks."""
from collections import Counter
import unittest
from unittest.mock import patch

import support
from ability_classes import ABILITY_CLASSES, CHARACTER_CLASSES
import client_ability_specs as client
from reflection_schema import BUILDS, RELEASE_PREFIX
from replication_schema import Declarations


def declarations(path, slots):
    return Declarations({path: {3: ("216", 4109980037), 12: ("215", 1710918439)}}, {path: slots})


class ClientAbilities(unittest.TestCase):
    def test_exact_catalog_and_eight_independent_ui_slots(self):
        specs = client.specs()
        self.assertEqual((len(specs), len({s.agent for s in specs})), (433, 30))
        self.assertEqual(sum(bool(s.live) for s in specs), 390)
        self.assertEqual(sum(bool(s.ui_slot) for s in specs), 385)
        self.assertEqual(sum(bool(s.blueprint) for s in specs), 396)
        self.assertEqual(sum(bool(s.live and s.ui_slot == s.live.ability_slot) for s in specs), 334)
        dual = Counter()
        for s in specs:
            self.assertIs(client.lookup(s.path), s)
            self.assertIs(s.live, ABILITY_CLASSES.get(s.path))
            self.assertIsNone(client.lookup(s.path.lower()))
            self.assertIsNone(client.lookup(s.path.split(".")[-1]))
            self.assertIsNone(client.lookup(s.path + "_GEN_VARIABLE"))
            self.assertIsNone(client.lookup(s.path + "_ClassNetCache"))
            if s.live and s.ui_slot and s.ui_slot != s.live.ability_slot:
                dual[s.agent, s.live.ability_slot, s.ui_slot] += 1
        self.assertEqual(dual, {("Rift", "Passive", "Ultimate"): 5,
                                ("Sequoia", "Passive", "Ability2"): 1,
                                ("Vampire", "Passive", "Ability1"): 2})
        darts = [s for s in specs if s.path.endswith(".GameObject_Hunter_E_Drone_RevealDart_C")]
        self.assertEqual(len(darts), 2)
        self.assertIsNotNone(darts[0].live)
        self.assertIn("/Other/", darts[1].path)
        self.assertIsNone(darts[1].live)
        updraft, = [s for s in specs if s.client_ability == "Updraft"]
        self.assertEqual((updraft.agent, updraft.ui_slot, updraft.live.ability_slot),
                         ("Wushu", "Ability1", "Ability1"))

    def test_measurements_are_optional_and_keep_their_provenance(self):
        self.assertIsNone(client.CLIENT_BUILD)
        self.assertEqual(len(client.tuning()), 28)
        primary, additional = [], []
        for s in client.specs():
            for m in s.measurements:
                self.assertTrue(m.source_asset.startswith("/Game/"))
                self.assertTrue(m.field)
                if m.additional:
                    additional.append(s.path)
                else:
                    self.assertEqual(s.measurement(m.metric), m)
                    self.assertEqual(m.unit, m.metric[-2:].lower())
                    primary.append(s.path)
        self.assertEqual((len(primary), len(set(primary)), len(additional), len(set(additional))),
                         (143, 73, 250, 113))
        smoke = next(s for s in client.specs() if s.path.endswith(".GameObject_Iris_E_Smoke_C"))
        self.assertIsNone(smoke.measurement("lengthCm"))
        self.assertIsNone(smoke.measurement("SmokeExpandDuration", additional=True))
        self.assertEqual([(m.value, m.unit) for m in smoke.measurements
                          if m.metric == "SmokeExpandDuration"], [(500.0, "ms"), (750.0, "ms")])

    def test_bad_units_duplicate_primary_and_invalid_values_fail_closed(self):
        row = ("asset", "radiusCm", "cm", "10", ".", "Radius")
        for items in ([row, row], [(*row[:2], "ms", *row[3:])], [(*row[:2], "m", *row[3:])]):
            with patch.object(client, "_rows", return_value=items), self.assertRaises(ValueError):
                client._measurements()
        for v in ("-1", "nan", "inf"):
            with self.assertRaises(ValueError):
                client._quantity(v, "cm")

    def test_all_build_streams_and_exact_character_bodies(self):
        opened, referenced, static = set(), set(), set()
        verified = 0
        for build in BUILDS:
            for saved in (False, True):
                for s in client.specs():
                    evidence = s.evidence(build, saved=saved)
                    if evidence.opened:
                        self.assertTrue(s.live)
                        opened.add(s.path)
                    if evidence.static_reference:
                        referenced.add(s.path)
                        if not s.live:
                            static.add(s.path)
                    if evidence.slots:
                        decl = declarations(s.path, evidence.slots)
                        self.assertIs(client.registered(s.path, build, decl, saved=saved), s)
                        verified += 1
                for path, agent in CHARACTER_CLASSES.items():
                    slots = client._bodies()[path].slots(build, saved)
                    if slots:
                        decl = declarations(path, slots)
                        self.assertEqual(client.registered_agent(path, build, decl, saved=saved), agent)
                        self.assertIsNone(client.registered(path, build, decl, saved=saved))
                        verified += 1
        self.assertEqual((len(opened), len(referenced), len(static), verified), (389, 134, 10, 11714))

    def test_registration_needs_live_role_pair_and_stream_local_bound(self):
        smoke = next(s for s in client.specs() if s.path.endswith(".GameObject_Iris_E_Smoke_C"))
        branch = RELEASE_PREFIX + "china-13.11"
        p = smoke.path
        decl = declarations(p, 17)
        actors = [dict(event=e, actor_net_guid=14, class_path=p)
                  for e in ("open", "dormant", "open", "close")]
        actors.extend([dict(actors[0], actor_net_guid=0), dict(actors[0], class_path=None)])
        self.assertEqual(len(list(client.opens(actors, branch, decl))), 2)
        self.assertEqual(list(client.opens(actors, branch, decl, saved=True)), [])
        self.assertIs(client.registered(p, branch, decl, saved=True), smoke)
        self.assertIsNone(smoke.evidence("13.11"))
        self.assertIsNone(client.registered(p, RELEASE_PREFIX + "13.01", decl))
        self.assertIsNone(client.registered(p, RELEASE_PREFIX + "11.06", decl))
        self.assertIsNone(client.registered(p, branch, decl, saved=0))
        decl.slots.clear()
        self.assertIs(client.registered(p, branch, decl), smoke)
        self.assertIsNone(client.registered(p, branch, decl, saved=True))
        decl.members[p][17] = "name", 0
        self.assertIsNone(client.registered(p, branch, decl))
        for value in (("215", 4109980037), ("216", 1), None):
            decl = declarations(p, 17)
            decl.members[p][3] = value
            self.assertIsNone(client.registered(p, branch, decl))

    def test_pairing_requires_a_unique_open_and_preserves_numeric_slot(self):
        from wire_fixtures import actor_row, field_row
        build = RELEASE_PREFIX + "13.11"
        smoke = next(s.path for s in client.specs() if s.path.endswith(".GameObject_Iris_E_Smoke_C"))
        resource = "/Script/ShooterGame.ExternalResourceComponent"
        for path, group, crc, h, name, obj, raw, width, label in [
            (smoke, smoke, 2250887200, 15, "200", None, b"\x01", 3, "State"),
            (client._ESCAPE, resource, 4096927958, 3, "ExternalSlot", 8, b"\x04", 8, "ExternalSlot"),
        ]:
            decl = declarations(path, 17 if path == smoke else 64)
            decl.members.setdefault(group, {})[h] = name, crc
            decl.slots.setdefault(group, 5)
            actor = actor_row(6, path, 7)
            row = field_row(actor_net_guid=6, object_net_guid=obj, channel_index=7, packet_id=1,
                            group_path=group, field_name=name, handle=h, compatible_checksum=crc,
                            raw_bits=raw, bit_count=width)
            pair, = client.opening_codes([row], [actor], build, decl)
            self.assertEqual((pair.row_index, pair.actor, pair.spec.path), (0, actor, path))
            self.assertEqual((pair.property, pair.value), (label, raw[0]))
            self.assertEqual(len(list(client.opening_codes([row], [actor], build, decl, saved=True))),
                             int(obj is not None))
            for index in (2, True, None):
                mismatched = dict(actor, checkpoint_index=index)
                self.assertEqual(list(client.opening_codes([dict(row, checkpoint_index=1)], [mismatched],
                                                           build, decl, saved=True)), [])
            for changes in [dict(channel_index=8), dict(packet_id=2), dict(actor_net_guid=8),
                            dict(packet_id=True), dict(event="close"),
                            dict(class_path=client._ESCAPE if path == smoke else smoke)]:
                self.assertEqual(list(client.opening_codes([row], [dict(actor, **changes)], build, decl)), [])
            self.assertEqual(list(client.opening_codes([row], [actor, actor], build, decl)), [])
            for bad in [dict(row, value_i64=9), dict(row, packet_id=True), dict(row, actor_net_guid=0)]:
                self.assertEqual(list(client.opening_codes([bad], [actor], build, decl)), [])
            decl.members[path][3] = "216", 1234
            self.assertEqual(list(client.opening_codes([row], [actor], build, decl)), [])
