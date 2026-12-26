"""Synthetic child-row agreement for AllPlayersObfuscatedPlayerInformation."""
from __future__ import annotations

import contextlib
import io
import unittest

import support  # noqa: F401  (puts tools/ on sys.path)
import connection_children
from connection_children import verify
import test_connection_windows as windows
from wire_bits import WireError
from wire_fixtures import field_row

FIELD = connection_children.FIELD
GROUP = connection_children.GROUP
PARENT_DEFAULTS = {
    "time_ms": 100,
    "packet_id": 7,
    "channel_index": 3,
    "actor_net_guid": 42,
    "object_net_guid": None,
    "group_path": GROUP,
    "handle": 47,
    "field_name": FIELD,
    "compatible_checksum": 1349268968,
}


def canonical(account):
    return '{"prefix":248,"type":"Riot","id":"' + account + '"}'


def make_children(parent, ordinal, elements, projections=None):
    projections = projections or {}
    leaves = [(index, handle, width, payload)
              for index, members in elements for handle, width, payload in members]
    start = ordinal - len(leaves)
    rows = []
    for position, (index, handle, width, payload) in enumerate(leaves):
        child = field_row(
            time_ms=parent["time_ms"], packet_id=parent["packet_id"],
            channel_index=parent["channel_index"], actor_net_guid=parent["actor_net_guid"],
            object_net_guid=parent["object_net_guid"], group_path=parent["group_path"],
            handle=handle, field_name=f"{FIELD}[{index}].{connection_children.MEMBERS[handle]}",
            compatible_checksum=None, bit_count=width, raw_bits=payload)
        for key in ("checkpoint_index", "checkpoint_id"):
            if key in parent:
                child[key] = parent[key]
        if (index, handle) in projections:
            child.update(projections[(index, handle)])
        rows.append((start + position, child))
    return rows


def case(elements, *, capacity=None, parent_updates=None, projections=None, base=100):
    if capacity is None:
        capacity = max((index for index, _ in elements), default=-1) + 1
    raw, bits = windows.window(capacity, elements)
    parent = field_row(**PARENT_DEFAULTS, raw_bits=raw, bit_count=bits)
    if parent_updates:
        parent.update(parent_updates)
    count = sum(len(members) for _, members in elements)
    ordinal = base + count
    return ordinal, parent, make_children(parent, ordinal, elements, projections)


def unexpanded(handle, group=GROUP):
    raw, bits = windows.window(1, [windows.entry(handle, 0, (2,))])
    updates = {**PARENT_DEFAULTS, "handle": handle, "group_path": group}
    return field_row(**updates, raw_bits=raw, bit_count=bits)


class VerifyTests(unittest.TestCase):
    def assert_reason(self, ordinal, parent, children, reason):
        with self.assertRaises(WireError) as raised:
            verify(ordinal, parent, children)
        self.assertEqual(str(raised.exception), reason)

    def test_accepts_parent_leaf_order_and_returns_child_count(self):
        elements = [windows.entry(47, 0, (1, 2, 3), subject=windows.TWO, afk=0, status=4),
                    windows.entry(47, 2, (2, 3), afk=1, status=1)]
        ordinal, parent, children = case(elements, capacity=3)
        result = verify(ordinal, parent, children)
        self.assertEqual(result, 5)
        self.assertIs(type(result), int)
        self.assertEqual([child["field_name"] for _, child in children], [
            f"{FIELD}[0].SubjectUniqueId", f"{FIELD}[0].bIsAfk",
            f"{FIELD}[0].ConnectionStatus", f"{FIELD}[2].bIsAfk",
            f"{FIELD}[2].ConnectionStatus"])
        sparse = [windows.entry(47, 0, (2,), afk=0)]
        ordinal, parent, children = case(sparse)
        self.assertEqual(verify(ordinal, parent, children), 1)

    def test_rejects_scope_actor_class_and_checkpoint_mismatches(self):
        ordinal, parent, children = case([windows.entry(47, 0, (1, 2, 3))])
        mutations = {
            "time_ms": 101,
            "packet_id": 8,
            "channel_index": 4,
            "actor_net_guid": 43,
            "group_path": "/Script/ShooterGame.Other",
            "object_net_guid": 0,
        }
        for key, value in mutations.items():
            with self.subTest(key=key):
                changed = [(index, dict(child)) for index, child in children]
                changed[0][1][key] = value
                self.assert_reason(ordinal, parent, changed, "child_scope")
        parent["actor_net_guid"] = 1
        children[0][1]["actor_net_guid"] = True
        self.assert_reason(ordinal, parent, children, "child_scope")

        ordinal, parent, children = case(
            [windows.entry(47, 0, (2,))],
            parent_updates={"checkpoint_index": 1, "checkpoint_id": "checkpoint-0"})
        self.assertEqual(verify(ordinal, parent, children), 1)
        for key, value in (("checkpoint_index", 2), ("checkpoint_index", True),
                           ("checkpoint_id", "checkpoint-1"), ("checkpoint_id", None)):
            with self.subTest(key=key, value=value):
                changed = [(index, dict(child)) for index, child in children]
                changed[0][1][key] = value
                self.assert_reason(ordinal, parent, changed, "child_scope")
        for key in ("checkpoint_index", "checkpoint_id"):
            with self.subTest(missing=key):
                changed = [(index, {k: v for k, v in child.items() if k != key})
                           for index, child in children]
                self.assert_reason(ordinal, parent, changed, "child_scope")
        stripped = dict(parent)
        del stripped["checkpoint_index"]
        self.assert_reason(ordinal, stripped, children, "child_scope")

    def test_agreement_on_an_invalid_coordinate_is_insufficient(self):
        for key in ("time_ms", "packet_id", "channel_index", "actor_net_guid", "checkpoint_index"):
            for bad in (-1, 2**32):
                with self.subTest(key=key, bad=bad), self.assertRaises(WireError):
                    updates = {"checkpoint_index": 1, "checkpoint_id": "x", key: bad}
                    verify(*case([windows.entry(47, 0, (2,))], parent_updates=updates))

    def test_rejects_parent_scope_handle_checksum_and_columns(self):
        ordinal, parent, children = case([windows.entry(47, 0, (2,))])
        for key, value, reason in (
            ("group_path", "/Game/Other", "parent_scope"),
            ("field_name", "TrackedRewards", "parent_scope"),
            ("handle", 48, "parent_handle"),
            ("handle", True, "parent_handle"),
            ("handle", 50, "unexpected_children"),
            ("compatible_checksum", 0, "parent_checksum"),
            ("compatible_checksum", True, "parent_checksum"),
            ("object_net_guid", 0, "parent"),
            ("value_i64", 1, "parent_columns"),
            ("value_bool", False, "parent_columns"),
        ):
            with self.subTest(key=key, value=value):
                changed = dict(parent)
                changed[key] = value
                self.assert_reason(ordinal, changed, children, reason)

    def test_rejects_gaps_reordering_missing_and_extra_children(self):
        elements = [windows.entry(47, 0, (1, 2)), windows.entry(47, 1, (2, 3))]
        ordinal, parent, children = case(elements)
        self.assertEqual(verify(ordinal, parent, children), 4)
        gap = [(index, dict(child)) for index, child in children]
        gap[1] = (gap[1][0] + 1, gap[1][1])
        self.assert_reason(ordinal, parent, gap, "child_order")
        reordered = list(reversed(children))
        self.assert_reason(ordinal, parent, reordered, "child_order")
        missing_last = children[:-1]
        self.assert_reason(ordinal, parent, missing_last, "child_order")
        missing_middle = children[:1] + children[2:]
        self.assert_reason(ordinal, parent, missing_middle, "child_order")
        extra = [(children[0][0] - 1, dict(children[0][1]))] + list(children)
        self.assert_reason(ordinal, parent, extra, "child_count")
        short = list(children[:-1])
        self.assert_reason(short[-1][0] + 1, parent, short, "child_count")
        self.assert_reason(ordinal, parent, [], "child_count")
        self.assert_reason(True, parent, children, "ordinal")
        self.assert_reason(-1, parent, children, "ordinal")
        self.assert_reason(0, parent, children, "child_order")
        self.assert_reason(ordinal, parent, None, "children")
        self.assert_reason(ordinal, parent, [(ordinal - 1,)], "child")
        self.assert_reason(ordinal, parent, [(True, {})], "child_index")
        self.assert_reason(ordinal, parent, [(-1, {})], "child_index")
        self.assert_reason(ordinal, parent, [(ordinal - 1, None)], "child")

    def test_rejects_checksum_handle_width_name_payload_and_shape_mutations(self):
        ordinal, parent, children = case([windows.entry(47, 0, (1, 2, 3))])
        mutations = (
            ({"compatible_checksum": 436080552}, "child_checksum"),
            ({"compatible_checksum": 0}, "child_checksum"),
            ({"handle": 49}, "child_handle"),
            ({"handle": True}, "child_handle"),
            ({"bit_count": 407}, "child_width"),
            ({"bit_count": True}, "child_width"),
            ({"field_name": f"{FIELD}[0].bIsAfk"}, "child_name"),
            ({"field_name": None}, "child_name"),
            ({"raw_bits": b"x" * len(children[0][1]["raw_bits"])}, "child_payload"),
            ({"raw_bits": bytearray(children[0][1]["raw_bits"])}, "child_payload"),
            ({"raw_bits": None}, "child_payload"),
        )
        for update, reason in mutations:
            with self.subTest(update=update):
                changed = [(index, dict(child)) for index, child in children]
                changed[0][1].update(update)
                self.assert_reason(ordinal, parent, changed, reason)
        for key in ("raw_bits", "actor_net_guid", "handle"):
            with self.subTest(missing=key):
                changed = [(index, {k: v for k, v in child.items() if k != key})
                           for index, child in children]
                self.assert_reason(ordinal, parent, changed, "child_shape")

        bad_width = [(0, [(48, 407, windows.account()[:51])])]
        ordinal, parent, children = case(bad_width)
        self.assert_reason(ordinal, parent, children, "child_width")

        ordinal, parent, children = case([windows.entry(47, 0, (1, 2, 3), subject=windows.ONE)])
        other_raw, other_bits = windows.window(
            1, [windows.entry(47, 0, (1, 2, 3), subject=windows.TWO)])
        parent["raw_bits"], parent["bit_count"] = other_raw, other_bits
        self.assert_reason(ordinal, parent, children, "child_payload")

        for raw, bits in ((b"\xff", 8), (parent["raw_bits"] + b"\0", parent["bit_count"])):
            with self.subTest(raw=raw, bits=bits):
                changed = dict(parent)
                changed["raw_bits"], changed["bit_count"] = raw, bits
                self.assert_reason(ordinal, changed, children, "parent_window")

    def test_projections_accept_exact_or_omitted_and_reject_confusion(self):
        elements = [windows.entry(47, 0, (1, 2, 3), subject=windows.ONE, afk=1, status=4)]
        ordinal, parent, children = case(elements)
        self.assertEqual(verify(ordinal, parent, children), 3)
        exact = {(0, 48): {"value_str": canonical(windows.ONE)},
                 (0, 49): {"value_bool": True},
                 (0, 50): {"value_i64": 4}}
        ordinal, parent, projected = case(elements, projections=exact)
        self.assertEqual(verify(ordinal, parent, projected), 3)
        partial = {(0, 48): {"value_str": canonical(windows.ONE)}}
        ordinal, parent, projected = case(elements, projections=partial)
        self.assertEqual(verify(ordinal, parent, projected), 3)
        false_afk = [windows.entry(47, 0, (1, 2, 3), subject=windows.ONE, afk=0, status=1)]
        ordinal, parent, projected = case(false_afk, projections={
            (0, 49): {"value_bool": False}, (0, 50): {"value_i64": 1}})
        self.assertEqual(verify(ordinal, parent, projected), 3)

        bad = (
            ((0, 48), {"value_str": canonical(windows.TWO)}, "child_projection"),
            ((0, 48), {"value_str": '{"prefix": 248, "type": "Riot", "id": "' + windows.ONE + '"}'},
             "child_projection"),
            ((0, 48), {"value_str": 1}, "child_projection"),
            ((0, 48), {"value_str": True}, "child_projection"),
            ((0, 48), {"value_i64": 1}, "child_projection"),
            ((0, 48), {"value_bool": True}, "child_projection"),
            ((0, 48), {"value_f64": 1.0}, "child_projection"),
            ((0, 49), {"value_bool": 1}, "child_projection"),
            ((0, 49), {"value_bool": False}, "child_projection"),
            ((0, 49), {"value_i64": 1}, "child_projection"),
            ((0, 49), {"value_str": "true"}, "child_projection"),
            ((0, 50), {"value_i64": True}, "child_projection"),
            ((0, 50), {"value_i64": 5}, "child_projection"),
            ((0, 50), {"value_i64": "4"}, "child_projection"),
            ((0, 50), {"value_bool": True}, "child_projection"),
            ((0, 50), {"value_f64": 4.0}, "child_projection"),
        )
        for key, update, reason in bad:
            with self.subTest(key=key, update=update):
                ordinal, parent, projected = case(elements, projections={key: update})
                self.assert_reason(ordinal, parent, projected, reason)
        malformed = [(0, [(48, 408, b"\x00" * 51)])]
        ordinal, parent, children = case(malformed)
        self.assert_reason(ordinal, parent, children, "child_projection")

    def test_non_expanded_parent_handles_require_no_child_rows(self):
        for handle in (26, 29, 50):
            with self.subTest(handle=handle):
                parent = unexpanded(handle)
                self.assertEqual(verify(1, parent, []), 0)
                self.assert_reason(1, parent, [(0, {})], "unexpected_children")
        replay = "/Game/GameModes/Common/BaseReplayPlayerState.BaseReplayPlayerState_C"
        self.assertEqual(verify(1, unexpanded(29, replay), []), 0)

    def test_noncanonical_header_and_equal_values_with_wrong_types(self):
        ordinal, parent, children = case([windows.entry(47, 0, (3,), status=1)])
        for wrong in (True, 1.0):
            child = dict(children[0][1], value_i64=wrong)
            self.assert_reason(ordinal, parent, [(ordinal - 1, child)], "child_projection")
        raw = windows.nonminimal(1) + parent["raw_bits"][1:]
        bad = dict(parent, bit_count=parent["bit_count"] + 8, raw_bits=raw)
        self.assert_reason(ordinal, bad, children, "parent_window")

    def test_diagnostics_are_fixed_and_do_not_leak_identifiers_or_bytes(self):
        ordinal, parent, children = case(
            [windows.entry(47, 0, (1, 2, 3), subject=windows.ONE)])
        out, err = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            self.assertEqual(verify(ordinal, parent, children), 3)
            changed = [(index, dict(child)) for index, child in children]
            changed[0][1]["field_name"] = "sensitive-" + windows.ONE
            with self.assertRaises(WireError) as raised:
                verify(ordinal, parent, changed)
        self.assertEqual((out.getvalue(), err.getvalue()), ("", ""))
        message = str(raised.exception)
        self.assertEqual(message, "child_name")
        self.assertNotIn(windows.ONE, message)
        self.assertNotIn(windows.ONE[:-1], message)
        self.assertNotIn("\\x", message)
        self.assertTrue(message.isascii())

        malformed = dict(parent)
        malformed["raw_bits"], malformed["bit_count"] = b"\xff" + windows.ONE.encode(), 8
        with self.assertRaises(WireError) as raised:
            verify(ordinal, malformed, children)
        message = str(raised.exception)
        self.assertEqual(message, "parent_window")
        self.assertNotIn(windows.ONE, message)
        self.assertNotIn("\\x", message)


if __name__ == "__main__":
    unittest.main()
