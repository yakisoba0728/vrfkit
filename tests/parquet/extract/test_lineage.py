"""A binding starts at its last required witness. A clear closes it immediately."""
import json
from pathlib import Path
from tempfile import TemporaryDirectory
from types import SimpleNamespace
import unittest

from tests.support.evidence import actor, delta, field, ref
from tests.support.isolated import typed
from tests.support.lineage import BINDINGS, CHILD, CONTROL, NESTED, PATHS, lineage_export
from vrfkit_tools.extract import ability_lineage
from vrfkit_tools.extract.ability_lineage import build


class LineageTests(unittest.TestCase):
    def setUp(self):
        reserve = TemporaryDirectory()
        self.addCleanup(reserve.cleanup)
        self.root = Path(reserve.name).resolve() / "source"

    def child(self, *rows, **kwargs):
        return build(lineage_export(self.root, rows, **kwargs)).for_actor(12)

    def test_proxy_pool_preserves_and_checks_optional_array_values(self):
        from vrfkit_tools.extract._infrastructure import MANAGER, POOL, SHIFTED, World
        from vrfkit_tools.parquet.check_checksum_types import chain_checksum
        from vrfkit_tools.wire import WireError

        child = chain_checksum([(POOL, "TArray"), (POOL, "AActor_Paprika_X_ForceModuleProxy_C*")])
        declared = {MANAGER: {14: (POOL, 3196290948), 15: (POOL, child)}}
        world = World(SimpleNamespace(declared=declared, build=min(SHIFTED),
                                      actors=SimpleNamespace(on_channel=lambda row: True)))
        values = tuple(range(4, 44, 2))
        bits = delta(*((i, [(15, ref(value))]) for i, value in enumerate(values)))
        row = field(POOL, group=MANAGER, handle=14, checksum=3196290948, object_net_guid=None, bits=bits)
        self.assertEqual(world._pool(row), values)
        edits = [dict(index=i, members=[dict(handle=15, name=POOL, value=v)]) for i, v in enumerate(values)]
        row["value_str"] = json.dumps(dict(capacity=20, edits=edits))
        self.assertEqual(world._pool(row), values)
        edits[-1]["members"][0]["value"] = 44
        row["value_str"] = json.dumps(dict(capacity=20, edits=edits))
        with self.assertRaisesRegex(WireError, "ability_column"):
            world._pool(row)

    def test_spawn_slots_are_local_and_handles_take_precedence_over_names(self):
        for slot, other in ((198, 199), (199, 198)):
            common, paths = ability_lineage._role_maps(slot)
            state, pawn = PATHS[2], PATHS[6]
            self.assertEqual(paths[state][slot], "SpawnedCharacter")
            self.assertNotIn(other, paths[state])
            self.assertNotIn(slot, paths[pawn])
            self.assertNotIn(14, common)
            row = dict(group_path=pawn, handle=14, field_name="Owner")
            self.assertEqual(ability_lineage._route(row, pawn, paths[pawn]), "PlayerState")
            self.assertEqual(ability_lineage._route(row, state, paths[state]), "Owner")
            self.assertIsNone(ability_lineage._route(dict(row, field_name="PlayerState"), state, paths[state]))

    def test_deferred_and_delayed_are_distinct(self):
        early = self.child(*BINDINGS, *CONTROL, (10, 14, 2), *NESTED)
        self.assertTrue(early.existing)
        self.assertEqual(early.role, "controlled")
        delayed = self.child(*BINDINGS, *CONTROL, *NESTED, (10, 14, 2))
        self.assertEqual(delayed.role, "nested")
        self.assertEqual(delayed.first.primary.route, "II")
        self.assertEqual(delayed.delayed_confirmation.at.row, 10)
        self.assertEqual(delayed.first_control.shared_owner, 100)
        self.assertEqual(delayed.first.at.row, 9)
        omitted = self.child(*BINDINGS, *CONTROL, NESTED[1])
        self.assertEqual(omitted.refusal, "no_live_path")
        later = self.child((12, 13, 6), (6, 14, 2), (2, 198, 6))
        self.assertTrue(later.first.deferred)
        self.assertEqual(later.first.at.row, 2)
        self.assertIsNone(later.delayed_confirmation)

    def test_split_replacement_and_clear(self):
        split = self.child(*BINDINGS, (12, 11, 6), (12, 13, 8))
        self.assertTrue(split.first.split)
        self.assertEqual(split.role, "split")
        self.assertIsNone(split.player)
        self.assertEqual((split.first.owner.body.state, split.first.primary.body.state), (2, 4))
        cleared = self.child(*BINDINGS, (12, 13, 6), (12, 13, 0, 25))
        self.assertEqual(cleared.first.changed_at.time_ms, 25)
        self.assertEqual(cleared.player, 2)
        unpaired = self.child(*BINDINGS, (12, 13, 6), (12, 13, 8, 24))
        self.assertEqual(unpaired.refusal, "unpaired_replacement")
        conflict = self.child(*BINDINGS, (12, 11, 6), (12, 13, 6), (12, 11, 8, 24), (12, 13, 8, 24))
        self.assertEqual(conflict.refusal, "state_conflict")

    def test_invalidated_actor_and_duplicate_lifetime(self):
        rows = (*BINDINGS, (12, 13, 6), (12, 13, 6, 30))
        result = build(lineage_export(self.root, rows, override={5: {"field_name": "Bad"}}))
        self.assertEqual(result.refused, (5,))
        self.assertEqual(result.for_actor(12).refusal, "invalid_write")
        self.assertEqual(result.for_actor(12).first.changed_at.row, 5)
        duplicate = self.child(*rows, extra=(actor(12, CHILD, time=22),))
        self.assertEqual(duplicate.refusal, "lifetime")
        closed = self.child(*BINDINGS, (12, 13, 6, 25), extra=(actor(12, CHILD, time=20, event="close"),))
        self.assertEqual(closed.refusal, "invalid_write")

    def test_isolated_lineage(self):
        typed("ability_lineage", source=lineage_export(self.root), probe="""
history = bridge.build(root)
assert not history.refused
child = history.for_actor(12)
obs, = child.observations
assert child.lifetime.includes(obs.at)
assert obs.primary.steps[0].value == 10 and obs.primary.steps[-1].value == obs.primary.body.actor
assert obs.primary.body.state == 2 and any(branch.body == obs.primary.body for branch in obs.corroboration)
assert {child.lifetime: obs.at}[child.lifetime].row == 9
""")
