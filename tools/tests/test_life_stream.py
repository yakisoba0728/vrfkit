"""Physical call boundaries, header candidates and independent checkpoint state."""
from __future__ import annotations

import pyarrow as pa
import pyarrow.parquet as pq

import support
from life_fixtures import PS, edit, reset, revive, roster
import life_stream as stream
from temporary_fixtures import DIRECT, fixture, make
from wire_bits import InputError
from wire_fixtures import FIELD_SCHEMA, field_row, packed


def write(root, rows):
    pq.write_table(pa.Table.from_pylist(rows, schema=FIELD_SCHEMA), root/"fields.parquet", row_group_size=3)


def body_calls():
    # Actual history is read from the stream. No test-only prior writes.
    r = roster()
    r.history.clear()
    r.declared[PS] = {198: ("SpawnedCharacter", 1413303948)}
    rows = []
    for a, state in ((80, 10), (300, 140)):
        opening = r.actors.opens[a]
        path = opening["class_path"]
        r.declared[path] = {14: ("PlayerState", 3964024390)}
        for group, guid, other, handle in ((path, a, state, 14), (PS, state, a, 198)):
            name, crc = r.declared[group][handle]
            raw = packed(other)
            rows.append(field_row(actor_net_guid=guid, group_path=group, field_name=name, time_ms=100,
                                  packet_id=5, channel_index=r.actors.opens[guid]["channel_index"], handle=handle,
                                  compatible_checksum=crc, raw_bits=raw, bit_count=8*len(raw), value_i64=other))
    return r, rows


class LifeStream(support.TempDirTestCase):
    def test_missing_clock_cannot_enter_history_or_pending_calls(self):
        for key in ("time_ms", "packet_id"):
            for call in (False, True):
                with self.subTest(key=key, call=call):
                    r, rows = body_calls()
                    root = self.tmp()
                    bad = dict(reset()[0][1] if call else rows[0], **{key: None})
                    write(root, [field_row(field_name="other"), bad])
                    log = stream.Stream(r)
                    with self.assertRaisesRegex(InputError, key):
                        list(log.references(root))
                    self.assertFalse(log.rows)
                    self.assertFalse(r.history)

    def test_adjacent_resets_raises_and_hidden_physical_gap(self):
        r, rows = body_calls()
        root = self.tmp()
        a = [z for i, z in reset()]
        b = [z for i, z in revive()]
        write(root, rows + a + a + b + a[:2] + [field_row(field_name="different")] + a[2:])
        log = stream.Stream(r)
        history = list(log.references(root))
        self.assertEqual(len(history), 4)
        seen = list(log.calls())
        self.assertEqual([(x["first_row_ordinal"], x["last_row_ordinal"]) for x in seen],
                         [(4, 7), (8, 11), (12, 15), (16, 17), (19, 20)])
        self.assertEqual([x["status"] == "decoded" for x in seen], [True]*3+[False]*2)
        self.assertEqual(log.invalid_from, 16)
        self.assertEqual(seen[0]["windows"][0]["raw_bits_hex"], packed(300).hex())
        self.assertNotIn("raw_bits_hex", seen[-1]["windows"][0])

    def test_name_or_route_alone_reaches_reader(self):
        r, rows = body_calls()
        root = self.tmp()
        a = [dict(z, field_name="unknown") for i, z in reset()]
        b = [dict(z, group_path="unknown") for i, z in reset()]
        write(root, rows+a+b)
        log = stream.Stream(r)
        list(log.references(root))
        seen = list(log.calls())
        self.assertEqual(sum(len(x["windows"]) for x in seen), 8)
        self.assertTrue(all(x["status"] != "decoded" for x in seen))
        self.assertEqual(log.invalid_from, 4)

    def test_optional_dealer_is_part_of_the_following_down(self):
        r = fixture(DIRECT)
        seq = []
        for dealer in (False, True, True, False):
            seq.extend(make(r, DIRECT, dealer, first=25+len(seq)))
        st = stream.Stream(r)
        st.rows.extend(seq)
        events = list(st.calls())
        self.assertEqual([bool(e["dealer"]) for e in events], [False, True, True, False])
        self.assertIsNone(st.invalid_from)

    def test_no_stale_actor_after_bad_reference_or_fake_name(self):
        for changed in (dict(value_i64=10), dict(compatible_checksum=1), dict(field_name="typo")):
            r, rows = body_calls()
            root = self.tmp()
            write(root, rows+[dict(rows[2], **changed)]+[z for i, z in reset()])
            st = stream.Stream(r)
            history = list(st.references(root))
            self.assertNotEqual(history[-1]["status"], "decoded")
            self.assertNotEqual(next(st.calls())["status"], "decoded")

    def test_failed_raises_do_not_invalidate_reset_rank(self):
        r = roster()
        st = stream.Stream(r)
        st.rows.extend(edit(revive(), 0, compatible_checksum=4))
        self.assertNotEqual(next(st.calls())["status"], "decoded")
        self.assertIsNone(st.invalid_from)

    def test_incomplete_next_function_does_not_corrupt_the_previous_call(self):
        st = stream.Stream(roster())
        st.rows.extend(reset())
        st.rows.extend(revive(first=28)[1:])
        self.assertEqual([x["status"] for x in st.calls()], ["decoded", "effect_missing_parameter"])
        self.assertIsNone(st.invalid_from)
