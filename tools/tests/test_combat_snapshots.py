"""No checkpoint can grant a kill, cover a gap or repair a malformed main write."""
from dataclasses import replace
import json
from types import SimpleNamespace
import unittest

import pyarrow as pa
import pyarrow.parquet as pq

import support
import blind_report_fixtures as blind
import combat_snapshots as saved
from movement_evidence import Actors
import test_combat_actors as identities
import test_combat_reports as reports
from test_extract_effect_phases import BUILD, opened
from wire_fixtures import array, field_row, packed
from test_combat_actors import read, row
from wire_bits import InputError, WireError


KILLS = "AggregateKills"
FIRST = saved.Write(10, 100, 5, 4, 30, 32, KILLS, 1)
SECOND = replace(FIRST, row=18, time_ms=200, packet=8, value=2)
ECHO = replace(FIRST, row=0, packet=0, time_ms=120, channel=3, checkpoint=0)


class CombatSnapshotTests(unittest.TestCase):
    def test_last_physical_write_wins_a_clock_tie(self):
        second = replace(SECOND, time_ms=FIRST.time_ms)
        echo = replace(ECHO, time_ms=FIRST.time_ms, value=2)
        history = saved.History([FIRST, second], [echo])
        self.assertEqual(history.snapshots, (saved.Snapshot(echo, second, None),))
        self.assertTrue(history.snapshots[0].agrees)
        self.assertEqual(list(history.for_counter(30, KILLS)), list(history.snapshots))
        self.assertFalse(list(history.for_counter(30, "AggregateDeaths")))

    def test_prior_component_and_actor_are_independent(self):
        for changes in (dict(component=34), dict(player=90), dict(counter="AggregateAssists"),
                        dict(time_ms=99, value=0)):
            entry, = saved.History([FIRST], [replace(ECHO, **changes)]).snapshots
            self.assertIsNone(entry.prior)
            self.assertIsNone(entry.agrees)

    def test_following_value_is_only_a_diagnostic(self):
        entry, = saved.History([FIRST, SECOND], [replace(ECHO, time_ms=199, value=2)]).snapshots
        self.assertFalse(entry.agrees)
        self.assertEqual(entry.prior, FIRST)
        self.assertEqual(entry.following, SECOND)
        self.assertTrue(entry.next_millisecond)
        early, = saved.History([FIRST], [replace(ECHO, time_ms=99)]).snapshots
        self.assertTrue(early.next_millisecond)
        self.assertIsNone(early.agrees)

    def test_saved_echoes_need_a_strictly_later_clock_and_exact_write(self):
        at_hit = replace(ECHO, checkpoint=1, row=100, time_ms=119)
        after_next = replace(ECHO, checkpoint=2, row=200, time_ms=200, value=2)
        history = saved.History([FIRST, SECOND], [ECHO, at_hit, after_next])
        self.assertEqual([x.saved for x in history.echoes_after(FIRST, 119)], [ECHO])
        self.assertFalse(list(history.echoes_after(FIRST, 120)))
        self.assertFalse(list(history.echoes_after(replace(FIRST, row=9), 110)))

    def test_duplicate_scope_or_out_of_order_writes_cannot_be_compared(self):
        for main, saved_rows in (([FIRST], [ECHO, replace(ECHO, row=1)]),
                                 ([ECHO], []), ([FIRST], [FIRST]),
                                 ([FIRST, replace(SECOND, time_ms=99)], []),
                                 ([FIRST, replace(SECOND, packet=3)], []), ([FIRST, FIRST], [])):
            with self.assertRaises(WireError):
                saved.History(main, saved_rows)

    def test_each_checkpoint_requires_exact_opening_schema_and_integer(self):
        roster, _ = read([])
        good = dict(row(30, KILLS, -1), checkpoint_index=5, checkpoint_id="snapshot")
        self.assertEqual(saved._write(roster, 7, good, 5).value, -1)
        for changes in (dict(checkpoint_index=6), dict(checkpoint_id=""), dict(actor_net_guid=90),
                        dict(channel_index=7), dict(object_net_guid=92), dict(object_net_guid=30),
                        dict(handle=3), dict(field_name=None), dict(compatible_checksum=0),
                        dict(bit_count=31), dict(value_i64=0), dict(value_bool=True)):
            with self.subTest(case=next(iter(changes))), self.assertRaises(WireError):
                saved._write(roster, 7, dict(good, **changes), 5)

    def test_same_label_cannot_share_a_registry(self):
        good = dict(row(30, KILLS, 1), checkpoint_index=5, checkpoint_id="again")
        roster, _ = read([])
        other, _ = read([], registry={32: ("BasicCombatStatsComponent", 90)})
        self.assertEqual(saved._write(roster, 0, good, 5).value, 1)
        with self.assertRaises(WireError):
            saved._write(other, 1, dict(good, checkpoint_index=6), 6)


def snapshot(row, index=1):
    return dict(row, checkpoint_index=index, checkpoint_id="again")


def roster(path, fields):
    return SimpleNamespace(build=BUILD, actors=Actors([opened(2, path)]),
                           declared={path: fields}, registry={}, states=set())


def entry(path, fields, h, bits, raw, **values):
    name, crc = fields[h]
    return field_row(actor_net_guid=2, channel_index=2, packet_id=5, time_ms=100, group_path=path,
                     handle=h, field_name=name, compatible_checksum=crc, bit_count=bits, raw_bits=raw,
                     checkpoint_index=1, checkpoint_id="again", **values)


class SavedProperties(support.TempDirTestCase):
    def test_coverage_includes_empty_populations_without_reassigning_an_index(self):
        def bounds(indices, size):
            return saved._ranges(pa.array(indices, type=pa.uint32()), 4, size)

        fields = bounds([0, 0, 2], 3)
        self.assertEqual(fields, [range(2), range(2, 2), range(2, 3), range(3, 3)])
        self.assertEqual(bounds([], 0), [range(0)] * 4)
        for src, count in (([1], 2), ([0, 1, 0], 3), ([2, 1], 2), ([4], 1), ([None], 1), ([1], True)):
            with self.assertRaises(WireError):
                bounds(src, count)

    def export(self, bad=None):
        out = blind.fixture(self.tmp())
        blind.checkpoint(out, bad=bad)
        path = out / "manifest.json"
        manifest = json.loads(path.read_bytes())
        with pq.ParquetFile(out / "checkpoint_fields.parquet") as fields:
            rows = fields.metadata.num_rows
        manifest["quality"] = {"checkpoints": dict(checkpoint_chunks=1, checkpoint_field_rows=rows,
                                                   checkpoint_actor_rows_written=1,
                                                   checkpoint_frame_non_finite_times=0)}
        path.write_text(json.dumps(manifest), encoding="utf-8")
        return out

    def test_selected_arrays_keep_the_global_parent_and_do_not_prove_a_departure(self):
        out = self.export()
        selection = saved.Selection(blinds=True)
        data = saved.review(out, selection)
        cp, = data.checkpoints
        self.assertIs(data.checkpoint(0), cp)
        self.assertIs(data.for_field(cp.fields.stop - 1), cp)
        self.assertIsNone(data.checkpoint(-1))
        self.assertIsNone(data.for_field(-1))
        self.assertIsNone(data.for_field(cp.fields.stop))
        self.assertIsNone(cp.reports)
        self.assertIsNone(cp.phases)
        self.assertEqual(cp.actors, range(1))
        update, = cp.blinds.updates
        self.assertEqual(update.position.row, cp.fields.stop - 1)
        value, = update.slots
        self.assertEqual((value.blind_id, value.initial_duration, value.causing_actor), (3, .75, 0))
        self.assertFalse(cp.blinds.refused)
        self.assertEqual(saved.review(out).checkpoint(0).blinds, cp.blinds)
        empty = saved.review(out, saved.Selection()).checkpoint(0)
        self.assertIsNone(empty.blinds)
        self.assertEqual(empty.fields, cp.fields)

    def test_invalid_blind_windows_are_local(self):
        cp = saved.review(self.export("bits")).checkpoint(0)
        self.assertEqual(cp.blinds.updates, ())
        self.assertEqual(cp.blinds.refused, (cp.fields.stop - 1,))
        self.assertEqual(cp.reports.windows, ())
        self.assertEqual(cp.rewards.slots, ())
        self.assertEqual(cp.streaks.observations, ())

    def test_label_disagreement_across_tables_rejects_the_whole_join(self):
        out = self.export()
        path = out / "checkpoint_actors.parquet"
        table = support.read_parquet(path)
        table = table.set_column(table.schema.get_field_index("checkpoint_id"), "checkpoint_id", [["other"]])
        pq.write_table(table, path)
        with self.assertRaises(InputError):
            saved.review(out)

    def test_manifest_totals_and_nonfinite_clocks_cannot_be_ignored(self):
        out = self.export()
        path = out / "manifest.json"
        data = json.loads(path.read_bytes())
        for key in ("checkpoint_field_rows", "checkpoint_actor_rows_written", "checkpoint_frame_non_finite_times"):
            values = data["quality"]["checkpoints"]
            values[key] += 1
            path.write_text(json.dumps(data), encoding="utf-8")
            with self.assertRaises(WireError):
                saved.review(out)
            values[key] -= 1

    def test_saved_interactions_require_prior_identity_and_common_controller(self):
        rows = reports.fixture(assist=3)
        identity = [identities.row(30, "Owner", 150), identities.row(40, "Owner", 150),
                    identities.row(90, "UniqueId", reports.SUBJECT)]
        decl = saved.Declarations(identities.declarations() | reports.declaration(False))
        for data, reporter, peer in ((identity + rows, 30, 90), (rows + identity, None, None),
                                     (identity + [identities.row(40, "Owner", 152)] + rows, None, 90)):
            r = saved.Roster(reports.BUILD, decl.members, {}, Actors(identities.ACTORS))
            records = list(enumerate(map(snapshot, data), 75))
            cp = saved._checkpoint(saved.Selection(reports=True), 1, range(75, 75 + len(data)),
                                   range(len(identities.ACTORS)), decl, r, records)
            w, = cp.reports.windows
            pair, = w.pairs
            self.assertEqual((w.reporter, pair.participant), (reporter, peer))
            self.assertEqual((pair.dealt_regions, pair.received_regions), (1, 0))
            self.assertEqual((pair.assist_type[1], pair.killer[1]), (3, 30))
            self.assertEqual(w.position.row, w.fields.stop - 1)

    def test_saved_zero_and_an_omitted_inherited_reward_word_are_different(self):
        u = saved.rewards
        fields = dict(enumerate(u.MEMBERS, 18))
        r = roster(u.OEPI, fields)

        def reward(handle, value):
            raw, width = array([(0, [(handle, 32, value.to_bytes(4, "little"))])])
            return entry(u.OEPI, fields, 18, width, raw)

        rows = [(2, reward(24, 0)), (3, reward(19, 7))]
        slots, streaks = saved._economy(saved.Selection(rewards=True), r, rows)
        self.assertIsNone(streaks)
        self.assertEqual((slots.transmitted_words, slots.zero_words), (2, 1))
        first, second = slots.slots
        self.assertEqual((first.position.row, first.transmitted_word(5)), (2, 0))
        self.assertIsNone(first.transmitted_word(-1))
        self.assertIsNone(first.transmitted_word(9))
        self.assertEqual(second.words[5], 0)
        self.assertIsNone(second.transmitted_word(5))
        self.assertEqual(second.transmitted_word(0), 7)
        self.assertFalse(list(slots.for_player(8)))
        self.assertFalse(hasattr(first, "amount"))
        next_slots, _ = saved._economy(saved.Selection(rewards=True), r, rows[1:])
        self.assertIsNone(next_slots.slots[0].words[5])

    def test_invalid_saved_targets_do_not_replace_an_explicit_clear(self):
        path = saved.items.PASSIVE
        fields = {61: ("PulledEquippable", 3530381729)}
        r = roster(path, fields)
        good = entry(path, fields, 61, 8, packed(0), value_i64=0)
        for changes in (dict(channel_index=4), dict(object_net_guid=6), dict(field_name="UsableTarget"),
                        dict(raw_bits=packed(3), value_i64=3), dict(value_i64=4), dict(bit_count=7)):
            result = saved._targets(r, [(10, good), (11, dict(good, **changes))])
            self.assertFalse(result.origins)
            self.assertEqual(result.pulled_writes, (saved.Target(saved.Position.read(10, good), 0),))
            self.assertEqual(result.refused, (11,))

    def test_simultaneous_saved_flags_are_properties_without_a_cast_or_stop(self):
        path = saved.phases.levitation.ABILITY
        fields = saved.phases.levitation.MEMBERS[path]
        r = roster(path, {h: (name, crc) for name, (h, crc) in fields.items()})
        rows = [(h, entry(path, r.declared[path], h, 1, bytes([1]), value_bool=True)) for h in (60, 61)]
        values = saved._phases(1, r, rows)
        self.assertEqual([(v.role, v.value) for v in values.readings],
                         [("ProjectileStopped", True), ("ProjectileThrown", True)])
        self.assertFalse(hasattr(values, "transitions"))
        self.assertEqual(len(saved._phases(2, r, rows).refused), 2)
        for change in (dict(bit_count=2), dict(value_bool=False), dict(compatible_checksum=1),
                       dict(object_net_guid=4), dict(channel_index=5)):
            refused = saved._phases(1, r, [(60, dict(rows[0][1], **change))])
            self.assertFalse(refused.readings)
            self.assertEqual(len(refused.refused), 1)
        with self.assertRaises(InputError):
            saved._phases(1, r, [(60, dict(rows[0][1], object_net_guid=2))])


class SnapshotPairs(unittest.TestCase):
    @staticmethod
    def evidence(*later, time=120):
        decl = saved.Declarations(identities.declarations() | reports.declaration(False))
        roster = saved.Roster(reports.BUILD, decl.members, {}, Actors(identities.ACTORS))
        data = reports.fixture() + [row(30, "Owner", 150, time, 14), row(40, "Owner", 150, time, 14),
                                    row(90, "UniqueId", reports.SUBJECT, time, 14), *later]
        records = list(enumerate((snapshot(r, 0) for r in data), 75))
        select = saved.Selection(reports=True)
        cp = saved._checkpoint(select, 0, range(75, 75 + len(data)), range(len(identities.ACTORS)),
                               decl, roster, records)
        main = saved.combat_evidence.Interaction(99, 90, 2, 30, 90, 1, (40, 42, 0, 0, 0, 24),
                                                None, None, {"type": 3}, ())
        return saved.Saved(select, (cp,)), main

    def test_later_identity_confirms_the_slot_without_repairing_prior_evidence(self):
        history, main = self.evidence()
        (index, w, p), = history.pairs_for(main)
        self.assertEqual(index, 0)
        self.assertIsNone(p.participant)
        self.assertIsNone(w.reporter)
        self.assertEqual(p.same_time_participant, saved.Identity(90, w.fields.stop + 2))
        self.assertEqual(w.same_time_reporter, saved.Ownership(30, 150, w.fields.stop + 1, w.fields.stop))
        self.assertEqual((p.assist_type[1], p.killer[1]), (0, 0))
        self.assertEqual(main.assist, {"type": 3})

    def test_same_clock_and_unique_reverse_ownership_and_account_are_required(self):
        for time, extra in ((121, []), (120, [row(200, "Owner", 150, 120, 15)]),
                            (120, [row(200, "UniqueId", reports.SUBJECT, 120, 15)])):
            history, main = self.evidence(*extra, time=time)
            self.assertFalse(list(history.pairs_for(main)))

    def test_repeated_and_malformed_writes_invalidate_the_affected_role_only(self):
        for actor, key, value in ((90, "UniqueId", reports.SUBJECT), (40, "Owner", 150), (30, "Owner", 150)):
            duplicate = row(actor, key, value, 120, 15)
            for extra in (duplicate, dict(duplicate, compatible_checksum=None)):
                history, main = self.evidence(extra)
                self.assertFalse(list(history.pairs_for(main)))
                w, = history.checkpoint(0).reports.windows
                self.assertEqual(w.same_time_reporter is not None, actor == 90)
                self.assertEqual(w.pairs[0].same_time_participant is None, actor == 90)

    def test_pair_identity_and_slot_are_checked_before_comparing_values(self):
        history, main = self.evidence()
        cp, = history.checkpoints
        w, = cp.reports.windows
        p, = w.pairs
        for windows in ((w._replace(reporter=200),), (w._replace(pairs=(p._replace(participant=200),)),),
                        (w, w._replace(reporter=200)), (w._replace(pairs=(p, p._replace(participant=200))),)):
            changed = cp._replace(reports=saved.Reports(windows, ()))
            self.assertFalse(list(history._replace(checkpoints=(changed,)).pairs_for(main)))
        for change in (dict(participant=200), dict(reporter=200), dict(round_number=2),
                       dict(slot=(40, 44, 0, 0, 0, 24)), dict(slot=(40, 42, 1, 0, 0, 24))):
            self.assertFalse(list(history.pairs_for(replace(main, **change))))


class SavedBombEvidence(unittest.TestCase):
    @staticmethod
    def records():
        import struct
        import test_spike_calls as sample

        path = sample.BOMB
        handles = {15: ("TimeRemainingToExplode", 513457490), **sample.DECL[path]}
        r = roster(path, handles)
        clock = entry(path, handles, 15, 64, struct.pack("<d", 5.5), value_f64=5.5)
        rows = [clock]
        for raw, value in sample.properties():
            if raw["group_path"] != path or raw["handle"] == 16:
                continue
            if (raw["handle"] == 19 and value) or (raw["handle"] == 18 and not value):
                continue
            column = {int: "value_i64", bool: "value_bool", float: "value_f64"}[type(value)]
            rows.append(entry(path, handles, raw["handle"], raw["bit_count"], raw["raw_bits"], **{column: value}))
        return r, rows

    def test_clock_and_defuse_properties_do_not_create_an_attempt_or_use_commands(self):
        r, rows = self.records()
        result = saved._spike(r, enumerate(rows, 30))
        self.assertEqual(result.refused, ())
        self.assertEqual([w.value for w in result.writes], [True, 2, 0, 3.46875, 2])
        self.assertEqual([w.row for w in result.writes], [31, 32, 33, 34, 35])
        self.assertEqual(result.clocks[0].remaining_s, 5.5)
        self.assertEqual(result.clocks[0].row, 30)
        self.assertFalse(hasattr(result, "windows"))
        raw = [dict(w, value_f64=None, value_bool=None, value_i64=None) for w in rows]
        raw.append(dict(rows[0], group_path=saved.spike_clock.CACHE, handle=1))
        self.assertEqual(saved._spike(r, enumerate(raw, 30)), result)

    def test_refuse_bad_payload_width_declaration_and_overlay_without_losing_next_clock(self):
        import struct
        r, rows = self.records()
        bad = []
        for w in rows:
            bad.extend((dict(w, bit_count=w["bit_count"] - 1), dict(w, compatible_checksum=None),
                        dict(w, value_f64=None, value_bool=None, value_i64=None, value_str="unrelated")))
        bad.append(dict(rows[0], raw_bits=struct.pack("<d", 0.), value_f64=-0.))
        bad.append(dict(rows[2], raw_bits=bytes([3]), value_i64=None))
        bad.append(dict(rows[4], raw_bits=struct.pack("<d", float("inf")), value_f64=None))
        result = saved._spike(r, enumerate(bad + rows[:1]))
        self.assertFalse(result.writes)
        self.assertEqual(result.refused, tuple(range(len(bad))))
        self.assertEqual(result.clocks[0].row, len(bad))
