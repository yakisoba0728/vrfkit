"""Local, synthetic evidence. No recordings, viewer installation or network."""
from __future__ import annotations

from copy import deepcopy
import json
import struct
import unittest

import pyarrow as pa

from support import (TempDirTestCase, declaration_groups, edit_rows, read_parquet, run_cli, write_manifest,
                     write_rows)

import mode_intake as m


BUILD = "++Ares-Core+release-13.11"
SYNTHETIC_STATE = "/Game/Fixture/State.State_C"
SYNTHETIC_MODE = "/Game/Fixture/Rules"
RECEIVER = "/Script/Fixture.Trace"
CRC = 3576505449


def export(root, mode="Bomb", *, checkpoints=2, build=BUILD):
    state, package = m.STATE[mode], m.PACKAGE[mode]
    groups = {state: {14: ("GameModeClass", CRC)}, m.team_state.BASE: {20: ("Wins", 1645329855),
                                                                      21: ("Points", 438473869)}}
    manifest = {"replay_build": build, "net_field_export_groups": declaration_groups(groups),
                "quality": {"checkpoints_enabled": bool(checkpoints),
                            "checkpoints": {"checkpoint_chunks": checkpoints}}}
    write_manifest(root, manifest)

    def table(name, rows, saved):
        if saved:
            name = "checkpoint_" + name
            rows = [dict(row, checkpoint_index=i, checkpoint_id="snapshot") for i in range(checkpoints)
                    for row in rows]
        columns = {k: pa.uint32() for k in rows[0]}
        for key in ("field_name", "class_path", "path", "group_path", "event", "checkpoint_id",
                    "rendered_name", "value_str"):
            if key in columns:
                columns[key] = pa.string()
        if "raw_bits" in columns:
            columns.update(raw_bits=pa.binary(), value_i64=pa.int64(), value_f64=pa.float64(),
                           value_bool=pa.bool_())
        write_rows(root / f"{name}.parquet", rows, pa.schema(columns))

    for saved in (False, True) if checkpoints else (False,):
        opened = dict(time_ms=10, packet_id=1, channel_index=3, actor_net_guid=2, event="open", class_path=state)
        base = dict(opened, channel_index=4, actor_net_guid=4, class_path=m.team_state.BASE)
        table("actors", [opened, base], saved)
        target = 9 if not saved else 13
        table("net_guids", [
            dict(net_guid=target, path=package.split("/")[-1] + "_C", outer_net_guid=target + 2),
            dict(net_guid=target + 2, path=package, outer_net_guid=None),
        ], saved)
        link = dict(time_ms=11, packet_id=2, channel_index=3, actor_net_guid=2, object_net_guid=None,
                    group_path=state, field_name="GameModeClass", handle=14, compatible_checksum=CRC,
                    bit_count=8, raw_bits=bytes([target * 2]), value_i64=None, value_str=None,
                    value_bool=None, value_f64=None)

        def score(handle, value, t):
            label, crc = groups[m.team_state.BASE][handle]
            return dict(link, actor_net_guid=4, channel_index=4, group_path=m.team_state.BASE, time_ms=t,
                        packet_id=t, handle=handle, field_name=label, compatible_checksum=crc,
                        bit_count=32, raw_bits=value.to_bytes(4, "little"), value_i64=value)

        rows = [link, score(20, 1, 12), score(21, 0, 12)]
        if not saved:
            rows.extend([score(21, 2, 13), score(20, 0, 14)])
        table("fields", rows, saved)
        if saved:
            table("export_groups", [
                dict(ordinal=i, path_name_index=i + 1, group_path=path, declared_slots=142 if i == 0 else 30)
                for i, path in enumerate(groups)
            ], True)
            table("export_fields", [
                dict(group_ordinal=i, path_name_index=i + 1, slot=h, handle=h, compatible_checksum=crc,
                     rendered_name=label, exported_flag=1)
                for i, members in enumerate(groups.values()) for h, (label, crc) in members.items()
            ], True)
    return manifest


def life_export(root):
    manifest = export(root, checkpoints=0)
    state = m.STATE["Bomb"]
    cache = state + m.phase_clocks.CNC
    reset = m.life_calls.RESET
    args = m.life_calls.SLOTS[reset]
    groups = manifest["net_field_export_groups"]
    groups[0]["fields"].extend(declaration_groups({state: {
        70: ("bIsMatchTimerPaused", 3295680208), 72: ("Phase", m.phase_clocks.INITIAL),
    }})[0]["fields"])
    groups.extend(declaration_groups({
        m.INVENTORY_PATH: {25: m.LIFE}, m.life_calls.ARGS[reset]: args,
        cache: {13: ("ClientResetRound", 2051274656), 33: (reset, 3355081948)},
    }))
    write_manifest(root, manifest)
    with edit_rows(root / "actors.parquet") as actors:
        actors.append(dict(actors[0], class_path=sorted(m.DIRECT)[0], actor_net_guid=6, channel_index=5))
    with edit_rows(root / "net_guids.parquet") as registry:
        registry.append(dict(net_guid=8, path="InventoryComponent", outer_net_guid=6))
    with edit_rows(root / "fields.parquet") as rows:
        head = dict(rows[0], time_ms=15, packet_id=15)
        rows.append(dict(head, field_name="ClientResetRound", group_path=cache, handle=13,
                         compatible_checksum=None, bit_count=0, raw_bits=None))
        life = dict(head, actor_net_guid=6, channel_index=5, object_net_guid=8, group_path=m.INVENTORY_PATH,
                    handle=25, compatible_checksum=m.LIFE[1], field_name=m.LIFE[0], bit_count=32)
        rows.append(dict(life, raw_bits=bytes(4), value_i64=0))
        for slot, (name, crc) in args.items():
            raw = b"\x0c" if not slot else struct.pack("<ddd", *([1.0 if slot == 3 else 0.0] * 3))
            rows.append(dict(head, time_ms=16, packet_id=16, group_path=cache, handle=33,
                             field_name=reset + "." + name, compatible_checksum=crc,
                             raw_bits=raw, bit_count=len(raw) * 8))
        rows.append(dict(life, time_ms=16, packet_id=17, raw_bits=struct.pack("<i", 1), value_i64=1))
        for flag in (True, False):
            rows.append(dict(head, time_ms=18, packet_id=18, handle=70, field_name="bIsMatchTimerPaused",
                             compatible_checksum=3295680208, bit_count=1, raw_bits=bytes([flag])))
        for code in (1, 2, 2, 3):
            rows.append(dict(head, time_ms=19, packet_id=19, handle=72, field_name="Phase",
                             compatible_checksum=m.phase_clocks.INITIAL, bit_count=8,
                             value_i64=code, raw_bits=bytes([code])))


def modifier_export(root):
    manifest = export(root, checkpoints=0, build=m.RELEASE_PREFIX + "13.01")
    prefix = "/Game/GameModes/Modifiers/"
    change = "ClientNotifyValueChanged"
    trigger = "ClientNotifyTriggered"
    specs = [(8, "GhostInputModifier", "BaseBoolInputModifier", change, "_h0"),
             (10, "InfiniteAbilitiesModifier", "BaseBoolModifier", change, "CallingPlayer"),
             (12, "EndGamePhaseModifier", "BaseTriggerModifier", trigger, "CallingPlayer")]
    with edit_rows(root / "actors.parquet") as actors:
        actors.append(dict(actors[0], channel_index=5, actor_net_guid=6, class_path=m.MANAGER))
    groups = {}
    with edit_rows(root / "net_guids.parquet") as registry, edit_rows(root / "fields.parquet") as rows:
        del rows[1:]  # This build predates the standalone team state.
        for obj, component, parent, method, first in specs:
            registry.append(dict(net_guid=obj, path=component, outer_net_guid=6))
            cache = f"{prefix}{component}.{component}_C_ClassNetCache"
            groups[cache] = {0: (method, 1213481835 if method == change else 1660444784)}
            group = f"{prefix}{parent}.{parent}_C:{method}"
            groups[group] = {0: ("CallingPlayer", 1044773357)}
            rows.append(dict(rows[0], group_path=cache, channel_index=5, actor_net_guid=6, object_net_guid=obj,
                             packet_id=3, time_ms=12, handle=0, raw_bits=b"\x1c", field_name=f"{method}.{first}",
                             compatible_checksum=None if first == "_h0" else 1044773357))
            if method == change:
                groups[group][1] = "NewValue", 2686166430
                if first != "_h0":
                    rows.append(dict(rows[-1], field_name=method + ".NewValue", compatible_checksum=2686166430,
                                     raw_bits=b"\x01", bit_count=1))
    manifest["net_field_export_groups"].extend(declaration_groups(groups))
    write_manifest(root, manifest)
    return manifest


class ExportTests(TempDirTestCase):
    def test_modifier_heads_preserve_omissions_and_never_identify_a_queue(self):
        root = self.tmp()
        modifier_export(root)
        result = m.inspect_export(root)
        self.assertEqual(result["mode"], "Bomb")
        self.assertNotIn("queue", result)
        counts = result["main"]
        self.assertEqual(counts["modifier_trigger_heads"], 1)
        self.assertEqual(counts["modifier_change_heads"], 2)
        self.assertEqual(counts["modifier_handle_only_heads"], 1)
        with self.assertRaisesRegex(m.Refusal, "unverified_profile"):
            m.inspect_export(root, expected="Custom")

    def test_modifier_heads_require_local_component_live_manager_and_exact_first_argument(self):
        for changes in ({"object_net_guid": 10}, {"channel_index": 4}, {"handle": 1},
                        {"field_name": "ClientNotifyValueChanged.CallingPlayer", "compatible_checksum": 1044773357},
                        {"compatible_checksum": 1044773357}, {"value_i64": 14}, {"raw_bits": b"\x00"},
                        {"raw_bits": b"\x1e"}, {"bit_count": 7}):
            root = self.tmp()
            modifier_export(root)
            with edit_rows(root / "fields.parquet") as rows:
                rows[1].update(changes)
            with self.subTest(changes=changes), self.assertRaises(m.Refusal):
                m.inspect_export(root)
        root = self.tmp()
        modifier_export(root)
        with edit_rows(root / "actors.parquet") as actors:
            actors.append(dict(actors[-1], event="close", packet_id=2, time_ms=11))
        with self.assertRaises(m.Refusal):
            m.inspect_export(root)

    def test_modifier_heads_do_not_cross_builds_or_borrow_missing_declarations(self):
        for key in ("receiver", "argument", "build"):
            root = self.tmp()
            manifest = modifier_export(root)
            if key == "build":
                manifest["replay_build"] = m.RELEASE_PREFIX + "13.00"
            else:
                path = "GhostInputModifier." if key == "receiver" else "BaseBoolInputModifier."
                group, = (g for g in manifest["net_field_export_groups"] if path in g["path"])
                if key == "receiver":
                    group["fields"][0]["compatible_checksum"] += 1
                else:
                    group["fields"].pop(0)
            write_manifest(root, manifest)
            with self.subTest(key=key), self.assertRaisesRegex(m.Refusal, "modifier_head"):
                m.inspect_export(root)

    def test_physical_tables_must_identify_their_stream(self):
        for saved, names in ((False, ("actors", "net_guids", "fields")), (True, m.TABLES)):
            for name in names:
                root = self.tmp()
                export(root)
                file = root / (("checkpoint_" if saved else "") + name + ".parquet")
                data = read_parquet(file)
                if saved:
                    data = data.drop_columns("checkpoint_id")
                else:
                    data = data.append_column("checkpoint_index", pa.array([0] * data.num_rows, pa.uint32()))
                write_rows(file, data.to_pylist(), data.schema)
                with self.subTest(saved=saved, name=name), self.assertRaises(m.Refusal):
                    m.inspect_export(root)

    def test_life_and_reset_pairing_uses_body_and_time_across_packets(self):
        root = self.tmp()
        life_export(root)
        counts = m.inspect_export(root)["main"]
        for key in ("reset_calls", "body_life_increments", "paired_respawns", "reset_round_calls",
                    "paused_true", "phase_initial", "phase_repeats"):
            self.assertEqual(counts[key], 1, key)
        self.assertEqual(counts["phase_changes"], 2)
        self.assertEqual(counts["pause_writes"], 2)
        with edit_rows(root / "fields.parquet") as rows:
            rows[11]["time_ms"] = 17
        counts = m.inspect_export(root)["main"]
        self.assertEqual(counts["paired_respawns"], 0)
        self.assertEqual(counts["unpaired_resets"], 1)
        self.assertEqual(counts["unpaired_increments"], 1)
        self.assertEqual(counts["resets_without_write"], 1)

    def test_a_first_life_number_of_one_still_has_no_observed_increment(self):
        root = self.tmp()
        life_export(root)
        with edit_rows(root / "fields.parquet") as rows:
            del rows[6]
        counts = m.inspect_export(root)["main"]
        self.assertEqual(counts["resets_at_initial"], 1)
        self.assertEqual(counts["body_life_initial"], 1)
        self.assertEqual(counts["unpaired_resets"], 1)
        self.assertEqual(counts["resets_without_write"], 0)
        self.assertEqual(counts["body_life_increments"], 0)
        self.assertEqual(counts["paired_respawns"], 0)

    def test_duplicate_same_tick_resets_do_not_claim_one_increment_twice(self):
        root = self.tmp()
        life_export(root)
        with edit_rows(root / "fields.parquet") as rows:
            rows[11:11] = deepcopy(rows[7:11])
        counts = m.inspect_export(root)["main"]
        self.assertEqual(counts["unpaired_resets"], 2)
        self.assertEqual(counts["unpaired_increments"], 1)
        self.assertEqual(counts["paired_respawns"], 0)

    def test_incomplete_calls_lifetime_edges_phase_and_pause_are_checked(self):
        for index, change in (
                (5, {"bit_count": 1}), (5, {"handle": 14}), (5, {"value_i64": 0}),
                (6, {"value_i64": 3}), (6, {"object_net_guid": 10}), (6, {"channel_index": 4}),
                (7, {"raw_bits": b"\x08"}), (8, {"packet_id": 17}), (9, {"field_name": "Other"}),
                (10, {"raw_bits": bytes(23)}), (11, {"bit_count": 31}), (12, {"value_bool": False}),
                (13, {"raw_bits": b"\x02"}), (14, {"value_i64": 2}),
                (15, {"value_i64": 4, "raw_bits": b"\x04"}), (16, {"packet_id": 18})):
            root = self.tmp()
            life_export(root)
            with edit_rows(root / "fields.parquet") as rows:
                rows[index].update(change)
            with self.subTest(index=index, change=change), self.assertRaises(m.Refusal):
                m.inspect_export(root)

    def test_measured_pairs_are_region_specific(self):
        self.assertEqual(sum(map(len, m.OBSERVED.values())), 37)
        self.assertEqual(len(m.STATE_SLOTS), 29)
        for mode, build in (("Bomb", "13.09"), ("Swiftplay", "13.06"), ("Bomb", "china-13.10"),
                            ("Deathmatch", "13.11"), ("Custom", "13.11"), ("Bomb", "13.12")):
            with self.subTest(mode=mode, build=build), self.assertRaisesRegex(m.Refusal, "unverified_profile"):
                m.require_profile(mode, m.RELEASE_PREFIX + build)

    def test_sparse_writes_and_reused_actor_and_checkpoint_ids(self):
        for mode in m.KNOWN:
            root = self.tmp()
            export(root, mode)
            result = m.inspect_export(root, expected=mode, require_checkpoints=True)
            self.assertEqual(result["mode"], mode)
            self.assertEqual(result["main"]["score_changes"], 2)
            self.assertEqual(result["main"]["explicit_zeros"], 2)
            self.assertEqual(result["main"]["score_decreases"], 1)
            self.assertEqual(result["checkpoints"]["streams"], 2)
            self.assertEqual(result["checkpoints"]["mode_writes"], 2)
            self.assertEqual(result["checkpoints"]["score_changes"], 0)
            self.assertEqual(result["checkpoints"]["single_counter_updates"], 4)

    def test_main_only_is_explicit_and_cannot_claim_checkpoint_coverage(self):
        root = self.tmp()
        export(root, checkpoints=0)
        result = m.inspect_export(root)
        self.assertFalse(result["checkpoints_enabled"])
        self.assertEqual(result["checkpoints"], {})
        with self.assertRaisesRegex(m.Refusal, "checkpoints_required"):
            m.inspect_export(root, require_checkpoints=True)
        with self.assertRaisesRegex(m.Refusal, "mode_mismatch"):
            m.inspect_export(root, expected="Swiftplay")
        with self.assertRaisesRegex(m.Refusal, "unverified_profile"):
            m.inspect_export(root, expected="Skirmish")
        (root / "checkpoint_actors.parquet").touch()
        with self.assertRaisesRegex(m.Refusal, "scope"):
            m.inspect_export(root)

    def test_manifest_cannot_hide_saved_rows(self):
        for enabled in (False, True):
            root = self.tmp()
            manifest = export(root, checkpoints=1 if enabled else 0)
            manifest["quality"]["checkpoints"]["checkpoint_chunks"] = 0 if enabled else 1
            write_manifest(root, manifest)
            with self.subTest(enabled=enabled), self.assertRaisesRegex(m.Refusal, "scope"):
                m.inspect_export(root)

    def test_neither_direction_can_borrow_a_table_or_a_declaration(self):
        for name in ("fields", "actors", "net_guids", "checkpoint_fields", "checkpoint_net_guids",
                     "checkpoint_actors", "checkpoint_export_fields", "checkpoint_export_groups"):
            root = self.tmp()
            export(root)
            with edit_rows(root / f"{name}.parquet") as rows:
                rows.pop(0)
            with self.subTest(name=name), self.assertRaises(m.Refusal):
                m.inspect_export(root)
        root = self.tmp()
        manifest = export(root)
        manifest["net_field_export_groups"][0]["fields"].clear()
        write_manifest(root, manifest)
        with self.assertRaisesRegex(m.Refusal, "declaration"):
            m.inspect_export(root)

    def test_actor_and_registry_conflicts_never_resolve_by_last_write(self):
        for name, patch in (
                ("actors", {"class_path": SYNTHETIC_STATE}), ("actors", {"actor_net_guid": 14}),
                ("actors", {"event": "close", "channel_index": 3}),
                ("net_guids", {"path": "Other_C"}), ("fields", {})):
            root = self.tmp()
            export(root)
            with edit_rows(root / f"{name}.parquet") as rows:
                rows.append(dict(rows[0], **patch))
            with self.subTest(name=name, patch=patch), self.assertRaises(m.Refusal):
                m.inspect_export(root)

    def test_exact_reference_and_actor_opening_per_stream(self):
        for change in (
                {"raw_bits": b"\x00"}, {"raw_bits": b"\x02"}, {"raw_bits": b"\x10"},
                {"raw_bits": b"\x13\x00", "bit_count": 16}, {"bit_count": 7},
                {"value_i64": 2}, {"value_bool": False}, {"channel_index": 5}, {"object_net_guid": 2},
                {"time_ms": 9}, {"packet_id": 0}, {"actor_net_guid": 4}, {"handle": 15},
                {"compatible_checksum": CRC + 1}, {"field_name": "Other"}, {"group_path": m.STATE["Swiftplay"]}):
            root = self.tmp()
            export(root, checkpoints=0)
            with edit_rows(root / "fields.parquet") as rows:
                rows[0].update(change)
            with self.subTest(change=change), self.assertRaises(m.Refusal):
                m.inspect_export(root)

    def test_checkpoint_join_width_parent_and_local_target(self):
        for name, index, change in (
                ("export_fields", 0, {"slot": 15}), ("export_fields", 0, {"path_name_index": 3}),
                ("export_fields", 0, {"group_ordinal": 2}), ("export_fields", 0, {"checkpoint_id": "other"}),
                ("export_groups", 0, {"declared_slots": 143}), ("fields", 0, {"raw_bits": b"\x12"}),
                ("fields", 0, {"checkpoint_index": 1}), ("actors", 0, {"checkpoint_id": "other"}),
                ("net_guids", 0, {"path": "BombGameMode_V2_C"}), ("net_guids", 0, {"outer_net_guid": 13}),
                ("net_guids", 1, {"outer_net_guid": 17}), ("net_guids", 1, {"path": m.PACKAGE["Swiftplay"]}),
                ("fields", 1, {"bit_count": 31}), ("fields", 2, {"value_i64": 1})):
            root = self.tmp()
            export(root)
            with edit_rows(root / f"checkpoint_{name}.parquet") as rows:
                rows[index].update(change)
            with self.subTest(name=name, change=change), self.assertRaises(m.Refusal):
                m.inspect_export(root)

    def test_cli_reports_only_public_aggregates(self):
        root = self.tmp()
        export(root)
        code, out, err = run_cli(m.main, "inspect", root, "--expect", "Bomb", "--require-checkpoints")
        self.assertEqual((code, err, json.loads(out)["mode"]), (0, "", "Bomb"))
        self.assertNotIn(str(root), out)
        self.assertNotIn("actor_net_guid", out)
        with edit_rows(root / "actors.parquet") as rows:
            rows[0]["class_path"] = "withheld"
        code, out, err = run_cli(m.main, "inspect", root)
        self.assertEqual((code, out, json.loads(err)["status"]), (1, "", "refused"))
        self.assertNotIn(str(root), err)
        self.assertNotIn("withheld", err)


def provenance(candidate, role, capture):
    mode = "Bomb" if role == "control" or candidate == "Custom" else candidate
    custom = candidate == "Custom" and role != "control"
    # Local source, variant, map and settings ordinals have no external identity.
    known = mode in m.KNOWN
    identity = ([m.STATE[mode], m.PACKAGE[mode], [142, 14, CRC]] if known
                else [SYNTHETIC_STATE, SYNTHETIC_MODE, [32, 7, 19]])
    rules = {
        "Team Deathmatch": {"limit": 2}, "Deathmatch": {"limit": 2},
        "Skirmish": {"sizes": [2, 2], "spawn": "respawn", "loadout": 1, "victory": "elimination"},
        "Escalation": {"last_stage": 3, "threshold": 3},
    }.get(mode, {})
    individual = mode == "Deathmatch"
    return dict(capture=capture, source="observer", ruleset=mode, queue="custom" if custom else "standard",
                variant=1, map=1, settings=1, build=BUILD, region="global",
                unit="player" if individual else "team", units=[0, 1, 2, 3] if individual else [0, 0, 1, 1],
                identity=identity, rules=rules)


def stream(p, role, saved, *, modifier="pause"):
    state, package, (slots, handle, crc) = p["identity"]
    link = dict(state=state, actor=2, channel=7, packet=1, name="GameModeClass",
                slots=slots, handle=handle, crc=crc, width=8, raw="12",
                objects=[[9, package.split("/")[-1] + "_C", 11], [11, package, None]])
    index, start = (0, 750) if saved else (None, 0)
    actors = [[2, state, 7, 0, None], [22, RECEIVER, 9, 0, 500]]
    declarations = {}
    windows = []
    now = start + p["capture"]
    mode = p["ruleset"]
    holdout = role == "holdout"
    custom = p["queue"] == "custom"
    individual = mode == "Deathmatch"

    def emit(op, *args, delta=None, simultaneous=False):
        nonlocal now
        h = sorted(m.OPS).index(op)
        declarations[op] = dict(receiver=RECEIVER, slots=32, handle=h, crc=51 + h, width=8,
                                shape=1, codes=[0])
        now += 0 if simultaneous else 1
        windows.append(dict(op=op, actor=22, channel=9, t=now, packet=len(windows) + 1, handle=h,
                            crc=51 + h, raw="00", width=8, shape=1, used=8, code=0, args=list(args), delta=delta))

    if saved:
        emit("live", 5)
        emit("score", 0, 7)
        outcome = dict(scores=[7] + [None] * max(p["units"]), winners=[], ranking=[], finish=None)
    else:
        if custom:
            emit("modifiers", 0, 0, 0)
        emit("warmup", 1)
        if individual:
            emit("score", 0, 4)
            emit("reset", 1)
        emit("live", 20)
        for i in range(1 + max(p["units"])):
            emit("score", i, 0)
        for i in range(len(p["units"])):
            emit("join", i, p["units"][i], 40 + i)
            emit("spawn", i, 20 + i)
            if mode == "Skirmish":
                emit("equip", i, p["rules"]["loadout"])
        emit("clock", 19)
        if custom and modifier == "pause":
            emit("modifiers", 1, 0, 0)
            emit("pause", 1)
            emit("clock", 19)
            emit("pause", 0)
            emit("modifiers", 0, 0, 0)
        if custom and modifier == "restore":
            emit("modifiers", 0, 1, 0)
            emit("reset", 20)
            emit("score", 0, 0)
            emit("score", 1, 0)
            emit("modifiers", 0, 0, 0)
        if mode in ("Team Deathmatch", "Escalation"):
            emit("stage", 0, 1)
            emit("equip", 0, 1)
        emit("death", 2, 22, 0, None if individual else 1)
        if individual or mode == "Team Deathmatch":
            emit("death", 3, 23, None, None, simultaneous=True)
        if custom and modifier == "respawn":
            emit("modifiers", 0, 0, 1)
        if mode == "Skirmish" and p["rules"]["spawn"] == "round":
            emit("reset", 20)
            emit("score", 0, 0)
            emit("score", 1, 0)
        emit("spawn", 2, 42)
        if custom and modifier == "respawn":
            emit("modifiers", 0, 0, 0)
        if mode == "Skirmish":
            emit("equip", 2, p["rules"]["loadout"])
            emit("death", 2, 42, 1, None)
            emit("death", 3, 23, 0, None)
        if mode in ("Team Deathmatch", "Escalation"):
            emit("credit", 0, 3)
            emit("stage", 0, 2)
            emit("equip", 0, 2)
            emit("orb", 0)
            if mode == "Escalation" and not holdout:
                emit("stage", 0, 3)
        score = 1 if holdout else 2
        emit("score", 0, score, delta=score)
        timed = holdout and mode in ("Team Deathmatch", "Escalation", "Deathmatch")
        if timed:
            emit("clock", 0)
        finish = "time" if timed else {"Skirmish": "elimination", "Escalation": "stage"}.get(mode, "score")
        emit("finish", finish, 0)
        outcome = dict(scores=[score] + [0] * max(p["units"]), winners=[0],
                       ranking=[1, 2, 2, 2] if individual else [], finish=finish)
    trace = dict(build=BUILD, index=index, windows=windows, outcome=outcome,
                 refusals=dict.fromkeys(m.NEGATIVES, 1))
    return dict(index=index, start=start, actors=actors, identity=link, declarations=declarations,
                rust=trace, python=deepcopy(trace), truth=deepcopy(dict(outcome, source="scoreboard")))


def dossier(candidate="Team Deathmatch", *, saved=True, modifier="pause", round_spawn=False):
    captures = []
    for i, role in enumerate(("discovery", "holdout", "control"), 1):
        p = provenance(candidate, role, i)
        if round_spawn and p["ruleset"] == "Skirmish":
            p["rules"]["spawn"] = "round"
        inventory = dict(header_strings=2, chunks=5, chunk_bytes=3000, event_groups=1, event_bytes=12,
                         duration_ms=900, checkpoints=[750] if saved else [])
        streams = [stream(p, role, False, modifier=modifier)]
        if saved:
            streams.append(stream(p, role, True))
        captures.append(dict(role=role, provenance=p, inventory=inventory, streams=streams))
    return dict(schema=1, candidate=candidate, captures=captures)


def observation(capture, op, *, saved=False, last=False, reader="rust"):
    rows = capture["streams"][int(saved)][reader]["windows"]
    return next(row for row in reversed(rows) if row["op"] == op) if last else next(
        row for row in rows if row["op"] == op)


def mirrored(capture, *, saved=False):
    s = capture["streams"][int(saved)]
    s["python"] = deepcopy(s["rust"])


class IntakeTests(TempDirTestCase):
    def test_five_complete_cases_never_enable_profiles(self):
        for candidate in m.CANDIDATES:
            data = dossier(candidate)
            before = deepcopy(data)
            result = m.verify_intake(data)
            self.assertEqual(result["status"], "ready_for_review")
            self.assertIs(result["profile_enabled"], False)
            self.assertEqual(result["main"]["streams"], 2)
            self.assertEqual(result["checkpoints"]["streams"], 2)
            self.assertEqual(result["control"]["main"]["streams"], 1)
            self.assertEqual(result["control"]["checkpoints"]["streams"], 1)
            self.assertEqual(result["main"]["negative_refusals"], 2 * len(m.NEGATIVES))
            self.assertEqual(result["main"]["verifier_refusals"], 2 * len(m.NEGATIVES))
            self.assertEqual(result["checkpoints"]["verifier_refusals"], 2 * len(m.NEGATIVES))
            self.assertEqual(result["checkpoints"]["live_change"], 0)
            self.assertEqual(before, data)
            with self.assertRaisesRegex(m.Refusal, "unverified_profile"):
                m.require_profile(candidate, BUILD)

    def test_tdm_timed_and_score_limit_and_separate_player_evidence(self):
        result = m.verify_intake(dossier(saved=False))
        self.assertEqual(result["checkpoints"], {})
        self.assertEqual(result["main"]["finish_time"], 1)
        self.assertEqual(result["main"]["finish_score"], 1)
        self.assertEqual(result["main"]["kills"], 2)
        self.assertEqual(result["main"]["assists"], 2)
        self.assertEqual(result["main"]["simultaneous"], 2)
        self.assertEqual(result["main"]["live_change"], 2)
        for op, args in (("death", [2, 22, 0, None]), ("stage", [0, 1]), ("clock", [20])):
            data = dossier()
            c = data["captures"][0]
            observation(c, op, last=op == "stage")["args"] = args
            mirrored(c)
            with self.subTest(op=op), self.assertRaises(m.Refusal):
                m.verify_intake(data)

    def test_refuse_unknown_or_relabelled_profiles_and_unauthenticated_controls(self):
        for change in ({"ruleset": "HURM"}, {"ruleset": "Custom"}, {"source": "parser"},
                       {"capture": 1}, {"queue": "custom"}, {"region": "china"}, {"variant": 2},
                       {"settings": 7}, {"build": BUILD + "-other"}, {"map": False},
                       {"unit": "player"}, {"units": [0, 2]}):
            data = dossier()
            data["captures"][1]["provenance"].update(change)
            with self.subTest(change=change), self.assertRaises(m.Refusal):
                m.verify_intake(data)
        for change in ({"ruleset": "Team Deathmatch"}, {"ruleset": "Skirmish"}, {"queue": "custom"}):
            data = dossier()
            data["captures"][2]["provenance"].update(change)
            with self.subTest(change=change), self.assertRaises(m.Refusal):
                m.verify_intake(data)
        data = dossier()
        data["candidate"] = "AbilityDraftArena"
        with self.assertRaisesRegex(m.Refusal, "unverified_profile"):
            m.verify_intake(data)

    def test_copying_the_discovery_run_is_not_an_independent_holdout(self):
        data = dossier("Deathmatch")
        data["captures"][1]["streams"] = deepcopy(data["captures"][0]["streams"])
        with self.assertRaisesRegex(m.Refusal, "duplicate_capture"):
            m.verify_intake(data)
        data = dossier()
        data["captures"][1]["role"] = "discovery"
        with self.assertRaisesRegex(m.Refusal, "role"):
            m.verify_intake(data)

    def test_mutation_controls_for_both_readers_and_both_streams(self):
        for saved in (False, True):
            for change in ({"handle": 30}, {"crc": 777}, {"actor": 2}, {"channel": 11}, {"shape": 2},
                           {"raw": ""}, {"raw": "0000"}, {"raw": "0w"}, {"width": 7}, {"used": 7},
                           {"code": True}, {"args": [0]}, {"args": [False, 0]}, {"delta": 0}):
                data = dossier()
                c = data["captures"][1]
                observation(c, "score", saved=saved).update(change)
                mirrored(c, saved=saved)
                with self.subTest(saved=saved, change=change), self.assertRaises(m.Refusal):
                    m.verify_intake(data)
            for fault in ("build", "lifetime", "layout", "identity", "object", "crc"):
                data = dossier()
                c = data["captures"][1]
                s = c["streams"][int(saved)]
                if fault == "build":
                    s["rust"]["build"] = BUILD + "x"
                if fault == "lifetime":
                    s["actors"][1][-1] = observation(c, "score", saved=saved)["packet"]
                if fault == "layout":
                    s["declarations"]["score"]["codes"].append(1)
                if fault == "identity":
                    s["identity"]["state"] = m.STATE["Bomb"]
                if fault == "object":
                    s["identity"]["objects"].pop()
                if fault == "crc":
                    s["identity"]["crc"] += 1
                mirrored(c, saved=saved)
                with self.subTest(saved=saved, fault=fault), self.assertRaises(m.Refusal):
                    m.verify_intake(data)

    def test_parity_requires_exact_windows_codes_deltas_and_results(self):
        for change in ({"raw": "01"}, {"args": [0, 0]}, {"t": 7}, {"code": 1}, {"delta": True}):
            data = dossier()
            c = data["captures"][1]
            observation(c, "score", last=True, reader="python").update(change)
            with self.subTest(change=change), self.assertRaisesRegex(m.Refusal, "parity"):
                m.verify_intake(data)
        for key, value in (("winners", [1]), ("scores", [0, 0]), ("finish", "draw")):
            data = dossier()
            s = data["captures"][1]["streams"][0]
            s["python"]["outcome"][key] = value
            with self.assertRaisesRegex(m.Refusal, "parity"):
                m.verify_intake(data)
            s["rust"]["outcome"][key] = value
            with self.assertRaisesRegex(m.Refusal, "outcome"):
                m.verify_intake(data)

    def test_independent_truth_gates_holdout_even_after_parity(self):
        for key, value in (("winners", []), ("finish", "score"), ("scores", [1, 0, 0, 1]),
                           ("ranking", [1, 2, 3, 4]), ("source", "decoder")):
            data = dossier("Deathmatch")
            data["captures"][1]["streams"][0]["truth"][key] = value
            with self.subTest(key=key), self.assertRaises(m.Refusal):
                m.verify_intake(data)
        data = dossier("Deathmatch")
        report = m.verify_intake(data)
        self.assertEqual(report["main"]["warmup_reset"], 2)
        self.assertEqual(report["main"]["tied"], 2)
        self.assertEqual(report["main"]["self_or_environment"], 2)

    def test_checkpoint_score_cannot_inherit_main_or_implicit_zero(self):
        for assumed in (0, 1):
            data = dossier()
            s = data["captures"][1]["streams"][1]
            s["truth"]["scores"][1] = assumed
            with self.assertRaisesRegex(m.Refusal, "holdout"):
                m.verify_intake(data)
        for k, v in (("start", 751), ("index", None), ("actors", [])):
            data = dossier()
            data["captures"][1]["streams"][1][k] = v
            with self.subTest(k=k), self.assertRaises(m.Refusal):
                m.verify_intake(data)

    def test_missing_and_disordered_checkpoint_inventory(self):
        for inventory in ({"checkpoints": [80, 70]}, {"checkpoints": [901]}, {"chunks": 1},
                          {"event_groups": 0}, {"duration_ms": 1}, {"header_strings": 0}):
            data = dossier()
            data["captures"][1]["inventory"].update(inventory)
            with self.subTest(inventory=inventory), self.assertRaises(m.Refusal):
                m.verify_intake(data)
        data = dossier()
        data["captures"][1]["inventory"]["checkpoints"] = []
        data["captures"][1]["streams"].pop()
        with self.assertRaisesRegex(m.Refusal, "checkpoint_coverage"):
            m.verify_intake(data)

    def test_controls_and_unknown_codes_are_preserved(self):
        for key in m.NEGATIVES:
            data = dossier()
            c = data["captures"][1]
            c["streams"][0]["rust"]["refusals"][key] = 0
            mirrored(c)
            with self.subTest(key=key), self.assertRaises(m.Refusal):
                m.verify_intake(data)
        data = dossier("Skirmish")
        c = data["captures"][1]
        observation(c, "finish")["code"] = 93
        mirrored(c)
        with self.assertRaises(m.Refusal) as raised:
            m.verify_intake(data)
        self.assertEqual(raised.exception.codes, (93,))

    def test_declarations_cannot_expand_holdout_codes_or_mix_receiver_shapes(self):
        for saved in (False, True):
            data = dossier()
            for capture in data["captures"][:2]:
                capture["streams"][int(saved)]["declarations"]["score"]["codes"].append(7)
            c = data["captures"][1]
            observation(c, "score", saved=saved)["code"] = 7
            mirrored(c, saved=saved)
            with self.assertRaisesRegex(m.Refusal, "unwitnessed_code") as refusal:
                m.verify_intake(data)
            self.assertEqual(refusal.exception.codes, (7,))
        for change in ("receiver_size", "handle_crc"):
            data = dossier()
            declarations = data["captures"][0]["streams"][0]["declarations"]
            if change == "receiver_size":
                declarations["score"]["slots"] += 1
            else:
                declarations["score"]["handle"] = declarations["join"]["handle"]
            with self.subTest(change=change), self.assertRaisesRegex(m.Refusal, "declaration"):
                m.verify_intake(data)

    def test_holdout_cannot_use_an_operation_only_declared_in_main(self):
        data = dossier()
        for capture in data["captures"][:2]:
            main, saved = capture["streams"]
            saved["declarations"]["clock"] = deepcopy(main["declarations"]["clock"])
        c = data["captures"][1]
        sample = dict(observation(c, "clock"), t=800, packet=8, args=[2])
        c["streams"][1]["rust"]["windows"].append(sample)
        mirrored(c, saved=True)
        with self.assertRaisesRegex(m.Refusal, "unwitnessed_code"):
            m.verify_intake(data)

    def test_receiver_channels_can_be_reused_only_after_close(self):
        for opened in (0, 499, 500):
            data = dossier()
            actors = data["captures"][1]["streams"][1]["actors"]
            actors.append([44, RECEIVER, 9, opened, None])
            if opened == 500:
                self.assertEqual(m.verify_intake(data)["status"], "ready_for_review")
            else:
                with self.subTest(opened=opened), self.assertRaisesRegex(m.Refusal, "lifetime"):
                    m.verify_intake(data)

    def test_sparse_score_cannot_decrease_or_disappear_without_reset(self):
        data = dossier("Deathmatch")
        c = data["captures"][1]
        rows = c["streams"][0]["rust"]["windows"]
        rows[:] = [row for row in rows if row["op"] != "reset"]
        mirrored(c)
        with self.assertRaisesRegex(m.Refusal, "implicit_reset"):
            m.verify_intake(data)
        data = dossier("Deathmatch")
        c = data["captures"][0]
        rows = c["streams"][0]["rust"]["windows"]
        rows[:] = [r for r in rows if r["op"] != "score" or r["args"][0] != 3]
        mirrored(c)
        with self.assertRaisesRegex(m.Refusal, "winner"):
            m.verify_intake(data)

    def test_death_requires_current_body_and_spawn_requires_a_new_one(self):
        for op, args in (("death", [2, 23, 0, 1]), ("spawn", [2, 22]),
                         ("spawn", [1, 42]), ("death", [2, 22, 0, 2])):
            data = dossier()
            c = data["captures"][1]
            observation(c, op, last=op == "spawn")["args"] = args
            mirrored(c)
            with self.subTest(op=op, args=args), self.assertRaises(m.Refusal):
                m.verify_intake(data)

    def test_membership_and_controller_reuse_need_an_observed_disconnect(self):
        for args in ([3, 0, 43], [3, 1, 40], [0, 0, 43]):
            data = dossier()
            c = data["captures"][1]
            observation(c, "join", last=True)["args"] = args
            mirrored(c)
            with self.subTest(args=args), self.assertRaises(m.Refusal):
                m.verify_intake(data)
        timeline = m._Timeline(provenance("Skirmish", "discovery", 1), False)

        def apply(op, *args):
            timeline.apply(dict(op=op, args=list(args), t=0, delta=None))

        apply("warmup", 5)
        apply("join", 0, 0, 9)
        apply("spawn", 0, 7)
        apply("disconnect", 0)
        with self.assertRaisesRegex(m.Refusal, "roster"):
            apply("spawn", 0, 8)
        apply("join", 0, 0, 11)
        apply("spawn", 0, 8)
        self.assertEqual(timeline.counts["respawn"], 0)

    def test_skirmish_requires_variant_roster_sizes_loadout_and_spawn_policy(self):
        for change in ({"sizes": [1, 3]}, {"loadout": 0}, {"spawn": "round"},
                       {"spawn": "guessed"}, {"victory": "time"}):
            data = dossier("Skirmish")
            for c in data["captures"][:2]:
                c["provenance"]["rules"].update(change)
            with self.subTest(change=change), self.assertRaises(m.Refusal):
                m.verify_intake(data)

    def test_skirmish_round_spawn_loadout_and_last_live_unit(self):
        data = dossier("Skirmish", round_spawn=True)
        counts = m.verify_intake(data)["main"]
        self.assertEqual((counts["reset"], counts["respawn"]), (2, 2))
        for change in ("enemy_alive", "wrong_loadout", "missing_loadout", "false_winner"):
            data = dossier("Skirmish")
            c = data["captures"][0]
            rows = c["streams"][0]["rust"]["windows"]
            if change == "enemy_alive":
                rows.remove(observation(c, "death", last=True))
            elif change == "wrong_loadout":
                observation(c, "equip")["args"][1] += 1
            elif change == "missing_loadout":
                rows.remove(observation(c, "equip", last=True))
            else:
                observation(c, "finish")["args"] = ["elimination", 1]
            mirrored(c)
            with self.subTest(change=change), self.assertRaisesRegex(m.Refusal, "loadout|elimination"):
                m.verify_intake(data)

    def test_deathmatch_draw_verifies_competition_ranking_and_rejects_a_false_leader(self):
        data = dossier("Deathmatch")
        c = data["captures"][1]
        s = c["streams"][0]
        rows = s["rust"]["windows"]
        score = observation(c, "score", last=True)
        rows.insert(rows.index(score) + 1, dict(score, args=[1, 1]))
        observation(c, "finish")["args"] = ["draw"]
        for view in (s["truth"], s["rust"]["outcome"]):
            view.update(scores=[1, 1, 0, 0], winners=[], ranking=[1, 1, 3, 3], finish="draw")
        mirrored(c)
        self.assertEqual(m.verify_intake(data)["main"]["finish_draw"], 1)
        observation(c, "finish")["args"] = ["time", 0]
        mirrored(c)
        with self.assertRaisesRegex(m.Refusal, "winner"):
            m.verify_intake(data)

    def test_escalation_needs_progress_credit_weapon_change_and_a_final_stage(self):
        for op, args in (("equip", [0, 1]), ("credit", [0, 2]), ("stage", [0, 2])):
            data = dossier("Escalation")
            c = data["captures"][0]
            observation(c, op, last=True)["args"] = args
            mirrored(c)
            with self.subTest(op=op), self.assertRaises(m.Refusal):
                m.verify_intake(data)
        data = dossier("Escalation")
        c = data["captures"][0]
        observation(c, "equip", last=True)["t"] = observation(c, "stage")["t"]
        mirrored(c)
        with self.assertRaisesRegex(m.Refusal, "clock"):
            m.verify_intake(data)

    def test_time_limit_and_phase_clock_cannot_be_inferred(self):
        for op, args, last in (("clock", [1], True), ("clock", [21], False), ("live", [-1], False)):
            data = dossier()
            c = data["captures"][1]
            observation(c, op, last=last)["args"] = args
            mirrored(c)
            with self.subTest(op=op, args=args), self.assertRaises(m.Refusal):
                m.verify_intake(data)
        data = dossier()
        for capture in data["captures"][:2]:
            capture["provenance"]["rules"]["limit"] = 3
        with self.assertRaisesRegex(m.Refusal, "limit"):
            m.verify_intake(data)

    def test_custom_requires_paired_standard_capture_and_one_modifier_at_a_time(self):
        for k, v in (("queue", "custom"), ("variant", 2), ("map", 2), ("settings", 2), ("ruleset", "Swiftplay")):
            data = dossier("Custom")
            data["captures"][2]["provenance"][k] = v
            with self.subTest(key=k), self.assertRaises(m.Refusal):
                m.verify_intake(data)
        for n, args in ((0, [1, 0, 0]), (1, [1, 1, 0]), (1, [0, 0, 0]), (1, [0, 1, 0]), (2, [0, 0, 1])):
            data = dossier("Custom")
            c = data["captures"][0]
            rows = c["streams"][0]["rust"]["windows"]
            [r for r in rows if r["op"] == "modifiers"][n]["args"] = args
            mirrored(c)
            with self.subTest(n=n, args=args), self.assertRaises(m.Refusal):
                m.verify_intake(data)

    def test_custom_clock_must_stop_while_paused(self):
        data = dossier("Custom")
        c = data["captures"][0]
        observation(c, "clock", last=True)["args"] = [18]
        mirrored(c)
        with self.assertRaisesRegex(m.Refusal, "paused_clock"):
            m.verify_intake(data)

    def test_custom_needs_a_witnessed_effect_after_the_off_baseline(self):
        for effect in ("pause", "restore", "respawn"):
            report = m.verify_intake(dossier("Custom", modifier=effect))
            self.assertEqual(report["main"]["modified_" + effect], 2)
            self.assertFalse(report["control"]["main"]["modifiers"])
        with self.assertRaisesRegex(m.Refusal, "modifier_effect"):
            m.verify_intake(dossier("Custom", modifier=None))
        data = dossier("Custom")
        c = data["captures"][0]
        windows = c["streams"][0]["rust"]["windows"]
        windows.pop(0)
        mirrored(c)
        with self.assertRaisesRegex(m.Refusal, "modifier_baseline"):
            m.verify_intake(data)

    def test_json_and_error_output_do_not_echo_private_fields(self):
        root = self.tmp()
        path = root / "trace"
        data = dossier("Custom")
        path.write_text(json.dumps(data), encoding="ascii")
        code, out, err = run_cli(m.main, "verify", path)
        self.assertEqual((code, err), (0, ""))
        self.assertEqual(json.loads(out)["status"], "ready_for_review")
        for text in (str(root), "actor_net_guid", RECEIVER, m.STATE["Bomb"], "raw"):
            self.assertNotIn(text, out)
        c = data["captures"][1]
        observation(c, "score")["op"] = "withheld"
        mirrored(c)
        for doc in (json.dumps(data), '{"schema":1,"schema":1}', '{"schema":NaN}', "{withheld"):
            path.write_text(doc, encoding="ascii")
            code, out, err = run_cli(m.main, "verify", path)
            self.assertEqual((code, out), (1, ""))
            self.assertFalse(json.loads(err)["profile_enabled"])
            self.assertNotIn("withheld", err)
            self.assertNotIn(str(path), err)


if __name__ == "__main__":
    unittest.main()
