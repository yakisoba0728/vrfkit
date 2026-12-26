"""Grid checks at every level, from actor declaration to a single leaf."""
import struct
import unittest

import support  # noqa: F401  (puts tools/ on sys.path)
import cellular_grid as cg
from cellular_fixtures import ARGS, BIG, BUILD, C, DECL, FN, MEMBERS, P, T, actor, elements, grid, node
from check_checksum_types import chain_checksum
from wire_bits import WireError
from wire_fixtures import malformed_windows, rpc_key_aliases


def read(rows, version="13.05", decl=DECL, actors=None):
    return cg.decode(rows, BUILD + version, decl, actors or actor())


class CellularGridTests(unittest.TestCase):
    def test_numeric_coordinate_aliases_cannot_complete_an_rpc(self):
        for key, changed in rpc_key_aliases([r for _, r in grid()]):
            with self.subTest(key=key), self.assertRaises(WireError):
                read(list(enumerate(changed)))

    def test_scalar_and_valid_flag_require_exact_binary_windows(self):
        rows = grid()
        for name, reason in (("LowestNode", "cellular_scalar_width"), ("bPatchIsValid", "cellular_valid_bit")):
            i = next(i for i, (_, r) in enumerate(rows) if r["field_name"].endswith("." + name))
            ordinal, row = rows[i]
            for bad in malformed_windows(row):
                with self.subTest(row=bad), self.assertRaisesRegex(WireError, f"^{reason}$"):
                    read([*rows[:i], (ordinal, bad), *rows[i + 1:]])

    def test_nested_declaration_identities(self):
        for h, (name, checksum) in MEMBERS.items():
            if h == 13:
                self.assertEqual((name, checksum), ("Status", 2922277532))
                continue
            path = [("NewGrid", "FNodeGrid")]
            if h < 4:
                path.append(("Min" if h < 2 else "Max", "FIntPoint"))
            if 8 <= h <= 12:
                path.extend([("NodeArray", "TArray"), ("NodeArray", "FPatchNode")])
            kind = {7: "TArray", 11: "FVector_NetQuantizeNormal", 12: "uint8",
                    15: "bool"}.get(h, "float" if 4 <= h <= 10 else "int32")
            self.assertEqual(chain_checksum([*path, (name, kind)]), checksum, name)

    def test_grid_coordinates_values_and_normal(self):
        for version in ("11.06", "11.10", "12.09", "13.09", "13.11", "china-13.11"):
            data = read(grid(), version)
            self.assertEqual((data["min"], data["max"], data["line_size"]), ((-1, -1), (3, 1), 5))
            self.assertEqual((data["lowest_node"], data["highest_node"], data["max_distance"]), (6., 68., 1.))
            self.assertTrue(data["patch_is_valid"])
            self.assertEqual(data["open"]["actor_net_guid"], 200)
            nodes = data["nodes"]
            self.assertEqual(len(nodes), 15)
            self.assertEqual(nodes[0], {"xy": (-1, -1), "floor_z": 0., "ceiling_z": 0., "distance": BIG,
                                        "status": 4, "edge_point": False, "normal": (0., 0., 1.)})
            self.assertEqual(nodes[6], {"xy": (0, 0), "floor_z": 7., "ceiling_z": 67., "distance": 0.,
                                        "status": 3, "edge_point": False,
                                        "normal": (19660 / 32767, 0., 26214 / 32767)})
            self.assertEqual((nodes[8]["status"], nodes[8]["distance"]), (2, 2.))
            self.assertEqual((nodes[-1]["xy"], nodes[-1]["normal"]), ((3, 1), (0., 0., 0.)))

    def test_two_group_capacity_and_indices_on_pandemic(self):
        for width, height in ((9, 14), (8, 16), (12, 11), (13, 13)):
            raw = grid(P, width, height)
            for version in ("11.09", "12.00"):
                data = read(raw, version, actors=actor(P))
                self.assertEqual(len(data["nodes"]), width * height)
                self.assertEqual(data["nodes"][-1]["xy"], (width - 2, height - 2))
                self.assertTrue(data["nodes"][width + 2]["edge_point"])
                self.assertEqual(data["nodes"][0]["distance"], 2.)
            with self.assertRaises(WireError):
                read(raw, "13.05", actors=actor(P))

    def test_declaration_and_actor_scope(self):
        for build in ("11.07", "12.10", "12.11", "13.00", "13.06", "13.08", "13.12", "bad-13.05"):
            with self.assertRaises(WireError):
                read(grid(), build)
        for ac in (actor(P), actor(channel_index=6), actor(packet_id=7), actor(time_ms=836)):
            with self.assertRaises(WireError):
                read(grid(), actors=ac)
        self.assertRaises(WireError, cg.decode, grid(), "13.05", DECL, actor())
        for bad in ({}, {**DECL, T + C: {3: (FN, 0)}}, {**DECL, T + C: {1: (FN, 29324730)}},
                    {**DECL, ARGS: {**MEMBERS, 11: ("Normal", 0)}}):
            self.assertRaises(WireError, read, grid(), "13.05", bad)
        for key, v in (("handle", 1), ("group_path", T), ("object_net_guid", 88)):
            raw = grid()
            for _, r in raw:
                r[key] = v
            self.assertRaises(WireError, read, raw)
        shifted = grid()
        for _, row in shifted:
            row["handle"] = 1
        self.assertRaises(WireError, read, shifted, "13.05", {**DECL, T + C: {1: (FN, 29324730)}})

    def test_distinct_parameter_checksums_order_identity_and_size(self):
        self.assertRaises(WireError, read, [])
        self.assertRaises(WireError, read, grid()[2:])
        for j in range(10):
            rows = grid()
            rows[j][1]["compatible_checksum"] ^= 1
            self.assertRaises(WireError, read, rows)
        for key, v in (("channel_index", 42), ("time_ms", 840), ("packet_id", 9), ("actor_net_guid", 6),
                       ("handle", 0), ("object_net_guid", 22), ("group_path", P + C), ("field_name", FN + ".Y"),
                       ("compatible_checksum", MEMBERS[0][1]), ("bit_count", 31), ("raw_bits", b"\x00" * 5),
                       ("value_i64", 3), ("value_f64", 0.), ("value_bool", False), ("value_str", "")):
            rows = grid()
            rows[2][1][key] = v
            self.assertRaises(WireError, read, rows)
        rows = grid()
        rows[3] = 14, rows[3][1]
        self.assertRaises(WireError, read, rows)
        for key, v in (("bit_count", 8), ("raw_bits", b"\x03")):
            rows = grid()
            rows[8][1][key] = v
            self.assertRaises(WireError, read, rows)

    def test_absent_array_only_on_explicit_invalid_form(self):
        for v in ("11.09", "13.01", "13.05"):
            d = read(grid(valid=False), v)
            self.assertIsNone(d["nodes"])
            self.assertFalse(d["patch_is_valid"])
            self.assertEqual((d["lowest_node"], d["highest_node"]), (BIG, -BIG))
        self.assertRaises(WireError, read, grid(valid=False), "12.02")
        self.assertRaises(WireError, read, grid(P, valid=False), "11.09", DECL, actor(P))
        for change in ({4: 0.}, {5: 0.}, {6: 1.}, {15: True}, {2: 1, 16: 2}):
            self.assertRaises(WireError, read, grid(valid=False, overrides=change))
        self.assertRaises(WireError, read, grid(overrides={15: False}))

    def test_impossible_bounds_and_conflicting_summary(self):
        for change in ({0: 1, 16: 3}, {1: 1}, {2: -1, 16: 1}, {3: -1}, {0: -2**31}, {3: 2**31 - 1},
                       {16: 4}, {4: 5.}, {5: float("inf")}, {6: 2.}, {6: float("nan")}):
            with self.assertRaises(WireError):
                read(grid(overrides=change))
        self.assertRaises(WireError, read, grid(width=17, height=10))

    def test_array_canonical_complete_and_ordered(self):
        rows = grid()
        row = rows[7][1]
        raw = row["raw_bits"]
        for bit in (0, 8, 16, 24, 64, 72, 224, 232, 241, 249, 260, row["bit_count"] - 8, len(raw) * 8 - 1):
            mask = 1 << bit
            row["raw_bits"] = (int.from_bytes(raw, "little") ^ mask).to_bytes(len(raw), "little")
            self.assertRaises(WireError, read, rows)
        for blob, width in ((raw[:-1], row["bit_count"]), (raw + b"\0", row["bit_count"] + 8),
                            (bytes([31, 0]) + raw[1:-1], row["bit_count"])):
            row["raw_bits"], row["bit_count"] = blob, width
            self.assertRaises(WireError, read, rows)
        arr = elements()
        arr[2], arr[3] = arr[3], arr[2]
        self.assertRaises(WireError, read, grid(entries=arr))
        arr = elements()
        fields = arr[3][1]
        fields[1], fields[0] = fields[0], fields[1]
        self.assertRaises(WireError, read, grid(entries=arr))
        arr = elements()
        fields = arr[3][1]
        fields[0] = (8, 31, struct.pack("<f", 0.))
        fields[1] = (9, 33, bytes(5))
        self.assertRaises(WireError, read, grid(entries=arr))

    def test_only_observed_node_states_and_values(self):
        for k, bad in ((0, node(1)), (0, node(7)), (0, node(4, distance=1.)), (0, node(edge=True)),
                       (0, node(floor=2.)), (0, node(ceiling=float("inf"))), (0, node(floor=float("nan"))),
                       (0, node(normal=(0, 0, 0))), (6, node(2, 7., 67., 1.)), (6, node(3, 7., 67., 1.)),
                       (6, node(3, 7., 67., 0., (0, 0, 200))), (6, node(3, 7., 67., 0., edge=True)),
                       (7, node(3, 6., 68., -1.)), (7, node(3, 6., 68., 0.)), (8, node(2, distance=0.)),
                       (8, node(2)), (8, node(2, distance=1., normal=(2, 0, 32767))), (8, node(3)),
                       (8, node(3, distance=float("nan"))), (9, node(0, distance=0.)),
                       (9, node(0, distance=.5, normal=(0, 0, 0)))):
            entries = elements()
            entries[k] = k, bad
            with self.subTest(k=k, bad=bad), self.assertRaises(WireError):
                read(grid(entries=entries))
