"""Synthetic AllPlayersObfuscatedPlayerInformation parent windows."""
from __future__ import annotations

import contextlib
import io
import struct
import unittest

import support  # noqa: F401  (puts tools/ on sys.path)
import connection_windows
from connection_windows import decode
from wire_bits import WireError
from wire_fixtures import BitWriter

BASE_PARENTS = (26, 29)
OWNER_PARENTS = (47, 50)
OWNER_ROUTES = ((1, 2, 3), (2,), (3,), (2, 3))
BASE_ROUTES = OWNER_ROUTES + ((1,), (1, 3))
ONE, TWO = ("-".join(c * n for n in (8, 4, 4, 4, 12)) for c in "ab")
KEYS = {"index", "subject", "afk", "status"}


def fstring(value):
    return struct.pack("<i", len(value) + 1) + value.encode("ascii") + b"\0"


def account(value=ONE, prefix=248, subsystem="Riot"):
    return bytes([prefix]) + fstring(subsystem) + fstring(value)


def member(parent, offset, *, subject=ONE, afk=1, status=4):
    if offset == 1:
        return parent + 1, 408, account(subject)
    if offset == 2:
        return parent + 2, 1, bytes([afk])
    return parent + 3, 3, bytes([status])


def entry(parent, index, route, **values):
    return index, [member(parent, offset, **values) for offset in route]


def window(capacity, elements):
    out = BitWriter().packed(capacity)
    for index, members in elements:
        out.packed(index + 1)
        for handle, width, payload in members:
            out.packed(handle + 1).packed(width).raw(payload, width)
        out.packed(0)
    return out.packed(0).to_bytes()


def nonminimal(value):
    return bytes([((value & 127) << 1) | 1, 0])


def wire_failure(test, operation, reason, *args):
    with test.assertRaises(WireError) as raised:
        operation(*args)
    message = str(raised.exception)
    test.assertEqual(message, reason)
    return message


def assert_reason(test, raw, bits, parent, reason):
    wire_failure(test, decode, reason, raw, bits, parent)


class DecodeTests(unittest.TestCase):
    def test_eleven_players_require_distinct_verified_roster_and_exact_scope(self):
        branch = "++Ares-Core+release-13.02"
        read = connection_windows.decode_with_roster
        roster = tuple(digit + ONE[1:] for digit in "abcdef01234")
        for parent, capacity in ((29, 11), (47, 6)):
            last = entry(parent, capacity - 1, (1, 2, 3), afk=0)
            raw = window(capacity, [last])
            assert_reason(self, *raw, parent, "capacity")
            self.assertEqual(read(*raw, parent, branch, roster)[1][0]["subject"], ONE)
            later = "++Ares-Core+release-13.05"
            self.assertEqual(read(*raw, parent, later, roster), read(*raw, parent, branch, roster))
            for invalid in (roster[1:], roster + (ONE,), roster[:-1] + (ONE,), None,
                            roster[1:] + ("9" + ONE[1:],), roster[:-1] + ("x",),
                            roster[:-1] + (None,), roster[:-1] + (ONE.upper(),)):
                with self.assertRaises(WireError):
                    read(*raw, parent, branch, invalid)
            for build in ("13.02", "++Ares-Core+release-13.04"):
                with self.assertRaises(WireError):
                    read(*raw, parent, build, roster)
            duplicate = [entry(parent, 0, (1, 2, 3)), last]
            with self.assertRaises(WireError):
                read(*window(capacity, duplicate), parent, branch, roster)
            sparse = entry(parent, 0, (3,))
            self.assertEqual(read(*window(capacity, [sparse]), parent, branch, roster)[1][0]["subject"], None)
            with self.assertRaises(WireError):
                read(*window(capacity + 1, [sparse]), parent, branch, roster)
        for parent in (26, 50):
            with self.assertRaises(WireError):
                read(*window(1, [entry(parent, 0, (3,))]), parent, branch, roster)

    def test_observer_capacity_requires_independent_identity_and_scope(self):
        branch = "++Ares-Core+release-13.04"
        read = connection_windows.decode_with_observer
        for parent, capacity in ((29, 11), (47, 6)):
            earlier = entry(parent, 0, (1, 2, 3), subject=TWO)
            end = entry(parent, capacity - 1, (1, 2, 3), afk=0)
            raw = window(capacity, [earlier, end])
            assert_reason(self, *raw, parent, "capacity")
            self.assertEqual(read(*raw, parent, branch, ONE)[1][1]["subject"], ONE)
            sparse = window(capacity, [entry(parent, 0, (3,))])
            self.assertEqual(read(*sparse, parent, branch, ONE)[1][0]["subject"], None)
            for invalid in ("", "sensitive", ONE.upper(), ONE + "0", ONE[:-1] + chr(128), None):
                with self.assertRaises(WireError):
                    read(*sparse, parent, branch, invalid)
            for build, identifier in ((branch, TWO), (branch, None), (branch, "sensitive"), ("13.04", ONE),
                                      (branch[:-1] + "5", ONE)):
                with self.assertRaises(WireError):
                    read(*raw, parent, build, identifier)
            for last in (entry(parent, capacity - 1, (3,)),
                         entry(parent, capacity - 1, (1, 2, 3), afk=1),
                         entry(parent, capacity - 1, (1, 2, 3), subject=TWO, afk=0),
                         entry(parent, capacity - 1, (1, 2, 3), afk=0, status=1)):
                with self.assertRaises(WireError):
                    read(*window(capacity, [last]), parent, branch, ONE)
            status_three = window(capacity, [entry(parent, capacity - 1, (1, 2, 3), afk=0, status=3)])
            if parent == 47:
                self.assertEqual(read(*status_three, parent, branch, ONE)[1][0]["status"], 3)
            else:
                with self.assertRaises(WireError):
                    read(*status_three, parent, branch, ONE)
            with self.assertRaises(WireError):
                read(*window(capacity + 1, [earlier]), parent, branch, ONE)
            with self.assertRaises(WireError):
                read(*window(capacity, [entry(parent, 0, (1, 2, 3), afk=0)]), parent, branch, ONE)
        for parent in (26, 50):
            with self.assertRaises(WireError):
                read(*window(1, [entry(parent, 0, (3,))]), parent, branch, ONE)

    def test_accepts_every_measured_route_with_omission_as_none(self):
        for parent in BASE_PARENTS:
            for route in BASE_ROUTES:
                with self.subTest(parent=parent, route=route):
                    capacity, changes = decode(
                        *window(1, [entry(parent, 0, route, subject=TWO, afk=0, status=3)]), parent)
                    self.assertEqual(capacity, 1)
                    self.assertEqual(len(changes), 1)
                    change = changes[0]
                    self.assertEqual(set(change), KEYS)
                    self.assertEqual(change["index"], 0)
                    self.assertEqual(change["subject"], TWO if 1 in route else None)
                    self.assertEqual(change["afk"], False if 2 in route else None)
                    self.assertEqual(change["status"], 3 if 3 in route else None)
        for parent in OWNER_PARENTS:
            for route in OWNER_ROUTES:
                with self.subTest(parent=parent, route=route):
                    capacity, changes = decode(*window(1, [entry(parent, 0, route)]), parent)
                    self.assertEqual((capacity, len(changes)), (1, 1))
            for route in ((1,), (1, 3)):
                with self.subTest(parent=parent, rejected=route):
                    assert_reason(self, *window(1, [entry(parent, 0, route)]), parent, "route")

    def test_returns_changes_in_wire_order_and_preserves_capacity(self):
        raw, bits = window(3, [entry(47, 0, (2,), afk=1),
                               entry(47, 2, (1, 2, 3), subject=ONE, afk=0, status=4)])
        capacity, changes = decode(raw, bits, 47)
        self.assertEqual(capacity, 3)
        self.assertEqual(changes, [
            {"index": 0, "subject": None, "afk": True, "status": None},
            {"index": 2, "subject": ONE, "afk": False, "status": 4},
        ])
        self.assertIs(type(changes[0]["afk"]), bool)
        self.assertIs(type(changes[1]["status"]), int)
        self.assertEqual([change["index"] for change in changes], [0, 2])

    def test_an_invalid_first_change_invalidates_the_whole_parent(self):
        for parent in (26, *OWNER_PARENTS):
            for route in (((1, 2),) if parent in BASE_PARENTS else ((1,), (1, 2), (1, 3))):
                with self.subTest(parent=parent, first_route=route):
                    first = entry(parent, 0, route)
                    later = entry(parent, 1, (1, 2, 3), subject=TWO)
                    assert_reason(self, *window(2, [first, later]), parent, "route")
                    assert_reason(self, *window(2, [first]), parent, "route")

    def test_subject_and_afk_with_omitted_status_on_parent_29(self):
        first = entry(29, 0, (1, 2), afk=0)
        later = entry(29, 1, (1, 2, 3), subject=TWO)
        for entries in ([first], [first, later]):
            _, changes = decode(*window(2, entries), 29)
            self.assertEqual(changes[0], dict(index=0, subject=ONE, afk=False, status=None))

    def test_capacity_bounds_and_existing_slots(self):
        for parent, maximum in ((26, 10), (29, 10), (47, 5), (50, 5)):
            with self.subTest(parent=parent, maximum=maximum):
                capacity, changes = decode(
                    *window(maximum, [entry(parent, maximum - 1, (2,))]), parent)
                self.assertEqual((capacity, changes[0]["index"]), (maximum, maximum - 1))
                assert_reason(self, *window(maximum + 1, [entry(parent, 0, (2,))]),
                              parent, "capacity")
        assert_reason(self, *window(0, []), 26, "capacity")
        assert_reason(self, *window(1, [entry(47, 1, (2,))]), 47, "array")

    def test_rejects_empty_arrays_and_empty_elements(self):
        assert_reason(self, *window(1, []), 47, "empty")
        assert_reason(self, *window(2, [entry(47, 0, ())]), 47, "empty")
        raw, bits = window(2, [entry(47, 0, ()), entry(47, 1, (2,))])
        assert_reason(self, raw, bits, 47, "empty")
        raw, bits = window(2, [entry(47, 0, (2,)), entry(47, 1, ())])
        assert_reason(self, raw, bits, 47, "empty")

    def test_rejects_reversed_indices_and_handles(self):
        raw, bits = window(2, [entry(47, 1, (2,)), entry(47, 0, (2,))])
        assert_reason(self, raw, bits, 47, "order")
        raw, bits = window(1, [entry(47, 0, (2, 1))])
        assert_reason(self, raw, bits, 47, "order")

    def test_rejects_duplicate_unknown_and_missing_members(self):
        parent = 47
        raw, bits = window(1, [entry(parent, 0, (2, 2))])
        assert_reason(self, raw, bits, parent, "array")
        raw, bits = window(1, [(0, [(parent + 4, 1, b"\x01")])])
        assert_reason(self, raw, bits, parent, "array")
        raw, bits = window(1, [(0, [(parent, 1, b"\x01")])])
        assert_reason(self, raw, bits, parent, "array")
        raw, bits = window(1, [(0, [(parent + 2, 0, b"")])])
        # Presence is valid at the array layer, but this member needs a value.
        assert_reason(self, raw, bits, parent, "width")
        for bad_parent in (-1, 0, 25, 27, 28, 30, 46, 48, 49, 51, None, "47", 47.0, True):
            with self.subTest(parent=bad_parent):
                assert_reason(self, *window(1, [entry(47, 0, (2,))]), bad_parent, "parent")

    def test_rejects_nonminimal_packed_fields_and_canonical_framing(self):
        parent = 47
        handle = parent + 2
        cases = (
            BitWriter().raw(nonminimal(1), 16).packed(1).packed(handle + 1).packed(1)
            .write(1, 1).packed(0).packed(0),
            BitWriter().packed(1).raw(nonminimal(1), 16).packed(handle + 1).packed(1)
            .write(1, 1).packed(0).packed(0),
            BitWriter().packed(1).packed(1).raw(nonminimal(handle + 1), 16).packed(1)
            .write(1, 1).packed(0).packed(0),
            BitWriter().packed(1).packed(1).packed(handle + 1).raw(nonminimal(1), 16)
            .write(1, 1).packed(0).packed(0),
        )
        for writer in cases:
            with self.subTest(writer=writer):
                assert_reason(self, *writer.to_bytes(), parent, "nonminimal_packed")

        raw, bits = window(1, [entry(parent, 0, (2,))])
        self.assertEqual(bits % 8, 1)
        padded = bytes([raw[-1] | 0x80]) if len(raw) == 1 else raw[:-1] + bytes([raw[-1] | 0x80])
        assert_reason(self, padded, bits, parent, "array_padding")
        assert_reason(self, raw, bits + 1, parent, "array")
        assert_reason(self, raw + b"\0", bits + 8, parent, "array")
        assert_reason(self, raw + b"\0", bits, parent, "array")
        assert_reason(self, raw, bits + 8, parent, "array")

        for bad_raw, bad_bits in ((raw, True), (raw, 0), (raw, -1), (raw, str(bits))):
            with self.subTest(raw=bad_raw, bits=bad_bits):
                assert_reason(self, bad_raw, bad_bits, parent, "array")
        for value in (None, bytearray(raw), memoryview(raw), 1, [1], "invalid"):
            assert_reason(self, value, bits, parent, "invalid_window")

    def test_rejects_wrong_widths_type_confusion_and_overruns(self):
        parent = 47
        subject, afk, status = parent + 1, parent + 2, parent + 3
        cases = (
            (subject, 400, account()[:50]),
            (afk, 3, b"\x04"),
            (status, 1, b"\x01"),
            (status, 8, b"\x04"),
            (afk, 408, account()),
            (status, 408, account()),
            (subject, 1, b"\x01"),
            (subject, 3, b"\x04"),
        )
        for handle, width, payload in cases:
            with self.subTest(handle=handle, width=width):
                raw, bits = window(1, [(0, [(handle, width, payload)])])
                assert_reason(self, raw, bits, parent, "width")
        for bad in (account(prefix=7), account(subsystem="Steam"), b"\x00" * 51,
                    account(ONE[:-1] + "Z"),
                    account(ONE.upper())):
            with self.subTest(bad=bad[:2]):
                raw, bits = window(1, [(0, [(27, 408, bad)])])
                with self.assertRaises(WireError):
                    decode(raw, bits, 26)

        writer = (BitWriter().packed(1).packed(1).packed(afk + 1).packed(408)
                  .write(0, 8).packed(0).packed(0))
        assert_reason(self, *writer.to_bytes(), parent, "payload_overrun")
        writer = BitWriter().packed(1).packed(1).packed(afk + 1)
        assert_reason(self, *writer.to_bytes(), parent, "truncated")

    def test_status_codes_are_returned_as_raw_integers(self):
        for code in range(1, 5):
            with self.subTest(code=code):
                _, changes = decode(*window(1, [entry(47, 0, (3,), status=code)]), 47)
                self.assertEqual(changes[0]["status"], code)
                self.assertIs(type(changes[0]["status"]), int)

    def test_unmeasured_status_rejects_the_entire_batch(self):
        for parent in BASE_PARENTS + OWNER_PARENTS:
            for code in (0, 5, 6, 7):
                with self.subTest(parent=parent, code=code):
                    entries = [entry(parent, 0, (1, 2, 3)), entry(parent, 1, (3,), status=code)]
                    assert_reason(self, *window(2, entries), parent, "status")

    def test_does_not_print_or_leak_identifiers_in_errors(self):
        out, err = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            decode(*window(1, [entry(26, 0, (1,), subject=ONE)]), 26)
            raw, bits = window(1, [(0, [(27, 408, account(ONE[:-1] + "Z"))])])
            with self.assertRaises(WireError) as raised:
                decode(raw, bits, 26)
        self.assertEqual((out.getvalue(), err.getvalue()), ("", ""))
        self.assertNotIn(ONE[:-1], str(raised.exception))


if __name__ == "__main__":
    unittest.main()
