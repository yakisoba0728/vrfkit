"""Exercise non-integral aliases in nested wire windows."""
from __future__ import annotations

from functools import partial
import unittest

import support  # noqa: F401  (puts tools/ on sys.path)
import blind_fixtures as blind
import test_ability_resources as resource
import test_ability_updates as cast
import test_aim_targets as aim
import test_combat_kills as kills
import test_combat_reports as combat
import test_effect_snapshots as state
from wire_bits import WireError
from wire_fixtures import rpc_key_aliases


def _arrays():
    yield "cast", cast.fixture(), cast.decode
    yield "combat", combat.fixture(), combat.decode
    yield "kill", kills.killdata(), lambda rows: kills.join.decode(list(enumerate(rows)), kills.index())
    for name, pairs, decode in (
        ("blind", blind.delta(), blind.decoder().array),
        ("aim", aim.expanded(), aim.decode),
        ("effect", state.group([state.item()]), state.read),
    ):
        def read(rows, decode=decode):
            return decode(list(enumerate(rows)))

        yield name, [r for _, r in pairs], read


class ArrayCoordinateTests(unittest.TestCase):
    def test_integer_keys_and_widths_on_every_parent_and_child(self):
        for name, rows, decode in _arrays():
            decode(rows)
            for (index, field), changed in rpc_key_aliases(rows):
                with self.subTest(name=name, index=index, field=field), self.assertRaises(WireError):
                    decode(changed)
            for i, row in enumerate(rows):
                for field, value in (("bit_count", float(row["bit_count"])), ("raw_bits", bytearray(row["raw_bits"]))):
                    with self.subTest(name=name, index=i, field=field), self.assertRaises(WireError):
                        decode(rows[:i] + [dict(row, **{field: value})] + rows[i + 1:])

    def test_no_checkpoint_evidence_in_main(self):
        for name, rows, decode in _arrays():
            for extra in (dict(checkpoint_index=0), dict(checkpoint_id="extra"),
                          dict(checkpoint_index=0, checkpoint_id="extra")):
                with self.subTest(name=name, columns=list(extra)), self.assertRaises(WireError):
                    decode([dict(row, **extra) for row in rows])

    def test_invalid_index_or_id_even_if_all_members_agree(self):
        for name, rows, decode in (
            ("blind", blind.delta(checkpoint_index=0, checkpoint_id="copy"),
             blind.decoder(checkpoint_index=0, slots=15).array),
            ("aim", aim.fields(aim.BODY, scope=0), partial(aim.decode, scope=0)),
            ("effect", state.group([state.item()], cp=0), partial(state.read, cp=0)),
        ):
            decode(rows)
            for field, value in (("checkpoint_index", 0.), ("checkpoint_index", False),
                                 ("checkpoint_id", 5), ("checkpoint_id", ""), ("checkpoint_id", None)):
                with self.subTest(name=name, field=field, value=value), self.assertRaises(WireError):
                    decode([(i, dict(row, **{field: value})) for i, row in rows])
            with self.subTest(name=name, field="one_member_only"), self.assertRaises(WireError):
                decode([(i, dict(row, checkpoint_index=False) if j == 1 else row)
                        for j, (i, row) in enumerate(rows)])

    def test_resources_cannot_join_by_floating_point_keys(self):
        reader = resource.reader()
        for (_, key), (row,) in rpc_key_aliases([resource.value()]):
            with self.subTest(key=key):
                self.assertNotEqual(reader.observe(5, row)["status"], "decoded")
        reader = resource.reader(scope=0)
        snapshot = resource.value(checkpoint_id="cp", checkpoint_index=0)
        for field, value in (("checkpoint_index", False), ("checkpoint_index", 0.),
                             ("checkpoint_id", 0), ("checkpoint_id", "")):
            with self.subTest(field=field, value=value):
                row = dict(snapshot, **{field: value})
                self.assertNotEqual(reader.observe(5, row)["status"], "decoded")

    def test_blind_component_cannot_be_its_own_actor(self):
        with self.assertRaisesRegex(WireError, "blind_component"):
            reader = blind.decoder(registry={200: ("BlindManagerComponent", 200)})
            reader.array(blind.delta(object_net_guid=200))

    def test_effect_component_cannot_be_its_own_actor(self):
        with self.assertRaisesRegex(WireError, "effect_state_manager"):
            rows = state.group([state.item()], scope={"object_net_guid": 20})
            state.read(rows, registry={**state.REG, 20: ("EffectManager", 20)})

    def test_effect_array_parent_and_children_reject_stray_projections(self):
        for j, (_, row) in enumerate(state.group([state.item()])):
            field = "value_i64" if row["handle"] in (5, 6) else "value_bool"
            rows = state.group([state.item()])
            rows[j][1][field] = 0 if field == "value_i64" else False
            with self.subTest(handle=row["handle"]), self.assertRaises(WireError):
                state.read(rows)


if __name__ == "__main__":
    unittest.main()
