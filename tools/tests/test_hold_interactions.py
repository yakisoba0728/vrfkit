"""Independent synthetic two-sided holds with timed state and controller inputs."""
import hashlib
import json
import struct
import unittest

import pyarrow as pa
import pyarrow.parquet as pq

from support import TempDirTestCase, run_cli
from wire_fixtures import FIELD_SCHEMA, array, field_row, packed
from wire_bits import WireError
import hold_interactions as wire
import extract_hold_interactions as tool
import test_gameplay_effects as effects

BUILD = "++Ares-Core+release-13.11"
USER = "/Script/ShooterGame.InteractableUserComponent"
USABLE = "/Script/ShooterGame.UsableComponent"
PS = "/Game/GameModes/Bomb/BombPlayerState.BombPlayerState_C"
PAWN = "/Example/Character.Character_C"
BOMB = "/Game/GameModes/Bomb/TimedBomb.TimedBomb_C"
ORB = "/Game/GameObjects/CollectibleOrbs/UltPointOrb.UltPointOrb_C"
RPC = "ClientReplayReceiveInputEventProcessingCapture"
CTRL = "/Game/Characters/_Core/BaseReplayController.BaseReplayController_C_ClassNetCache"
FUNC = "/Script/ShooterGame.ReplayPlayerController:" + RPC
NAMES = {
    USER: {2: ("CurrentUsingComponent", 2976205367), 3: ("UseFinishType", 985368745),
           4: ("ChangeId", 3631242266), 5: ("CurrentUsingStartTime", 2319860043),
           6: ("Character", 1771532671), 7: ("NetTimestamp", 1526373506),
           8: ("RespawnNumber", 1804051860)},
    USABLE: {4: ("HighestProgress", 3565224348), 5: ("AuthUsingCharacters", 2354322982),
             6: ("User", 467255569)},
    PAWN: {26: ("ReplayLastTransformUpdateTimeStamp", 1381193882)},
    PS: {14: ("PlayerId", 2396673102), 198: ("SpawnedCharacter", 1413303948),
         201: ("NumUltimatePoints", 3828482062), 202: ("TotalAcquiredUltimatePoints", 256783480)},
    CTRL: {0: (RPC, 1158893449)},
    FUNC: {0: ("PlayerID", 2396673102), 1: ("InputEventData", 2690731358)},
}
NET = {202: ("InteractableUser", 200), 404: ("Usable", 400)}
COORDS = {USER: (200, 202), USABLE: (400, 404), PS: (90, None), PAWN: (200, None), CTRL: (20, None)}


def field(group, h, raw, *, ms=100, bits=None, typed=None, packet=10, **more):
    a, o = COORDS[group]
    n, ch = NAMES[group][h]
    row = field_row(actor_net_guid=a, object_net_guid=o, channel_index=3, group_path=group,
                    time_ms=ms, packet_id=packet, field_name=n, handle=h, compatible_checksum=ch,
                    raw_bits=raw, bit_count=len(raw) * 8 if bits is None else bits)
    if typed is not None:
        row["value_f64" if isinstance(typed, float) else "value_i64"] = typed
    return {**row, **more}


def i32(x):
    return struct.pack("<i", x)


def f32(x):
    return struct.pack("<f", x)


def packet(end=False, *, finish=None, change=None, **meta):
    n = change if change is not None else 3 if end else 2
    target, character = (0, 0) if end else (404, 200)
    if end and finish is None:
        finish = 1
    rows = [field(USER, 2, packed(target), typed=target, **meta)]
    if finish is not None:
        rows.append(field(USER, 3, bytes([finish]), bits=2, typed=finish, **meta))
    return rows + [
        field(USER, 4, i32(n), typed=n, **meta),
        field(USER, 5, f32(-1.0 if end else 30.0), **meta),
        field(USER, 6, packed(character), typed=character, **meta),
        field(USER, 7, f32(-3.4028234663852886e38 if end else 7.0), **meta),
        field(USER, 8, i32(-1 if end else 0), **meta),
    ]


def target(user=202, **meta):
    if user is None:
        raw, width = array([])
        return [field(USABLE, 5, raw, bits=width, **meta)]
    raw = packed(user)
    values, width = array([(0, [(6, len(raw) * 8, raw)])])
    return [field(USABLE, 6, raw, field_name="AuthUsingCharacters[0].User", typed=user,
                  compatible_checksum=None, **meta),
            field(USABLE, 5, values, bits=width, **meta)]


def capture(code, pressed, **meta):
    data = packed(13) + struct.pack("<H", 10 | code << 4 | pressed << 12) + b"\0"
    a, b = [field(CTRL, 0, raw, field_name=f"{RPC}.{NAMES[FUNC][h][0]}",
                  compatible_checksum=NAMES[FUNC][h][1], **meta)
            for h, raw in enumerate([i32(256), data])]
    return [a, b]


def emit(root, rows, *, declarations=NAMES, net=NET, build=BUILD, target_class=ORB):
    export = root / "export"
    export.mkdir()
    groups = [dict(path=g, fields=[dict(handle=h, name=n, compatible_checksum=c)
                                   for h, (n, c) in members.items()])
              for g, members in declarations.items()]
    (export / "manifest.json").write_text(json.dumps(dict(replay_build=build, net_field_export_groups=groups)),
                                          encoding="utf-8")
    pq.write_table(pa.Table.from_pylist(rows, schema=FIELD_SCHEMA), export / "fields.parquet")
    actors = [dict(event="open", actor_net_guid=a, class_path=path)
              for a, path in [(90, PS), (200, PAWN), (400, target_class)]]
    pq.write_table(pa.Table.from_pylist(actors), export / "actors.parquet")
    paths = [dict(net_guid=v, path=p, outer_net_guid=o) for v, (p, o) in net.items()]
    pq.write_table(pa.Table.from_pylist(paths), export / "net_guids.parquet")
    return export


def read(out, file):
    return [json.loads(x) for x in (out / f"{file}.ndjson").read_text(encoding="utf-8").splitlines()]


def scenario(resumed=False):
    offset, delay, code = (3.5, 3500, 1) if resumed else (0.0, 2000, 254)
    return [
        field(PS, 14, i32(256), ms=0, packet=0),
        field(PS, 198, packed(200), ms=0, packet=0),
        field(PS, 201, i32(3), ms=1, packet=1),
        field(PS, 202, i32(12), ms=1, packet=1),
        *capture(code, True, packet=4),
        *packet(),
        field(PAWN, 26, f32(30 + offset), packet=11),
        *target(packet=12),
        field(USABLE, 4, f32(offset + 0.125), ms=225, packet=13),
        field(USABLE, 4, f32(offset + delay / 1000), ms=100 + delay, packet=15),
        *target(None, packet=16, ms=100 + delay),
        field(USABLE, 4, f32(0), ms=100 + delay, packet=17),
        *packet(True, ms=100 + delay, packet=18),
        field(PS, 201, i32(4), ms=100 + delay, packet=19),
        field(PS, 202, i32(13), ms=100 + delay, packet=19),
    ]


class WindowTests(unittest.TestCase):
    def test_incompatible_or_coercible_scalar_values_cannot_confirm_a_raw_hold(self):
        for h, field_name, value in ((2, "value_bool", False), (3, "value_i64", True),
                                     (4, "value_i64", 3.), (5, "value_i64", -1),
                                     (6, "value_str", ""), (7, "value_f64", False),
                                     (8, "value_f64", -1.0), (2, "handle", 2.0),
                                     (4, "compatible_checksum", 3631242266.0),
                                     (4, "channel_index", 3.), (8, "packet_id", 10.0)):
            data = packet(True)
            data[h - 2][field_name] = value
            with self.subTest(handle=h, key=field_name), self.assertRaises(WireError):
                wire.user_values(list(enumerate(data)), NAMES, NET, BUILD)
        for i, column in ((0, "value_bool"), (1, "value_i64")):
            rows = target()
            rows[i][column] = False if not i else 1
            with self.subTest(row=i), self.assertRaises(WireError):
                wire.target_user(list(enumerate(rows)), NAMES, NET, BUILD)

    def test_sparse_start_and_full_clear(self):
        opening = wire.user_values(list(enumerate(packet())), NAMES, NET, BUILD)
        self.assertNotIn("UseFinishType", opening)
        self.assertEqual(opening["Character"], 200)
        ending = wire.user_values(list(enumerate(packet(True))), NAMES, NET, BUILD)
        self.assertEqual((ending["UseFinishType"], ending["Character"]), (1, 0))
        self.assertEqual(ending["NetTimestamp"], -3.4028234663852886e38)

    def test_reference_outer_width_clock_and_sequence_mutations(self):
        for k, edits in (
            (2, dict(raw_bits=packed(406), value_i64=406)),
            (2, dict(raw_bits=packed(404) + b"\0", bit_count=24)),
            (3, dict(raw_bits=b"\x04", value_i64=0)),
            (4, dict(raw_bits=i32(4))),
            (5, dict(raw_bits=f32(float("nan")))),
            (6, dict(raw_bits=packed(204), value_i64=204)),
            (7, dict(raw_bits=f32(-0.1))),
            (8, dict(raw_bits=i32(-1))),
            (2, dict(compatible_checksum=1)),
            (7, dict(packet_id=12)),
        ):
            rows = list(enumerate(packet(finish=0)))
            rows[k - 2][1].update(edits)
            with self.subTest(handle=k, keys=list(edits)), self.assertRaises(WireError):
                wire.user_values(rows, NAMES, NET, BUILD)
        for h in (2, 4, 5, 6, 7, 8):
            rows = [(i, r) for i, r in enumerate(packet()) if r["handle"] != h]
            with self.subTest(removed=h), self.assertRaises(WireError):
                wire.user_values(rows, NAMES, NET, BUILD)
        for change in (dict(build="future"), dict(net={**NET, 202: ("InteractableUser", 30)}),
                       dict(net={**NET, 404: ("Other", 400)}),
                       dict(declarations={**NAMES, USER: {**NAMES[USER], 5: ("Other", 2319860043)}})):
            with self.assertRaises(WireError):
                wire.user_values(list(enumerate(packet())), change.get("declarations", NAMES),
                                 change.get("net", NET), change.get("build", BUILD))

    def test_clear_sentinels_are_a_unit(self):
        for k, v in ((3, b"\0"), (5, f32(0)), (6, packed(20)), (7, f32(-1)), (8, i32(0))):
            rows = list(enumerate(packet(True)))
            rows[k - 2][1].update(raw_bits=v, value_i64=None)
            with self.subTest(handle=k), self.assertRaises(WireError):
                wire.user_values(rows, NAMES, NET, BUILD)

    def test_short_build_only_carried_change_packets(self):
        branch = "++Ares-Core+release-13.00"
        rows = [field(USER, 3, b"\x01", bits=2), field(USER, 4, i32(2))]
        for data in (rows, rows[1:]):
            values = wire.user_values(list(enumerate(data)), NAMES, NET, branch)
            self.assertEqual(values["ChangeId"], 2)
            self.assertNotIn("CurrentUsingComponent", values)
        with self.assertRaises(WireError):
            wire.user_values(list(enumerate(packet())), NAMES, NET, branch)
        with self.assertRaises(WireError):
            wire.target_user(list(enumerate(target())), NAMES, NET, branch)

    def test_reciprocal_array_needs_the_exact_child_and_parent(self):
        def observed(rows):
            return wire.target_user(list(enumerate(rows)), NAMES, NET, BUILD)
        self.assertEqual(observed(target()), 202)
        self.assertEqual(observed(target(None)), 0)
        for mutation in (dict(value_i64=200), dict(raw_bits=packed(200)), dict(channel_index=20), dict(handle=5),
                         dict(field_name="AuthUsingCharacters[1].User")):
            child, parent = target()
            child.update(mutation)
            with self.assertRaises(WireError):
                observed([child, parent])
        for bad in (target()[:1], target()[1:], target()[::-1], target(200), target() + target(None)):
            with self.assertRaises(WireError):
                observed(bad)
        # Both references individually resolve. The child still has to be
        # the exact leaf from this parent, even when both typed values agree.
        child, _ = target(user=302)
        with self.assertRaises(WireError):
            wire.target_user(list(enumerate([child, target()[1]])), NAMES,
                             {**NET, 302: ("InteractableUser", 300)}, BUILD)
        child, parent = target()
        old = parent["raw_bits"]
        for payload in (old + b"\0", old[:-1], bytes([4]) + old[1:], bytes([3, 0]) + old[1:]):
            with self.assertRaises(WireError):
                observed([child, {**parent, "raw_bits": payload, "bit_count": len(payload) * 8}])


class Reports(TempDirTestCase):
    def analyze(self, rows, **options):
        root = self.tmp()
        export, dest = emit(root, rows, **options), root / "out"
        receipt = tool.extract(export, dest)
        self.assertEqual(receipt["input_sha256_before"], receipt["input_sha256_after"])
        return receipt, dest

    def test_unsigned_time_and_monotone_packet_are_independent_hold_boundaries(self):
        for key, value in (("packet_id", 8), ("time_ms", 90)):
            ending = packet(True, ms=200, packet=11)
            for row in ending:
                row[key] = value
            result, out = self.analyze([*packet(), *ending])
            self.assertEqual(result["counts"]["orphan_clears"], 1)
            self.assertEqual(read(out, "holds")[0]["status"], "interrupted")

    def test_competing_projections_survive_all_selection_routes(self):
        for i in (6, 12, 13, 14, 15, -1):
            data = scenario()
            data[i]["value_bool"] = False
            with self.subTest(row=i):
                result, _ = self.analyze(data)
                self.assertEqual(result["counts"]["rejected"], 1)

    def test_future_state_does_not_supply_earlier_ultimate_points(self):
        for key, value in (("packet_id", 11), ("time_ms", 101)):
            data = scenario()
            data[1][key] = value
            with self.subTest(key=key):
                _, out = self.analyze(data)
                self.assertIsNone(read(out, "holds")[0]["ultimate_points"])

    def test_one_fields_scan_and_cap_fallback_match(self):
        self.assert_fields_passes_and_fallback(tool.extract, emit(self.tmp(), scenario()), 1, 3,
                                               limit="extract_hold_interactions.PENDING_LIMIT")

    def test_reciprocal_orb_with_progress_and_same_time_points(self):
        doc, dest = self.analyze(scenario())
        self.assertEqual(doc["counts"]["rejected"], 0)
        self.assertEqual(doc["counts"]["reciprocal_starts"], 1)
        h, = read(dest, "holds")
        self.assertEqual((h["status"], h["elapsed_ms"], h["finish_type"]), ("closed", 2000, 1))
        self.assertEqual(h["target_actor_net_guid"], 400)
        self.assertEqual(h["target_class"], ORB)
        self.assertEqual(h["target_confirmation"]["user_net_guid"], 202)
        self.assertEqual(h["start_clock_offset_seconds"], 0.0)
        self.assertEqual(h["progress"]["positive_samples"], 2)
        self.assertEqual(h["progress"]["peak"]["value"], 2.0)
        self.assertEqual(h["start_inputs"][0]["input"]["code"], 254)
        self.assertEqual(h["start_inputs"][0]["data_parameter"]["physical_row_ordinal"], 5)
        self.assertEqual(h["ultimate_points"]["state_net_guid"], 90)
        for k in ("NumUltimatePoints", "TotalAcquiredUltimatePoints"):
            self.assertEqual(h["ultimate_points"][k]["difference"], 1)
        first, last = read(dest, "users")
        self.assertEqual(h["start_user_index"], 0)
        self.assertEqual(h["end_user_index"], 1)
        self.assertEqual(first["windows"][0]["raw_bits_hex"], packed(404).hex())
        self.assertEqual(last["values"]["CurrentUsingComponent"], 0)

    def test_second_half_offset_requires_a_separate_clock(self):
        doc, dest = self.analyze(scenario(True), target_class=BOMB)
        self.assertEqual(doc["counts"]["rejected"], 0)
        h, = read(dest, "holds")
        self.assertEqual((h["elapsed_ms"], h["start_clock_offset_seconds"]), (3500, 3.5))
        self.assertEqual(h["progress"]["peak"]["value"], 7.0)
        self.assertEqual(h["progress"]["max_absolute_error_seconds"], 0.0)
        self.assertEqual(h["start_inputs"][0]["input"]["code"], 1)
        stale = [r for r in scenario(True) if r["group_path"] != PAWN]
        _, dest = self.analyze(stale, target_class=BOMB)
        h, = read(dest, "holds")
        self.assertIsNone(h["start_clock_offset_seconds"])
        self.assertIsNone(h["progress"]["max_absolute_error_seconds"])

    def test_no_borrowing_from_other_times_components_or_later_spawns(self):
        data = scenario()
        for r in data:
            if r["group_path"] in (USABLE, CTRL):
                r["time_ms"] += 1
        data.insert(-2, data.pop(1))
        _, dest = self.analyze(data)
        h, = read(dest, "holds")
        self.assertIsNone(h["target_confirmation"])
        self.assertIsNone(h["progress"])
        self.assertIsNone(h["ultimate_points"])
        self.assertEqual(h["start_inputs"], [])

    def test_invalid_packet_breaks_a_hold_and_keeps_windows(self):
        data = scenario()
        wrong = packet(True, ms=500, packet=13)
        wrong[-1]["bit_count"] = 31
        doc, dest = self.analyze(data[:15] + wrong + data[15:])
        self.assertEqual(doc["counts"]["rejected"], 1)
        h, = read(dest, "holds")
        self.assertEqual(h["status"], "interrupted")
        self.assertIsNone(h["end_user_index"])
        self.assertIsNone(h["progress"])
        rejected, = [r for r in read(dest, "users") if r["kind"] == "rejected"]
        self.assertEqual(rejected["windows"][-1]["raw_bits_hex"], i32(-1).hex())
        self.assertEqual(doc["counts"]["orphan_clears"], 1)

    def test_id_gaps_changes_without_a_target_and_open_holds(self):
        rows = [field(USER, 4, i32(3), packet=8), *packet(change=4),
                *packet(True, change=6, packet=12), *packet(change=7, packet=14)]
        doc, dest = self.analyze(rows)
        self.assertEqual(doc["counts"]["change_only"], 1)
        self.assertEqual(doc["counts"]["orphan_clears"], 1)
        self.assertEqual([x["status"] for x in read(dest, "holds")], ["interrupted", "open_at_end"])
        for end in (packet(True, ms=99, packet=11), packet(True, channel_index=7, packet=11)):
            doc, dest = self.analyze([*packet(), *end])
            self.assertEqual(doc["counts"]["orphan_clears"], 1)
            self.assertEqual(read(dest, "holds")[0]["status"], "interrupted")

    def test_two_clock_rewrite_splits_the_interval_without_fabricating_a_clear(self):
        data = scenario()
        rewrite = [field(USER, 4, i32(4), ms=350, packet=14),
                   field(USER, 5, f32(30.25), ms=350, packet=14),
                   field(USER, 7, f32(7.25), ms=350, packet=14)]
        data[16]["raw_bits"] = f32(1.75)
        data[19:26] = packet(True, change=5, ms=2100, packet=18)
        data[16:16] = [*rewrite, field(PAWN, 26, f32(30.25), ms=350, packet=14)]
        doc, dest = self.analyze(data)
        self.assertEqual(doc["counts"]["rewrites"], 1)
        before, after = read(dest, "holds")
        self.assertEqual((before["status"], before["elapsed_ms"], before["finish_type"]),
                         ("clock_replaced", 250, None))
        self.assertEqual((after["status"], after["elapsed_ms"], after["finish_type"]),
                         ("closed", 1750, 1))
        self.assertEqual(after["target_user_index"], 0)
        self.assertEqual(after["target_confirmation"], before["target_confirmation"])
        self.assertEqual(after["progress"]["first"]["value"], 1.75)
        self.assertEqual(before["progress"]["positive_samples"], 1)
        self.assertNotIn("CurrentUsingComponent", read(dest, "users")[1]["values"])
        for rows in (rewrite, [*packet(change=1), *rewrite],
                     [*packet(), *[{**r, "channel_index": 8} for r in rewrite]]):
            doc, dest = self.analyze(rows)
            self.assertEqual(doc["counts"]["unlinked_rewrites"], 1)
            self.assertFalse(doc["counts"]["open_at_end"])
            for h in read(dest, "holds"):
                self.assertEqual(h["status"], "interrupted")

    def test_trigger_without_reciprocal_target_and_assignment_gaps(self):
        data = scenario()
        data[13:15] = target(user=302, packet=12)
        data.insert(16, field(PS, 198, packed(0), ms=2000, packet=14))
        doc, dest = self.analyze(data, net={**NET, 302: ("InteractableUser", 300)})
        self.assertFalse(doc["counts"]["reciprocal_starts"])
        hold, = read(dest, "holds")
        self.assertIsNone(hold["progress"])
        self.assertIsNone(hold["ultimate_points"])
        self.assertEqual(hold["start_inputs"][0]["input"]["code"], 254)

    def test_conflicting_authority_and_bad_progress_do_not_compose(self):
        rows = scenario()
        rows[15]["value_f64"] = 36.0
        doc, dest = self.analyze(rows)
        self.assertEqual(doc["counts"]["rejected"], 1)
        self.assertIsNone(read(dest, "holds")[0]["progress"])
        bad, = read(dest, "rejections")
        self.assertEqual(bad["windows"][0]["physical_row_ordinal"], 15)
        data = scenario()
        data[15:15] = target(packet=13)
        doc, dest = self.analyze(data)
        self.assertFalse(doc["counts"]["reciprocal_starts"])
        self.assertIsNone(read(dest, "holds")[0]["target_confirmation"])

    def test_local_and_clock_rejections_precede_input_rejections(self):
        local = [(15, "raw_bits", b"\x01"), (15, "bit_count", 8)]
        clock = [(12, "raw_bits", f32(float("nan")))]
        input_row = [(5, "raw_bits", b"\x00"), (5, "bit_count", 8)]
        cases = (
            (local, ["scalar_width"]),
            (clock, ["nonfinite_clock"]),
            (input_row, ["input_input_width"]),
            (local + clock + input_row, ["scalar_width", "nonfinite_clock", "input_input_width"]),
        )
        for edits, expected in cases:
            rows = scenario()
            for index, key, value in edits:
                rows[index][key] = value
            root = self.tmp()
            export, dest = emit(root, rows), root / "out"
            with self.subTest(expected=expected):
                doc = tool.extract(export, dest)
                self.assertEqual(doc["input_sha256_before"], doc["input_sha256_after"])
                self.assertEqual((doc["counts"]["rejected"],
                                  [record["reason"] for record in read(dest, "rejections")]),
                                 (len(expected), expected))
                self.assertTrue((dest / "receipt.json").is_file())
                self.assertEqual(sorted(path.name for path in root.iterdir()), ["export", "out"])

    def test_malformed_target_and_unvalidated_build_stay_raw(self):
        rows = scenario()
        rows[13]["value_i64"] = 204
        doc, dest = self.analyze(rows)
        self.assertTrue(doc["counts"]["rejected"])
        self.assertIsNone(read(dest, "holds")[0]["target_confirmation"])
        self.assertEqual(len(read(dest, "rejections")[0]["windows"]), 2)
        doc, dest = self.analyze(packet(), build="++Ares-Core+release-12.10")
        self.assertEqual(doc["counts"]["rejected"], 1)
        self.assertEqual(read(dest, "holds"), [])
        self.assertEqual(read(dest, "users")[0]["kind"], "rejected")

    def test_cli_keeps_malformed_input_and_rejects_existing_target(self):
        root = self.tmp()
        rows = scenario()
        rows[5].update(raw_bits=b"\x01", bit_count=8)
        source, dest = emit(root, rows), root / "output"
        result, _, _ = run_cli(tool.main, "--export-dir", source, "--out-dir", dest)
        self.assertEqual(result, 1)
        self.assertEqual(read(dest, "holds")[0]["start_inputs"], [])
        self.assertTrue(read(dest, "rejections")[0]["input_record"]["data_parameter"]["raw_bits_hex"])
        before = (dest / "receipt.json").read_bytes()
        self.assertNotEqual(run_cli(tool.main, "--export-dir", source, "--out-dir", dest)[0], 0)
        self.assertEqual((dest / "receipt.json").read_bytes(), before)

    def test_malformed_manifest_is_rejected(self):
        self.assert_rejects_bad_manifest(tool.extract, emit(self.tmp(), []))


class InteractionEffectTests(TempDirTestCase):
    def source(self, *, actor=200, first=100, name="Default__Buff_InteractionFreeze_C", duplicate=False,
               malformed=False, deleted=True):
        root = self.tmp()
        net = {**NET, 32: ("AresAbilitySystem", actor), 321: (name, 333), 333: ("Example", None)}
        declared = {**NAMES, effects.GROUP: effects.DECLARED, effects.CNC: {1: effects.SCHEMA.active}}
        changes = [(7, effects.fields().items())]
        if duplicate:
            changes.append((8, effects.fields().items()))
        start = effects.native(effects.body(changes=changes), first)
        start["actor_net_guid"] = actor
        if malformed:
            start["bit_count"] -= 1
        rows = scenario()
        rows.insert(12, start)
        if deleted:
            end = effects.native(effects.body(3, 2, changes=[], deleted=[7]), 2084)
            end["actor_net_guid"] = actor
            rows.insert(17, end)
        source = emit(root, rows, declarations=declared, net=net)
        snapshot = effects.generate(root, [])
        for file in snapshot.glob("checkpoint_*.parquet"):
            file.rename(source / file.name)
        return source, root / "out"

    def test_effects_share_the_hold_scan_and_roll_back_independently_on_overflow(self):
        source, _ = self.source()
        self.assert_fields_passes_and_fallback(
            lambda export, out: tool.extract(export, out, with_effects=True), source, (1, 1), (4, 1),
            limit="extract_hold_interactions.PENDING_LIMIT")

    def test_effect_history_stays_distinct_from_the_hold(self):
        source, out = self.source()
        result = tool.extract(source, out, with_effects=True)
        child = (out / "effects" / "receipt.json").read_bytes()
        self.assertEqual(result["artifacts_sha256"]["effects/receipt.json"],
                         hashlib.sha256(child).hexdigest())
        self.assertIn("checkpoint_fields.parquet", result["input_sha256_before"])
        self.assertEqual(result["effect_counts"]["holds_with_observations"], 1)
        hold, = read(out, "holds")
        entry, = hold["interaction_effects"]
        self.assertEqual((entry["history"]["first_row_ordinal"], entry["history"]["replication_id"]), (12, 7))
        self.assertEqual((hold["end_ms"], entry["history"]["delete_time_ms"],
                          entry["delete_minus_end_ms"]), (2100, 2084, -16))
        self.assertEqual(read(out / "effects", "histories"), [entry["history"]])
        plain = out.parent / "plain"
        plain_result = tool.extract(source, plain)
        self.assertNotIn("effects/receipt.json", plain_result["artifacts_sha256"])
        self.assertFalse((plain / "effects").exists())
        self.assertNotIn("interaction_effects", read(plain, "holds")[0])

    def test_no_cross_actor_nearest_time_or_similarly_named_effect(self):
        for kw in (dict(actor=400), dict(first=101), dict(name="Example_InteractionFreeze_C"),
                   dict(name="Default__Buff_RemoveObject_C", actor=400),
                   dict(name="Default__Buff_RemoveObject_C", first=99),
                   dict(name="Default__Buff_Grenadier_AllyRechargingUsable_C", first=101),
                   dict(name="Default__Buff_RemoveObject_Variant_C"),
                   dict(name="Default__Buff_Grenadier_AllyRechargingUsable")):
            source, out = self.source(**kw)
            doc = tool.extract(source, out, with_effects=True)
            self.assertEqual(doc["counts"]["rejected"], 0)
            self.assertEqual(read(out, "holds")[0]["interaction_effects"], [])

    def test_removal_and_ally_recharge_use_the_original_history_and_signed_end_difference(self):
        for effect in ("Default__Buff_RemoveObject_C", "Default__Buff_Grenadier_AllyRechargingUsable_C"):
            with self.subTest(effect=effect):
                source, out = self.source(name=effect)
                doc = tool.extract(source, out, with_effects=True)
                self.assertEqual(doc["effect_counts"]["histories"], 1)
                self.assertEqual(doc["effect_counts"]["histories_without_start"], 0)
                hold, = read(out, "holds")
                history, = read(out / "effects", "histories")
                self.assertEqual(history["definition_path"], effect)
                self.assertEqual(hold["interaction_effects"], [
                    {"history": history, "delete_minus_end_ms": -16}])

    def test_multiple_matches_keep_both_ids_and_absent_deletions(self):
        source, out = self.source(duplicate=True, name="Default__BombInteractionBuff_C", deleted=False)
        doc = tool.extract(source, out, with_effects=True)
        self.assertEqual(doc["effect_counts"]["holds_with_multiple"], 1)
        self.assertEqual(doc["effect_counts"]["same_end"], 0)
        items = read(out, "holds")[0]["interaction_effects"]
        self.assertEqual([x["history"]["replication_id"] for x in items], [7, 8])
        self.assertEqual([x["delete_minus_end_ms"] for x in items], [None, None])

    def test_nested_window_rejection_propagates_and_retains_original_bits(self):
        source, out = self.source(malformed=True)
        code, _, _ = run_cli(tool.main, "--export-dir", source, "--out-dir", out, "--with-effects")
        self.assertEqual(code, 1)
        doc = json.loads((out / "receipt.json").read_text(encoding="utf-8"))
        self.assertEqual(doc["rejection_reasons"]["effect_window"], 1)
        self.assertEqual(len(read(out, "holds")), 1)
        rejected = read(out / "effects", "windows")[0]
        self.assertIsNone(rejected["delta"])
        self.assertEqual(bytes.fromhex(rejected["raw_bits_hex"]), effects.body().to_bytes()[0])
