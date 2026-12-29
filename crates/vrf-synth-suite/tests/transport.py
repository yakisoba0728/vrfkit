"""Independent contracts for the wire-to-table boundary and report publication."""

from __future__ import annotations

import hashlib
import itertools
import struct

import pyarrow as pa
import pyarrow.parquet as pq
from oracles import CASES, check, rounds

# Each token pins a column name, logical Arrow type and nullability, in order.
# d is a dictionary with signed Int32 indices. A trailing ? is nullable.
TYPES = {
    pa.uint8(): "u8",
    pa.uint32(): "u32",
    pa.uint64(): "u64",
    pa.int32(): "i32",
    pa.int64(): "i64",
    pa.float32(): "f32",
    pa.float64(): "f64",
    pa.binary(): "bytes",
    pa.string(): "str",
    pa.bool_(): "bool",
    pa.dictionary(pa.int32(), pa.string()): "d",
}
MAIN = {
    "fields": """
        time_ms:u32 packet_id:u32 channel_index:u32 actor_net_guid:u32 object_net_guid:u32?
        group_path:d handle:u32 field_name:d? compatible_checksum:u32? bit_count:u32
        raw_bits:bytes? value_i64:i64? value_f64:f64? value_bool:bool? value_str:d?""",
    "movement": """
        time_ms:u32 packet_id:u32 character_net_guid:u32 pos_x:f32 pos_y:f32 pos_z:f32
        yaw:f32 pitch:f32 vel_x:f32 vel_y:f32 vel_z:f32 timestamp:u32
        movement_state:u8 move_type:u8""",
    "actors": """
        time_ms:u32 packet_id:u32 channel_index:u32 actor_net_guid:u32 event:str
        class_path:d? archetype_path:d? spawn_x:f32? spawn_y:f32? spawn_z:f32?
        spawn_pitch:f32? spawn_yaw:f32? spawn_roll:f32? spawn_vx:f32? spawn_vy:f32? spawn_vz:f32?""",
    "net_guids": "net_guid:u32 path:d outer_net_guid:u32?",
    "events": """
        id:str group:d metadata:str time1:u32 time2:u32 payload_size:i32 raw_payload:bytes
        word0:u32? word1:u32? payload_tag:u32? payload_name:str? payload_seconds:f32?""",
    "partials": """
        source:str checkpoint_id:str? payload_kind:str reason:str source_packet_id:i32
        source_payload_bit_offset:i64 rejection_packet_id:i32? channel_index:u32 channel_sequence:i32
        open:bool close:bool dormant:bool replication_paused:bool reliable:bool partial:bool
        partial_initial:bool partial_final:bool has_package_map_exports:bool has_must_be_mapped_guids:bool
        close_reason:u8 source_payload_bit_count:i32 bit_count:u64 raw_bits:bytes""",
}
SAVED = {
    **{key: MAIN[key] for key in ("actors", "net_guids", "fields")},
    "blocks": """
        block_index:u32 time_ms:u32 packet_id:u32 channel_index:u32 actor_net_guid:u32
        object_net_guid:u32? class_net_guid:u32? outer_net_guid:u32? has_rep_layout:bool
        is_actor:bool is_deleted:bool is_stably_named:bool delete_flags:u8 resolved_group_path:str
        group_resolution_source:str group_declared:bool resolution_memo_hit:bool function_count:u32
        function_count_source:str actor_archetype_path:str? actor_archetype_outer_path:str?
        actor_guid_path:str? class_guid_path:str? object_guid_path:str? object_outer_path:str?
        field_row_start:u64 field_row_count:u32""",
    "guid_entries": """
        ordinal:u32 net_guid:u32 outer_net_guid:u32 path_is_string:bool
        literal_path:str? name_index:u32? flags:u8""",
    "export_groups": "ordinal:u32 path_name_index:u32 group_path:str declared_slots:u32",
    "export_fields": """
        group_ordinal:u32 path_name_index:u32 slot:u32 handle:u32 compatible_checksum:u32
        rendered_name:str exported_flag:u8 fname_kind:u8 fname_base:str? fname_index:u32?
        fname_number:i32?""",
}
SCHEMAS = {
    **MAIN,
    **{"checkpoint_" + k: "checkpoint_index:u32 checkpoint_id:str " + v for k, v in SAVED.items()},
}


def schemas(case, out):
    for table, expected in SCHEMAS.items():
        actual = pq.read_schema(out / (table + ".parquet"))
        signature = [f"{f.name}:{TYPES[f.type]}" + ("?" if f.nullable else "") for f in actual]
        check(f"{case}/E/schema/{table}", signature, expected.split(), at=(-1,))


def raw_motion(case, out):
    """Compare source order before the player, correction and reset folds."""
    f = CASES[case]
    if case in ("s7", "swift-cn", "overtime"):
        rows = [
            (1500 + 2000 * i, 40 + 2 * p, i + 100 * p, 0)
            for i in range(f["played"])
            for p in range(2)
        ]
        if case != "overtime":
            rows.insert(2, (2280, 40, 60, 0))
    else:
        clocks = (1125, 2000, 6125, 7000) if case == "switch-tie" else (1125, 2000)
        rows = [(t, 40 + 2 * p, 100 * p, 0) for t in clocks for p in range(f["active"])]
    if case == "s1":
        # A float32 round trip retains the actual invalid observation in Parquet.
        (huge,) = struct.unpack("<f", struct.pack("<f", 1e18))
        rows += [
            (2980, 40, 20, 0),
            (3000, 42, 110, 0),
            (3010, 42, 111, 0),
            (3981, 40, 30, 0),
            (4010, 42, 112, 0),
            (4020, 42, 113, 0),
            (4510, 40, -50000, -50000),
            (4520, 40, 40, 0),
            (5021, 42, 114, 0),
            (5030, 42, 115, 0),
            (5510, 40, huge, 0),
            (5520, 40, 50, 0),
            (6500, 40, 59, 0),
            (6500, 40, 60, 0),
            (6510, 40, 61, 0),
            (6520, 40, 62, 0),
            (6530, 40, 62, 500),
            (6540, 40, 62, 501),
            (7700, 60, 70, 0),
            (8600, 60, 82, 0),
        ]
    if case == "s3":
        rows += [(43980, 40, 16, 0), (44681, 42, 110, 0)]
    fields = [
        "time_ms",
        "character_net_guid",
        "pos_x",
        "pos_y",
        "pos_z",
        "yaw",
        "pitch",
        "vel_x",
        "vel_y",
        "vel_z",
        "timestamp",
    ]
    motion = pq.read_table(out / "movement.parquet").to_pylist()
    check(
        case + "/E/pose-values",
        [[r[k] for k in fields] for r in motion],
        [[t, body, x, 100, z, 90, 0, 0, 0, 0, t] for t, body, x, z in rows],
        at=(-1, 2),
    )
    check(
        case + "/E/packet-order",
        [a["packet_id"] < b["packet_id"] for a, b in itertools.pairwise(motion)],
        [True] * (f["movement"] - 1),
    )


# Inputs consumed by the standalone match report, including the labelled events.
REPORT_INPUTS = (
    "manifest.json",
    "actors.parquet",
    "net_guids.parquet",
    "fields.parquet",
    "events.parquet",
)
REPORT_STREAMS = (
    "contacts",
    "rejections",
    "rounds",
    "scoreboard",
    "signals",
    "trades",
    "ultimate_events",
)


def hashes(folder, names):
    return {name: hashlib.sha256((folder / name).read_bytes()).hexdigest() for name in names}


def receipt(case, out, dest, captured, report):
    for key in ("input_sha256_before", "input_sha256_after"):
        check(f"{case}/P/{key}", report[key], captured)
    check(case + "/P/inputs-preserved", hashes(out, REPORT_INPUTS), captured)
    files = [s + ".ndjson" for s in REPORT_STREAMS]
    if case not in ("bad-phase", "no-reviver"):
        files += ["match.json", "players.parquet", "rounds.parquet", "player_rounds.parquet"]
    check(
        case + "/P/files", sorted(p.name for p in dest.iterdir()), sorted([*files, "receipt.json"])
    )
    check(case + "/P/output-sha256", report["output_sha256"], hashes(dest, files))


def published(case, dest, match):
    """Typed reports and JSON share the same rows. Check roles against the recipe."""
    for table in ("players", "rounds"):
        typed = pq.read_table(dest / (table + ".parquet"))
        if typed.to_pylist() != match[table]:
            raise AssertionError(f"{case}/P/{table} JSON and Parquet differ")
    f = CASES[case]
    types = [
        pa.int32(),
        pa.uint32(),
        pa.string(),
        pa.string(),
        pa.uint32(),
        pa.bool_(),
        pa.bool_(),
        pa.bool_(),
    ]
    keys = [
        "round_number",
        "player_state_net_guid",
        "team",
        "role",
        "body_at_buy_end",
        "team_won",
        "has_played_result",
        "confirmed_team_won",
    ]
    table = pq.read_table(dest / "player_rounds.parquet", columns=keys)
    check(
        case + "/P/participant-types",
        [str(field.type) for field in table.schema],
        [str(t) for t in types],
    )
    expected = []
    for i, _, _, _, _, attacker, winner, _ in rounds(case):
        for p in range(f["roster"]):
            team = "Red" if p < f["roster"] // 2 else "Blue"
            role = "attacker" if team == attacker else "defender"
            body = 40 + 2 * p if p < f["active"] else None
            confirmed = case != "award"
            expected.append(
                [
                    i,
                    20 + 2 * p,
                    team,
                    role,
                    body,
                    team == winner,
                    confirmed,
                    team == winner if confirmed else None,
                ]
            )
    check(
        case + "/P/participants",
        [[r[k] for k in keys] for r in table.to_pylist()],
        expected,
        at=(-1, 4),
    )
