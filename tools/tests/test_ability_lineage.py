"""Synthetic ownership chains. All role and field clocks are recording-local."""
from types import SimpleNamespace
import unittest

import support  # noqa: F401
import ability_lineage as l
from combat_actors import Roster
from movement_evidence import Actors
from wire_fixtures import array, field_row, packed

BUILD = "++Ares-Core+release-13.11"
PLAYER = "/Game/GameModes/Bomb/BombPlayerState.BombPlayerState_C"
BODY = "/Game/Characters/Hunter/Hunter_PC.Hunter_PC_C"
PAWN = "/Game/Characters/Hunter/S0/Ability_E/Drone/Pawn_Hunter_E_Drone.Pawn_Hunter_E_Drone_C"
CHILD = "/Game/Characters/Hunter/S0/Ability_Q/GameObject_Hunter_Q_SonarBolt.GameObject_Hunter_Q_SonarBolt_C"
DECL = {11: (l.OWNER, 1022089157), 13: (l.INSTIGATOR, 220456479),
        14: (l.STATE, 3964024390), 198: (l.SPAWN, 1413303948)}
PATHS = {2: BODY, 4: BODY, 6: PAWN, 8: CHILD, 10: CHILD, 12: PLAYER, 14: PLAYER}
START = [(12, 198, 2), (2, 14, 12), (14, 198, 4), (4, 14, 14), (2, 11, 20), (12, 11, 20)]
INTERMEDIATE = [(6, 13, 2), (6, 11, 20)]
SOURCE = [(8, 11, 6), (8, 13, 6)]


def event(actor, path, status="open", ms=0):
    return dict(event=status, actor_net_guid=actor, class_path=path, channel_index=actor, packet_id=ms, time_ms=ms)


def reader(paths=PATHS, extra=(), declared=None, registry=None):
    actors = Actors([*(event(a, g) for a, g in paths.items()), *extra])
    schema = {g: DECL.copy() for g in paths.values()} | (declared or {})
    return l._Reader(Roster(BUILD, schema, registry or {}, actors))


def field(actor, slot, value, ms, **changes):
    handle = slot
    name, crc = DECL[handle]
    data = packed(value)
    return field_row(time_ms=ms, packet_id=ms, actor_net_guid=actor, channel_index=actor,
                     field_name=name, handle=handle, compatible_checksum=crc, value_i64=value,
                     group_path=PATHS.get(actor), raw_bits=data, bit_count=len(data)*8) | changes


def finish(r, conflict=(), replacement=False):
    subjects = {2: 12, 4: 12 if replacement else 14}
    return l._Graph(r, SimpleNamespace(subjects=subjects, conflicts=set(conflict)), {12: 12, 14: 14}).finish()


def proof(writes, *, changes=None, conflict=(), extra=(), replacement=False):
    r = reader(extra=extra)
    for row, (actor, handle, value) in enumerate(writes):
        r.observe(row, field(actor, handle, value, 10, **(changes or {}).get(row, {})))
    return finish(r, conflict, replacement).for_actor(8)


class LineageTests(unittest.TestCase):
    def test_later_binding_does_not_leak_into_a_same_packet_cut(self):
        r = proof([(8, 11, 2), (8, 13, 2), (2, 14, 12), (12, 198, 2)])
        self.assertEqual((r.first.at.row, r.first.primary.steps[0].at.row), (3, 1))
        self.assertEqual(r.first.primary.body, l.Body(2, 12, 2, 3))
        self.assertTrue(r.first.deferred)
        self.assertFalse(r.existing)
        self.assertEqual(r.player, 12)
        self.assertIsNone(proof([(8, 13, 2), (2, 14, 12)]).first)

    def test_first_control_and_delayed_confirmation_are_different(self):
        at_source = proof(START + INTERMEDIATE + [(6, 14, 12)] + SOURCE)
        self.assertTrue(at_source.existing)
        self.assertEqual(at_source.role, "controlled")
        r = proof(START + INTERMEDIATE + SOURCE + [(6, 14, 12)])
        self.assertEqual(r.first.primary.route, "II")
        self.assertEqual((r.first.at.row, r.delayed_confirmation.at.row), (9, 10))
        self.assertEqual(r.delayed_confirmation.shared_owner, 20)
        self.assertFalse(r.existing)
        late = proof(START + SOURCE + INTERMEDIATE + [(6, 14, 12)])
        self.assertEqual(late.first_control.at.row, 10)
        self.assertIsNone(late.delayed_confirmation)

    def test_replaced_source_or_interrupted_link_blocks_later_control(self):
        for link in ((8, 13, 0), (6, 13, 0), (12, 11, 0), (6, 11, 8), (6, 11, 3), (2, 14, 0)):
            r = proof(START + INTERMEDIATE + SOURCE + [link, (6, 14, 12)])
            self.assertIsNone(r.first_control, link)

    def test_owner_prefix_corroboration_is_required_for_two_hops(self):
        for role in ([], [(8, 11, 4)], [(8, 11, 8)], [(8, 11, 10), (10, 13, 8)]):
            self.assertIsNone(proof(START + INTERMEDIATE + role + [(8, 13, 6)]).first)
        third = proof(START + INTERMEDIATE + [(10, 13, 6), (8, 11, 10), (8, 13, 6)])
        self.assertEqual([p.route for p in third.first.corroboration], ["OII"])
        self.assertIsNone(proof(START + [(10, 13, 2), (8, 11, 10), (8, 13, 10)]).first)

    def test_split_roles_and_static_attachment(self):
        split = proof(START + [(8, 11, 4), (8, 13, 2)])
        self.assertEqual((split.first.owner.body.state, split.first.primary.body.state), (14, 12))
        self.assertIsNone(split.player)
        self.assertEqual(split.role, "split")
        static = proof(START + [(8, 11, 3), (8, 13, 2)])
        self.assertTrue(static.existing)
        self.assertIsNone(static.first.owner)
        self.assertEqual(static.references[0].value, 3)

    def test_invalid_reserved_writes_clear_the_prefix(self):
        writes = START + INTERMEDIATE + SOURCE + [(6, 14, 12)]
        for change in (dict(field_name=None), dict(group_path=BODY), dict(value_i64=4),
                       dict(raw_bits=b"\x81\x00", bit_count=16), dict(channel_index=2),
                       dict(compatible_checksum=0), dict(value_bool=False)):
            self.assertIsNone(proof(writes, changes={9: change}).player)
        interrupted = proof(START + SOURCE + [(8, 13, 6)] + INTERMEDIATE, changes={8: dict(field_name=None)})
        self.assertIsNone(interrupted.first)

    def test_ambiguity_cycle_reopen_and_future_target_block_promotion(self):
        writes = START + INTERMEDIATE + SOURCE
        self.assertIsNone(proof(writes, conflict=(2,)).player)
        self.assertIsNone(proof(writes, extra=[event(6, PAWN, "open", 12)]).player)
        self.assertIsNone(proof(writes, extra=[event(6, PAWN, "close", 9)]).player)
        self.assertIsNone(proof(START + [(6, 13, 8)] + SOURCE).player)
        self.assertIsNone(proof(START + [(14, 198, 2)] + INTERMEDIATE + SOURCE).player)
        self.assertIsNone(proof(START + INTERMEDIATE + SOURCE, changes={6: dict(packet_id=11)}).player)

    def test_missing_write_explicit_clear_and_later_restoration(self):
        self.assertEqual(proof(START).refusal, "no_instigator")
        self.assertEqual(proof(START + [(8, 11, 0), (8, 13, 0)]).refusal, "cleared")
        r = proof(START + INTERMEDIATE + SOURCE + [(8, 11, 0), (8, 11, 6), (6, 14, 12)])
        self.assertIsNone(r.first_control)
        self.assertIsNotNone(r.observations[1].possession)

    def test_paired_replacement_and_clear_keep_one_state(self):
        writes = START[:2] + [(8, 11, 2), (8, 13, 2), (8, 11, 0), (8, 13, 0),
                              (12, 198, 4), (4, 14, 12), (8, 11, 4), (8, 13, 4)]
        r = proof(writes, replacement=True)
        self.assertEqual((r.role, r.player), ("replacement", 12))
        self.assertEqual([p.owner.value for p in r.pairs], [2, 0, 4])
        self.assertEqual([o.at.row for o in r.observations], [3, 9])
        self.assertEqual(r.first.changed_at.row, 4)
        bad = proof(writes, replacement=True, changes={8: dict(packet_id=9)})
        self.assertEqual(bad.refusal, "unpaired_replacement")
        self.assertIsNone(bad.player)


class InfrastructureTests(unittest.TestCase):
    def test_proxy_allocation_is_not_a_live_owner_until_the_child_write(self):
        pool = l.levitation.MANAGER
        proxy = l.levitation.PROXY
        ids = list(range(40, 80, 2))
        data, width = array([(n, [(15, 8, packed(v))]) for n, v in enumerate(ids)])
        schema = {pool: {14: ("Proxies", 3196290948), 15: ("Proxies", 220253179)}}
        def project(value, **delta):
            r = reader({2: pool}, [event(40, proxy, ms=7)], declared=schema | {proxy: DECL})
            r.observe(4, field(2, 14, 0, 2, field_name="Proxies", group_path=pool, value_i64=None,
                               raw_bits=data, bit_count=width, compatible_checksum=3196290948) | delta)
            r.observe(7, field(40, 11, value, 7, group_path=proxy))
            return finish(r)

        h = project(2)
        self.assertEqual(h.for_actor(2).infrastructure.members, tuple(ids))
        self.assertEqual(h.for_actor(40).infrastructure.at.row, 7)
        self.assertIsNone(h.for_actor(40).player)
        self.assertIsNone(project(4).for_actor(40).infrastructure)
        for delta in (dict(value_i64=20), dict(channel_index=3), dict(bit_count=width-1)):
            self.assertIsNone(project(2, **delta).for_actor(40).infrastructure)

    def test_arena_uses_both_static_class_references_and_a_game_state(self):
        space = "Playspace_Sequoia_X_ArenaPlayspace1"
        registry = {6: ("Playspace", 8), 11: (space + "_C", 13), 13: (l.SEQUOIA + space, None)}
        schema = {l.ARENA: {**DECL, 14: (l.ASSIGNED, 2379229353)},
                  l.SPACE: {2: (l.SPACE_FIELD, 3019321445), 3: (l.SPACE_FIELD, 2423962200)}}
        raw, size = array([(0, [(3, 8, packed(11))])])

        def project(owner, target=11, objects=registry, child_name="AuthPlayspaces[0].AuthPlayspaces"):
            r = reader({2: owner, 8: l.ARENA}, declared=schema, registry=objects)
            r.observe(2, field(8, 11, 2, 3, group_path=l.ARENA))
            r.observe(3, field(8, 14, target, 3, group_path=l.ARENA, field_name=l.ASSIGNED,
                               compatible_checksum=2379229353))
            r.observe(4, field(8, 14, 1, 3, group_path="Cover1", object_net_guid=18, field_name=None))
            r.observe(5, field(8, 14, 11, 3, group_path=l.SPACE, object_net_guid=6, field_name=child_name,
                               compatible_checksum=None, handle=3))
            r.observe(6, field(8, 14, 0, 3, group_path=l.SPACE, object_net_guid=6, field_name=l.SPACE_FIELD,
                               value_i64=None, handle=2, compatible_checksum=3019321445, raw_bits=raw, bit_count=size))
            return finish(r).for_actor(8).infrastructure

        for path in l.GAME:
            self.assertEqual(project(path).kind, "arena")
        self.assertIsNone(project(BODY))
        self.assertIsNone(project(l.GAME[0], 15))
        self.assertIsNone(project(l.GAME[0], objects=registry | {6: ("Playspace", 2)}))
        self.assertIsNone(project(l.GAME[0], child_name="AuthPlayspaces[1].AuthPlayspaces"))
