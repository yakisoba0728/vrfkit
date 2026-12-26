"""Exercise RPC selection across Arrow batches and repeated checkpoint IDs."""
import pyarrow as pa
import pyarrow.parquet as pq

from support import TempDirTestCase
import cellular_stream as stream
from cellular_fixtures import (BASE, C, FOOT, P, SHOT, T, footstep, grid, pulse)
from wire_fixtures import CHECKPOINT_FIELD_SCHEMA, FIELD_SCHEMA, field_row, packed


def plain(entries):
    return [row for _, row in entries]


def shot(guid=141, *, typed=None, **changes):
    rows = plain(footstep(changed={0: packed(guid)}))
    rows[0].update(value_i64=typed, **changes)
    return rows


def columns(rows, cp=False):
    return pa.Table.from_pylist(rows, schema=CHECKPOINT_FIELD_SCHEMA if cp else FIELD_SCHEMA)


class SelectionTests(TempDirTestCase):
    def collect(self, rows, targets=None, *, cp=False, skip=0):
        data, root = columns(rows, cp), self.tmp()
        if skip:
            prefix = pa.Table.from_arrays([pa.nulls(skip, field.type) for field in data.schema], schema=data.schema)
            data = pa.concat_tables([prefix, data])
        population = "checkpoint_fields" if cp else "fields"
        pq.write_table(data, root / (population + ".parquet"), row_group_size=65536)
        return [(k, [i for i, _ in group]) for k, group in
                stream.groups(root, population, {None: {141}} if targets is None else targets)]

    def test_calls_can_straddle_batches_and_share_a_packet(self):
        rows = shot(143) + shot() + shot(143, typed=143) + shot() + shot(145) + [pulse(), pulse(False)]
        start = 65525
        self.assertEqual(self.collect(rows, skip=start),
                         [("pulses", [start + 40]), ("pulses", [start + 41]),
                          ("footsteps", list(range(start + 8, start + 16))),
                          ("footsteps", list(range(start + 24, start + 32)))])
        self.assertEqual(self.collect(shot(), {}), [])
        self.assertEqual(self.collect(shot(141, typed=143) + shot(143, typed=141)),
                         [("footsteps", list(range(8))), ("footsteps", list(range(8, 16)))])
        self.assertEqual(self.collect(shot(16385), {None: {16385}}), [("footsteps", list(range(8)))])

    def test_rejectable_short_overlong_and_renamed_calls_reach_the_reader(self):
        gap = field_row(field_name="Other", packet_id=9)
        rows = shot()
        self.assertEqual(self.collect(rows[:5] + [gap] + rows[5:]), [("footsteps", list(range(5)))])
        self.assertEqual(self.collect(rows + [dict(rows[-1], field_name=SHOT + ".Extra")]),
                         [("footsteps", list(range(9)))])
        self.assertEqual(self.collect(shot(group_path="Other")), [("footsteps", list(range(8)))])
        self.assertEqual(self.collect(shot(field_name=SHOT + ".Other")), [("footsteps", list(range(8)))])
        renamed = shot(field_name=SHOT + ".Other")
        self.assertEqual(self.collect(shot(143) + renamed), [("footsteps", list(range(8, 16)))])
        self.assertEqual(self.collect(shot() + renamed),
                         [("footsteps", list(range(8))), ("footsteps", list(range(8, 16)))])
        self.assertEqual(self.collect(shot(group_path=P + C, handle=8)), [("footsteps", list(range(8)))])
        self.assertEqual(self.collect(shot(field_name=None)), [("footsteps", list(range(8)))])
        unrelated = dict(rows[0], field_name="Another.EffectContainer", group_path=BASE, handle=4)
        self.assertEqual(self.collect([unrelated]), [])

    def test_grid_endpoints_and_separate_invalid_form_at_adjacent_ordinals(self):
        rows = [*plain(grid()), *plain(grid(valid=False)), *plain(grid(P)), pulse(False)]
        self.assertEqual(self.collect(rows, {}),
                         [("grids", list(range(10))), ("grids", list(range(10, 19))),
                          ("grids", list(range(19, 29))), ("pulses", [29])])
        partial = plain(grid())[:3] + [field_row()] + plain(grid())[3:]
        self.assertEqual(self.collect(partial, {}), [("grids", [0, 1, 2]), ("grids", list(range(4, 11)))])
        rogue = [field_row(handle=h, group_path=g + C) for h, g in ((0, T), (3, T), (1, P), (0, P))]
        self.assertEqual(self.collect(rogue, {}), [("pulses", [0]), ("grids", [1]), ("grids", [2])])
        wrong = [dict(plain(grid())[0], handle=4, group_path="Other"),
                 dict(pulse(), handle=3, group_path="Other")]
        self.assertEqual(self.collect(wrong, {}), [("grids", [0]), ("pulses", [1])])

    def test_footstep_scopes_require_a_real_checkpoint_index_and_net_guid(self):
        root = self.tmp()
        for name in ("checkpoint_index", "net_guid"):
            for alias in (None, 1.0, True, -1, 2**32):
                record = {"checkpoint_index": 1, "net_guid": 141, "path": FOOT, name: alias}
                pq.write_table(pa.Table.from_pylist([record]), root / "checkpoint_net_guids.parquet")
                with self.subTest(name=name, alias=alias), self.assertRaisesRegex(ValueError, name):
                    stream.checkpoints(root)

    def test_missing_checkpoint_scope_cannot_skip_a_known_footstep(self):
        rows = [dict(r, checkpoint_index=None, checkpoint_id="same") for r in shot()]
        with self.assertRaisesRegex(ValueError, "checkpoint_index"):
            self.collect(rows, {2: {141}}, cp=True)

    def test_checkpoint_asset_numbers_do_not_leak_into_a_sibling(self):
        root = self.tmp()
        guids = [{"checkpoint_index": i, "net_guid": g, "path": p}
                 for i, g, p in ((2, 141, FOOT), (4, 143, FOOT), (4, 141, "Another_C"))]
        pq.write_table(pa.Table.from_pylist(guids), root / "checkpoint_net_guids.parquet")
        ids = stream.checkpoints(root)
        self.assertEqual(ids, {2: {141}, 4: {143}})
        rows = [dict(r, checkpoint_index=i, checkpoint_id="repeat")
                for i in (2, 4) for r in shot(141) + shot(143)]
        self.assertEqual(self.collect(rows, ids, cp=True),
                         [("footsteps", list(range(8))), ("footsteps", list(range(24, 32)))])
        pair = [dict(plain(grid())[0], checkpoint_index=i, checkpoint_id="same") for i in (2, 4)]
        self.assertEqual(self.collect(pair, ids, cp=True), [("grids", [0]), ("grids", [1])])
