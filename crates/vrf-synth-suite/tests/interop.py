"""Cross-check the synthetic exports with the installed Arrow reader and tools."""

import contextlib
import hashlib
import io
import json
from pathlib import Path
import shutil
import struct
import sys

import pyarrow as pa
import pyarrow.parquet as pq

sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from vrfkit_tools.cli import main

MAIN = {"actors", "movement", "fields", "net_guids", "events", "partials"}
SAVED = {"checkpoint_" + name for name in (
    "actors", "fields", "net_guids", "blocks", "guid_entries", "export_groups", "export_fields"
)}
INPUTS = {"manifest.json", "actors.parquet", "fields.parquet", "net_guids.parquet", "events.parquet"}


def require(ok, label):
    if not ok:
        raise ValueError(label)


def unique(pairs):
    result = dict(pairs)
    require(len(result) == len(pairs), "duplicate JSON key")
    return result


def reject_number(_):
    raise ValueError("nonfinite JSON value")


def decode(raw):
    return json.loads(raw.decode("utf-8"), object_pairs_hook=unique, parse_constant=reject_number)


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def tool(args, source, dest, rejected=False):
    with contextlib.redirect_stderr(io.StringIO()), contextlib.redirect_stdout(io.StringIO()):
        code = main([*args, str(source), "-o", str(dest)])
    require(code == int(rejected), f"unexpected {' '.join(args)} status")


def rounds(case, rows):
    count = {"overtime": 40, "swift-cn": 8, "s7": 8, "s4": 3,
             "s3": 2, "reopen": 2, "section-invalid": 2, "switch-tie": 2}.get(case, 1)
    require(len(rows) == count, "round count")
    for i, row in enumerate(rows):
        stride = 2000 if count >= 8 else 58000 if case in ("s3", "reopen", "section-invalid") else 5000
        reset = 1000 + stride * i
        expected = (i, 7 if case == "clip" else i, reset, reset + 125, reset + (500 if count >= 8 else 1000))
        require(tuple(row[k] for k in ("round_ordinal", "round_number", "reset_ms", "start_ms", "buy_end_ms"))
                == expected, "round clocks or original numbering")
        require(row["score_award"] == (case == "award"), "award")
    if case in ("s3", "reopen", "section-invalid"):
        require((rows[0]["plant_ms"], rows[0]["defuse_ms"]) == (48000, 57500), "objective clocks")
    if case == "switch-tie":
        require(rows[1]["side_switch_ms"] == rows[1]["start_ms"], "switch tie")


def participants(case, report, rows):
    match = decode((report / "match.json").read_bytes())
    for name in ("players", "rounds"):
        require(pq.read_table(report / (name + ".parquet")).to_pylist() == match[name], "typed report differs")
    players = 10 if case == "short-handed" else 6 if case in ("s2", "lag", "duel", "reuse") else 2
    active = players - int(case == "short-handed")
    require(len(match["players"]) == players, "roster size")
    table = pq.read_table(report / "player_rounds.parquet")
    keys = ("round_number", "player_state_net_guid", "team", "role", "body_at_buy_end",
            "team_won", "has_played_result", "confirmed_team_won")
    expected = []
    for i in range(len(rows)):
        switch = 4 if case in ("s7", "swift-cn") else 1 if case in ("s4", "switch-tie") else 12
        attack = "Red" if i < switch or (i >= 24 and i % 2 == 0) else "Blue"
        for slot in range(players):
            team = "Red" if slot < players // 2 else "Blue"
            offense = team == attack
            body = 40 + 2 * slot if slot < active else None
            played = case != "award"
            won = offense if case == "s4" and i == 0 else not offense
            expected.append((i, 20 + 2 * slot, team, "attacker" if offense else "defender",
                             body, won, played, won if played else None))
    actual = [tuple(row[k] for k in keys) for row in table.to_pylist()]
    require(actual == expected, "player-round role or membership")


def check_movement_schema(table):
    fields = [
        ("time_ms", pa.uint32()), ("packet_id", pa.uint32()), ("character_net_guid", pa.uint32()),
        *((name, pa.float32()) for name in ("pos_x", "pos_y", "pos_z", "yaw", "pitch", "vel_x", "vel_y", "vel_z")),
        ("timestamp", pa.uint32()), ("movement_state", pa.uint8()), ("move_type", pa.uint8()),
    ]
    expected = pa.schema(pa.field(name, kind, nullable=False) for name, kind in fields)
    require(table.schema == expected, "movement schema changed")


def mutate_velocity(source, table, lines):
    """Change one valid float in a private copy and follow it through the consumer."""
    edited = shutil.copytree(source, source.parent / "edited")
    dest = source.parent / "edited-bundle"
    rows = table.to_pylist()
    expected = [decode(line) for line in lines]
    require(rows[0]["vel_x"] != 37.5, "ineffective velocity mutation")
    rows[0]["vel_x"] = 37.5
    expected[0]["velocity"]["x"] = 37.5
    pq.write_table(pa.Table.from_pylist(rows, schema=table.schema), edited / "movement.parquet", compression="zstd")
    tool(["valplay"], edited, dest)
    mutated = [decode(line) for line in (dest / "movement.ndjson").read_bytes().splitlines()]
    require(mutated == expected, "one changed velocity must propagate to exactly one output cell")


def select(rows, *keys):
    return [tuple(row[k] for k in keys) for row in rows]


def domain_views(case, source):
    def extract(name, rejected=False):
        dest = source.parent / name
        tool(["extract", name], source, dest, rejected)
        return dest

    def streams(name, rejected=False, **counts):
        dest = extract(name, rejected)
        receipt = decode((dest / "receipt.json").read_bytes())
        require(all(receipt["counts"][k] == value for k, value in counts.items()), f"{name} counts")
        if rejected:
            require(receipt["rejection_reasons"] == {"location_projectiles": 1}, "wrong ray refusal")
        return dest

    def lines(folder, name):
        return [decode(line) for line in (folder / f"{name}.ndjson").read_bytes().splitlines()]

    if case == "duel":
        rows = pq.read_table(extract("damage_events")).to_pylist()
        require(select(rows, "time_ms", "victim_actor_net_guid", "damager_player_state", "killed")
                == [(3000, 46, 20, True), (4050, 46, 20, True)], "paired damage attribution")
    elif case == "s2":
        require(not extract("damage_events", rejected=True).exists(), "ambiguous damage published")
        streams("lives", resets=7, revivals=6, damage=12)
    elif case == "s3":
        rows = pq.read_table(extract("spike_carrier")).to_pylist()
        require(select(rows, "from_ms", "to_ms", "carrier_pawn_guid", "owner_net_guid") == [
            (4100, 44100, 40, 40), (44100, 44100, 40, 62),
            (44100, 45000, 42, 62), (46010, 48001, 40, 40),
        ], "proxy custody order")
    elif case == "s4":
        rewards = pq.read_table(extract("round_rewards")).to_pylist()
        require(select(rewards, "player_state_net_guid", "first_ms", "reward_name", "credits", "instances")
                == [(20, 4800, "WinRound", 3000, 1)], "round grant attribution")
        balance = streams("ultimate_balance", balances=4, players=1)
        require(select(lines(balance, "balances"), "time_ms", "held", "acquired")
                == [(1200, 2, 2), (4000, 3, 3), (6000, 0, 3), (8000, 1, 4)], "ultimate accounting")
        streams("armor", clear_owner=1, set_owner=2, set_life=4, pool=2)
    elif case == "s5":
        casts = decode(extract("ability_stats").read_bytes())["casts"]
        require(select(casts, "first_seen_ms", "slot", "cast_x", "cast_y", "cast_z")
                == [(2250, 4, x, 100, 0) for x in (20, 25)], "simultaneous casts")
        streams("ability_resources", casts=2, placements=2, updates=2)
        blind = streams("blinds", entries=6, played=2, stopped=2, open_ended=0)
        intervals = [(row["time_ms"], row["end"]["time_ms"], bool(row["inherited"]))
                     for row in lines(blind, "entries")]
        require(intervals == [(3000 + 125 * i, 4500, False) for i in range(4)]
                + [(5000, 6094, False), (6094, 7600, True)], "blind refresh or end time")
        streams("ground_volumes", rows_bare_patch_volume=2, items_complete=3, items_partial=0)
        patch = streams("patch_geometry", components=2, components_with_cells=1, cell_writes=3, windows=2, pairs=1)
        require([(r["component_net_guid"], r["history"]["network_items"], r["final"]["value"])
                 for r in lines(patch, "components")] == [(530, 0, 0), (534, 2, 1)], "cell replacement")
        walls = decode(extract("wall_paths").read_bytes())
        require(select(walls["points"], "time_ms", "actor_net_guid", "translation") == [
            (5000 + 500 * wall + 125 * i, 72 + 2 * wall, [x, 100 * (wall + 1), 0])
            for wall in range(2) for i, x in enumerate((0, 125, 375))
        ], "wall transforms")
    elif case in ("rays", "sparse-ray"):
        sparse = case == "sparse-ray"
        streams("firing", rejected=sparse, commands=1 + int(sparse), shots=1, projectiles=2)


def check_case(folder):
    case, source = folder.name, folder / "saved"
    before = {p.name: digest(p) for p in source.iterdir()}
    require({p.stem for p in source.glob("*.parquet")} == MAIN | SAVED, "table inventory")
    for table in MAIN | SAVED:
        pq.read_table(source / (table + ".parquet")).validate(full=True)
    manifest = decode((source / "manifest.json").read_bytes())
    report, standalone, bundle = folder / "report", folder / "rounds.parquet", folder / "bundle"
    tool(["extract", "rounds"], source, standalone, case == "conflict")
    if case != "conflict":
        rows = pq.read_table(standalone).to_pylist()
        rounds(case, rows)
    else:
        require(not standalone.exists(), "conflicting result published")
    rejected = case in {"conflict", "clip", "bad-phase", "no-reviver"}
    tool(["match-report"], source, report, rejected)
    if not rejected:
        participants(case, report, rows)
        receipt = decode((report / "receipt.json").read_bytes())
        inputs = {name: before[name] for name in INPUTS}
        require(receipt["input_sha256_before"] == receipt["input_sha256_after"] == inputs, "input hashes")
        outputs = {p.name: digest(p) for p in report.iterdir() if p.name != "receipt.json"}
        require(outputs and outputs == receipt["output_sha256"], "report hashes")
        actual = [decode(line) for line in (report / "rounds.ndjson").read_bytes().splitlines()]
        require(len(rows) == len(actual), "report round count")
        for expected, row in zip(rows, actual, strict=True):
            require(all(row[k] == value for k, value in expected.items()), "round projection differs")
    tool(["valplay"], source, bundle)
    require(decode((bundle / "manifest.json").read_bytes())["bundle_schema_version"] == 2, "bundle version")
    table = pq.read_table(source / "movement.parquet")
    check_movement_schema(table)
    motion = table.to_pylist()
    lines = (bundle / "movement.ndjson").read_bytes().splitlines()
    require(len(lines) == len(motion) == manifest["quality"]["movement_rows"], "motion count")
    for raw, line in zip(motion, lines, strict=True):
        row = decode(line)
        require(row["time_ms"] == raw["time_ms"] and row["shooter_character_net_guid"] == raw["character_net_guid"],
                "movement attribution")
        for group, prefix in (("position", "pos_"), ("velocity", "vel_")):
            for axis in "xyz":
                require(struct.pack("<f", row[group][axis]) == struct.pack("<f", raw[prefix + axis]),
                        "movement vector changed")
    if case == "s1":
        mutate_velocity(source, table, lines)
    domain_views(case, source)
    require(before == {p.name: digest(p) for p in source.iterdir()}, "consumer rewrote input")


if __name__ == "__main__":
    folders = sorted(p.parent for p in Path(sys.argv[1]).glob("*/saved"))
    require(len(folders) == 28, "expected 28 exportable cases")
    verified = []
    for folder in folders:
        try:
            check_case(folder)
            verified.append(folder.name)
        except Exception as exc:
            raise RuntimeError(f"{folder.name}: {exc}") from None
    print(json.dumps(verified))
