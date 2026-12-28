"""A round, two participant views and sparse regional damage updates."""
from __future__ import annotations

import struct
import unittest

import support  # noqa: F401  (puts tools/ on sys.path)
from movement_evidence import Actors
from wire_bits import InputError, WireError, parse_array
from wire_fixtures import array, field_row, packed
import combat_reports as report

GROUP = "/Game/GameModes/Bomb/Bomb_CombatReportComponent.Bomb_CombatReportComponent_C"
OWNER = "/Script/ShooterGame.OwnerExclusivePlayerInfo"
PREFIX = "++Ares-Core+release-"
BUILD, LATE = PREFIX + "13.05", PREFIX + "13.10"
SUBJECT = "-".join("c" * n for n in (8, 4, 4, 4, 12))
PARENT = ("Rounds", 3363157907)
INTERACTION = {
    2: PARENT, 3: ("RoundNum", 1435409732), 4: ("Reports", 385022507),
    5: ("RoundNumber", 3499351576), 10: ("Interactions", 1722537436),
    11: ("ParticipantSubject", 1665285997), 18: ("DamageDealt", 2327969556),
    19: ("HitsDealt", 2726147293), 20: ("DamageRecieved", 2069695773),
    21: ("HitsRecieved", 1977845933), 22: ("bDidKill", 3834132861),
    23: ("AssistType", 1378464178), 24: ("ParticipantsKillerState", 880819593),
    25: ("bWasKiller", 1117738893), 26: ("DealtIteractions", 2666639944),
    35: ("DamageType", 459199495),
}
DEALT = (
    ("RegionalDamageInteractions", 1079137736), ("Region", 2237993796),
    ("Hits", 1675422667), ("Damage", 1930059113), ("bIsWallPen", 3314226482),
    ("bIsKill", 3701701484), ("DestroyedArmor", 2209813720),
)
TAKEN = (
    ("RegionalDamageInteractions", 2511148387), ("Region", 6302035),
    ("Hits", 2860344137), ("Damage", 4020777914), ("bIsWallPen", 1829184726),
    ("bIsKill", 1073812927), ("DestroyedArmor", 3269787121),
)


def declaration(late):
    d = dict(INTERACTION)
    d.update(enumerate(DEALT, 45 if late else 44))
    d.update(enumerate(TAKEN, 81 if late else 79))
    d[62 if late else 61] = "ReceivedInteractions", 3232674248
    d[71 if late else 70] = "DamageType", 3071313207
    if late:
        d[36] = "DamageIcon", 308118975
        d[72] = "DamageIcon", 2689883735
    d[105 if late else 103] = "bDied", 1604446825
    d[106 if late else 104] = "DeathLocation", 666426194
    return {GROUP: d}


def actor(net=40, channel=6, cls=OWNER):
    return dict(event="open", actor_net_guid=net, channel_index=channel, class_path=cls, time_ms=2, packet_id=1)


def fixture(*, late=False, taken=False, patch=False, wall=True, killed=False, pts=50., hits=1, assist=0,
            subject=SUBJECT, participant=0, parent_actor=40, channel=6, obj=42, tm=120, container=None):
    """Build all five levels and identical physical children independently of the reader."""
    out = []
    ids = dict(time_ms=tm, packet_id=13, actor_net_guid=parent_actor, channel_index=channel, object_net_guid=obj,
               group_path=GROUP)
    decl = declaration(late)[GROUP]
    body = "Rounds[0].Reports[0]."
    peer = body + f"Interactions[{participant}]."
    side = peer + ("ReceivedInteractions" if taken else "DealtInteractions") + "[0]."
    region = side + ("RegionalDamageInteractions" if late else "Regions") + "[0]."
    root = (81 if late else 79) if taken else (45 if late else 44)
    shift = int(late)
    damage_handle = 70 + shift if taken else 35

    def leaf(prefix, h, value, fmt):
        if fmt == "subject":
            raw = struct.pack("<i", len(value) + 1) + value.encode() + b"\0"
            col, w = "value_str", len(raw) * 8
        elif fmt == "ref":
            raw = packed(value)
            col, w = "value_i64", len(raw) * 8
        elif fmt == "xyz":
            raw = struct.pack("<ddd", *value)
            col, w, value = "value_str", 192, "(5.125,-8,0)"
        elif isinstance(fmt, int):
            raw, col, w = bytes([value]), "value_bool" if type(value) is bool else "value_i64", fmt
        else:
            raw, col, w = struct.pack("<" + fmt, value), "value_f64" if fmt == "f" else "value_i64", 32
        out.append(field_row(ids, field_name=prefix + decl[h][0], handle=h, bit_count=w,
                             raw_bits=raw, **{col: value}))
        return h, w, raw

    def nest(h, fields, ix=0):
        r, w = array([(ix, fields)])
        return h, w, r

    first = [] if patch else [leaf("Rounds[0].", 3, 1, "i")]
    second = [] if patch else [leaf(body, 5, 1, "i")]
    part = [] if patch else [leaf(peer, 11, subject, "subject")]
    for i, v in enumerate((0. if taken else pts, 0 if taken else hits, pts if taken else 0., hits if taken else 0,
                           killed and not taken, assist, 30 if assist else 0, killed and taken), 18):
        if not patch or (i in ((20, 21) if taken else (18, 19))) or (killed and i in (22, 25)) or (assist and i in (23, 24)):
            fmt = {18: "f", 19: "i", 20: "f", 21: "i", 22: 1, 23: 5, 24: "ref", 25: 1}[i]
            part.append(leaf(peer, i, v, fmt))
    kinds = [] if patch else [leaf(side, damage_handle, 115, "ref")]
    if late and not patch:
        kinds.append(leaf(side, damage_handle + 1, 141, "ref"))
    amount = [] if patch else [leaf(region, root + 1, 1, 8)]
    amount.extend((leaf(region, root + 2, hits, "i"), leaf(region, root + 3, pts, "f")))
    if not patch or wall:
        amount.append(leaf(region, root + 4, wall, 1))
    if not patch or killed:
        amount.append(leaf(region, root + 5, killed, 1))
    if not patch:
        amount.append(leaf(region, root + 6, 0, "ref"))
    kinds.append(nest(root, amount))
    part.append(nest((61 + shift if taken else 26) if container is None else container, kinds))
    second.append(nest(10, part, participant))
    if taken and killed:
        second.extend((leaf(body, 105 if late else 103, True, 1),
                       leaf(body, 106 if late else 104, (5.125, -8., 0.), "xyz")))
    first.append(nest(4, second))
    _, width, raw = nest(2, first)
    out.append(field_row(ids, field_name="Rounds", handle=2, compatible_checksum=PARENT[1], raw_bits=raw, bit_count=width))
    return out


def resolve(subject, row, ordinal):
    assert subject == SUBJECT
    return {"player_state_net_guid": 90, "identity_row_ordinal": 6}


def decode(src, late=False, *, declared=None, events=None, build=None, start=50):
    if declared is None:
        declared = declaration(late)
    decoder = report.Decoder(build or (LATE if late else BUILD), declared, Actors(events or [actor()]), resolve)
    return decoder.decode(list(enumerate(src, start)))


def find(rows, name):
    return next(r for r in rows if r["field_name"].endswith("." + name))


def round_start(index=2, *, omit=0, died=False, number=None, resurrector=0, extra=False, report=0):
    """Append one round and the first report, with no interactions."""
    declared = declaration(False)
    profile = declared[GROUP]
    profile[98] = ("ResurrectorPlayerState", 1749337708)
    clocks = {
        6: (2805709627, 1166465800, 422039311, 115065496),
        99: (3988919085, 3273043072, 3793339844, 2349523235),
        105: (3421754260, 186512991, 2047631350, 1731223731),
    }
    for start, checksums in clocks.items():
        profile.update(enumerate(zip(("HUDConfig", "StateRemainingTime", "GameTime", "GamePhase"), checksums), start))
    first = f"Rounds[{index}]."
    parent = fixture()[-1]
    rows, fields = [], []
    for h in [3, 5, 6, 7, 8, 9, *range(98, 109)]:
        if h == omit:
            continue
        key = profile[h][0]
        col, val = "value_i64", 0
        if key in ("RoundNum", "RoundNumber"):
            val = number if h == 5 and number is not None else index
            raw, width = struct.pack("<i", val), 32
        elif key in ("GameTime", "StateRemainingTime"):
            col, val, raw, width = "value_f64", 4., struct.pack("<f", 4.), 32
        elif key == "DeathLocation":
            col, val, raw, width = "value_str", "(0,0,0)", bytes(24), 192
        elif key == "bDied":
            col, val, raw, width = "value_bool", died, bytes([died]), 1
        elif key == "HUDConfig":
            val, raw, width = 131, packed(131), 16
        else:
            raw, width = b"\0", 8
        if h == 98:
            raw, val = packed(resurrector), resurrector
        name = first + ("" if h == 3 else f"Reports[{report}].") + key
        rows.append(dict(parent, handle=h, field_name=name, compatible_checksum=None,
                         bit_count=width, raw_bits=raw, **{col: val}))
        fields.append((h, width, raw))
    raw, width = array([(report, fields[1:])])
    array_rows = [(0, [])] if extra else []
    raw, width = array([*array_rows, (index, [fields[0], (4, width, raw)])])
    return [*rows, dict(parent, raw_bits=raw, bit_count=width)], declared


class NestedReportTests(unittest.TestCase):
    def test_round_only_recordings_are_no_evidence_for_interactions(self):
        for version in ("12.10", "12.11", "13.00"):
            src, scope = round_start()
            result = decode(src, declared=scope, build=PREFIX + version)
            self.assertEqual(result.size, 3)
            self.assertEqual(result.items[2][4].items[0][5].value, 2)
            for corrupt in ({"died": True}, {"omit": 9}, {"number": 1},
                            {"resurrector": 18}, {"extra": True}, {"report": 1}):
                with self.assertRaises(WireError):
                    decode(round_start(**corrupt)[0], declared=scope, build=PREFIX + version)
            with self.assertRaises(WireError):
                decode(fixture(), build=PREFIX + version)

    def test_saved_round_prefix_must_have_all_initial_entries_in_order(self):
        def part(index, **options):
            rows, scope = round_start(index, **options)
            return decode(rows, declared=scope).items[index]

        first, last = part(0), part(1)
        full = report.Patch(2, {0: first, 1: last})
        self.assertTrue(report._round_start(full, snapshot=True))
        self.assertFalse(report._round_start(full))
        self.assertTrue(report._round_start(report.Patch(2, {1: last})))
        for tree in (report.Patch(0, {}), report.Patch(2, {1: last}),
                     report.Patch(2, {1: last, 0: first}), report.Patch(2, {0: first, 1: first}),
                     report.Patch(2, {0: first, 1: part(1, died=True)}),
                     report.Patch(2, {0: first, 1: part(1, omit=9)})):
            self.assertFalse(report._round_start(tree, snapshot=True))

    def test_snapshot_scope_cannot_be_used_to_skip_child_checks(self):
        for version in ("12.10", "12.11", "13.00"):
            rows, scope = round_start(0)
            decoder = report.Decoder(PREFIX + version, scope, Actors([actor()]), resolve)
            saved = [(i, dict(row, checkpoint_index=7, checkpoint_id="cp")) for i, row in enumerate(rows)]
            self.assertEqual(decoder.decode(saved, scope=7).size, 1)
            for other in (None, 6):
                with self.assertRaises(WireError):
                    decoder.decode(saved, scope=other)
            saved[0][1]["checkpoint_id"] = "different"
            with self.assertRaises(WireError):
                decoder.decode(saved, scope=7)

    def test_five_arrays_all_children_both_directions_and_handles(self):
        for late in (False, True):
            for taken in (False, True):
                patch = decode(fixture(late=late, taken=taken, killed=True), late)
                self.assertEqual(patch.size, 1)
                report = patch.items[0][4].items[0]
                peer = report[10].items[0]
                self.assertEqual(peer[11].value, {"player_state_net_guid": 90, "identity_row_ordinal": 6})
                self.assertEqual(peer[11].ordinal, 52)
                self.assertNotIn(SUBJECT, repr(patch))
                self.assertTrue(peer[25 if taken else 22].value)
                self.assertEqual(peer[20 if taken else 18].value, 50.)
                hit = peer[61 if taken else 26].items[0]
                self.assertEqual(hit[70 if taken else 35].value, 115)
                if late:
                    self.assertEqual(hit[71 if taken else 36].value, 141)
                else:
                    self.assertNotIn(71 if taken else 36, hit)
                region = hit[79 if taken else 44].items[0]
                self.assertEqual([leaf.value for leaf in region.values()], [1, 1, 50., True, True, 0])
                if taken:
                    self.assertTrue(report[103].value)
                    self.assertEqual(report[104].value, (5.125, -8., 0.))
                else:
                    self.assertNotIn(103, report)

    def test_sparse_path_and_unchanged_fields(self):
        src = fixture(patch=True, participant=2, hits=3, pts=92., assist=14, wall=False)
        group = decode(src).items[0][4].items[0][10]
        self.assertEqual(group.size, 3)
        self.assertEqual(set(group.items), {2})
        other = group.items[2]
        self.assertEqual([other[h].value for h in (18, 19, 23, 24)], [92., 3, 14, 30])
        self.assertNotIn(11, other)
        self.assertEqual(tuple(other[26].items[0][44].items[0]), (46, 47))
        with self.assertRaises(WireError):
            decode(fixture(container=61))

    def test_declaration_and_source_checks(self):
        for late in (False, True):
            for taken in (False, True):
                src = fixture(taken=taken, late=late, killed=True)
                for h, (key, crc) in declaration(late)[GROUP].items():
                    changed = declaration(late)
                    changed[GROUP][h] = key, crc ^ 1
                    if any(row["handle"] == h for row in src) or h in (
                            4, 10, (62 if late else 61) if taken else 26,
                            (81 if late else 79) if taken else (45 if late else 44)):
                        with self.subTest(h=h, taken=taken, late=late), self.assertRaises(WireError):
                            decode(src, late, declared=changed)
                with self.assertRaises(WireError):
                    decode(src, not late)
        for build in ("13.00", "13.07", "13.12"):
            with self.assertRaises(WireError):
                decode(fixture(), build=PREFIX + build)
        for who in (actor(net=42), actor(channel=9), actor(cls=GROUP), actor() | {"time_ms": 121}):
            with self.assertRaises(WireError):
                decode(fixture(), events=[who])
        for key, value in (("group_path", "other"), ("object_net_guid", 0), ("object_net_guid", 41),
                           ("object_net_guid", 40), ("channel_index", 9)):
            with self.assertRaises(WireError):
                decode([r | {key: value} for r in fixture()])

    def test_reject_every_damaged_edge_or_label(self):
        original = fixture(late=True, taken=True, killed=True)
        for j in range(len(original)):
            for k, v in (("packet_id", 15), ("field_name", "Rounds[].Wrong"), ("compatible_checksum", 1),
                         ("bit_count", original[j]["bit_count"] + 1), ("handle", 1)):
                with self.subTest(j=j, key=k), self.assertRaises(WireError):
                    src = original.copy()
                    src[j] = original[j] | {k: v}
                    decode(src, True)
            with self.assertRaises(WireError):
                decode(original[:j] + original[j + 1:], True)
        with self.assertRaises(WireError):
            decode(original[:-1] + original, True)
        with self.assertRaises(WireError):
            decode(original[:2] + [original[2] | {"raw_bits": bytes(41)}] + original[3:], True)

    def test_no_nonminimal_headers_padding_or_residuals(self):
        src = fixture()
        parent = src[-1]
        buf, n = parent["raw_bits"], parent["bit_count"]
        for data, w in ((bytes([3, 0]) + buf[1:], n + 8), (buf, n - 1), (buf + b"\0", n + 8),
                        (buf[:-1] + bytes([buf[-1] | 128]), n)):
            with self.assertRaises(WireError):
                decode(src[:-1] + [parent | {"raw_bits": data, "bit_count": w}])
        self.assertEqual(parse_array(bytes([3, 0, 0]), 24), (1, 0, []))
        with self.assertRaises(InputError):
            parse_array(bytes([3, 0, 0]), 24, canonical=True)

    def test_subject_rejects_missing_and_non_binary_windows(self):
        row = find(fixture(), "ParticipantSubject")
        raw = row["raw_bits"]
        for invalid in (None, bytearray(raw), memoryview(raw), raw.decode("ascii"), 1, raw[:-1]):
            with self.subTest(raw_type=type(invalid).__name__):
                # The public decoder checks the child against the parent first.
                src = fixture()
                find(src, "ParticipantSubject")["raw_bits"] = invalid
                with self.assertRaisesRegex(WireError, "^report_child$"):
                    decode(src)
                # The same subject decoder is also shared by ability updates.
                with self.assertRaisesRegex(WireError, "^report_subject$"):
                    report._subject(row | {"raw_bits": invalid})
        del row["raw_bits"]
        with self.assertRaisesRegex(WireError, "^report_subject$"):
            report._subject(row)

    def test_exact_typed_children(self):
        for name, key, value in (("ParticipantSubject", "value_str", "x"), ("Damage", "value_f64", 51.),
                                 ("DamageDealt", "value_str", "50"), ("DamageType", "value_i64", 0),
                                 ("HitsDealt", "value_i64", 3), ("Hits", "value_i64", None),
                                 ("bIsWallPen", "value_bool", False), ("Region", "value_i64", 0),
                                 ("AssistType", "value_i64", 31), ("ParticipantsKillerState", "value_i64", 30)):
            src = fixture()
            find(src, name)[key] = value
            with self.subTest(name=name), self.assertRaises(WireError):
                decode(src)
        for subject in (SUBJECT.upper(), SUBJECT[:-1], SUBJECT.replace("-", "_"), ""):
            with self.assertRaises(WireError):
                decode(fixture(subject=subject))
        with self.assertRaises(WireError):
            decode(fixture(assist=31))

    def test_valid_leaf_on_wrong_parent_or_wrong_wire_boundary(self):
        # A syntactically valid 32-bit counter. Each attack below also
        # supplies a matching declaration and a correctly typed child row.
        for misplaced, width, raw_value in ((True, 32, 3), (False, 31, 3), (False, 32, 4), (False, 32, 3)):
            rows = fixture(hits=3)
            child, parent = find(rows, "HitsDealt"), rows[-1]
            node = (19, width, struct.pack("<i", raw_value))
            if misplaced:
                child["field_name"] = "Rounds[0].Reports[0].HitsDealt"
            else:
                raw, bits = array([(0, [node])])
                node = (10, bits, raw)
            raw, bits = array([(0, [node])])
            raw, bits = array([(0, [(4, bits, raw)])])
            parent.update(raw_bits=raw, bit_count=bits)
            if not misplaced and width == 32 and raw_value == 3:
                item = decode([child, parent]).items[0][4].items[0][10].items[0]
                self.assertEqual(item[19].value, 3)
                decoder = report.Decoder(BUILD, declaration(False), Actors([actor()]), resolve)
                with self.assertRaises(WireError):
                    decoder.decode([(30, child), (32, parent)])
                self.assertEqual(len(list(report.grouped([(30, child), (32, parent)]))), 2)
            else:
                with self.assertRaises(WireError):
                    decode([child, parent])
