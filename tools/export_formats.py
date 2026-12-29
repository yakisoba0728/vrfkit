"""Export anonymous gameplay JSON files or match report directories.

Repeat one input option in match order. Match, round, player and event indices
start at 1 in source order. Unresolved links stay null (empty fields in CSV).
CSV and NDJSON write one file per table into a new or empty directory.

Kills retain all native deaths or fatal contacts. v_player_kda uses live enemy
kills, live deaths and confirmed assists from reports. For gameplay it counts
observed non-self kills excluding known teammates, deaths and linked KillData
assists. These counts describe observations and can differ from the scoreboard.

A report uses match.json plus contacts.ndjson and trades.ndjson. Optional
economy and plants can be supplied as matching .ndjson files or arrays in
match.json, keyed by round_number. The round_snapshots from extract_economy.py
are also accepted as economy.json. Round plant fields are used by default.
"""

from __future__ import annotations

import argparse
from contextlib import closing
import csv
import json
import os
from pathlib import Path
import sqlite3
import sys

if __package__:
    from . import atomic_io
else:
    import atomic_io


TEAMS = ("Red", "Blue")
ROLES = ("attacker", "defender")
PLAYED = ("elimination", "defuse", "detonate", "time_expired")
PLANT_FIELDS = ("plant_ms", "plant_site", "defuse_ms", "explode_ms")
TABLES = ("matches", "rounds", "players", "kills", "assists", "trades", "economy", "plants")

# The same schema and inserts drive all formats. No source keys become SQL
# identifiers, column names, file names or JSON keys.
SCHEMA = """
PRAGMA foreign_keys = ON;
CREATE TABLE matches (
    match_ordinal INTEGER PRIMARY KEY, profile TEXT NOT NULL,
    player_count INTEGER NOT NULL, round_count INTEGER NOT NULL
);
CREATE TABLE rounds (
    match_ordinal INTEGER NOT NULL REFERENCES matches, round_ordinal INTEGER NOT NULL,
    start_ms INTEGER, buy_end_ms INTEGER, post_round_ms INTEGER,
    attacker_team TEXT, winning_team TEXT, winning_role TEXT, result TEXT, has_played_result INTEGER,
    PRIMARY KEY (match_ordinal, round_ordinal)
);
CREATE TABLE players (
    match_ordinal INTEGER NOT NULL REFERENCES matches, player_slot INTEGER NOT NULL,
    player_label TEXT NOT NULL, team TEXT,
    live_enemy_kills INTEGER, live_deaths INTEGER, confirmed_assists INTEGER,
    PRIMARY KEY (match_ordinal, player_slot)
);
CREATE TABLE kills (
    match_ordinal INTEGER NOT NULL REFERENCES matches, kill_ordinal INTEGER NOT NULL,
    round_ordinal INTEGER, time_ms INTEGER, killer_slot INTEGER, victim_slot INTEGER,
    live_kill INTEGER, enemy_kill INTEGER,
    PRIMARY KEY (match_ordinal, kill_ordinal),
    FOREIGN KEY (match_ordinal, round_ordinal) REFERENCES rounds,
    FOREIGN KEY (match_ordinal, killer_slot) REFERENCES players,
    FOREIGN KEY (match_ordinal, victim_slot) REFERENCES players
);
CREATE TABLE assists (
    match_ordinal INTEGER NOT NULL, kill_ordinal INTEGER NOT NULL, player_slot INTEGER NOT NULL,
    PRIMARY KEY (match_ordinal, kill_ordinal, player_slot),
    FOREIGN KEY (match_ordinal, kill_ordinal) REFERENCES kills,
    FOREIGN KEY (match_ordinal, player_slot) REFERENCES players
);
CREATE TABLE trades (
    match_ordinal INTEGER NOT NULL REFERENCES matches, trade_ordinal INTEGER NOT NULL,
    round_ordinal INTEGER, lost_slot INTEGER, traded_slot INTEGER, reply_slot INTEGER, delay_ms INTEGER,
    PRIMARY KEY (match_ordinal, trade_ordinal),
    FOREIGN KEY (match_ordinal, round_ordinal) REFERENCES rounds,
    FOREIGN KEY (match_ordinal, lost_slot) REFERENCES players,
    FOREIGN KEY (match_ordinal, traded_slot) REFERENCES players,
    FOREIGN KEY (match_ordinal, reply_slot) REFERENCES players
);
CREATE TABLE economy (
    match_ordinal INTEGER NOT NULL REFERENCES matches, economy_ordinal INTEGER NOT NULL,
    round_ordinal INTEGER, player_slot INTEGER, start_money INTEGER, end_money INTEGER,
    start_loadout_value INTEGER, end_loadout_value INTEGER, money_low INTEGER,
    PRIMARY KEY (match_ordinal, economy_ordinal),
    FOREIGN KEY (match_ordinal, round_ordinal) REFERENCES rounds,
    FOREIGN KEY (match_ordinal, player_slot) REFERENCES players
);
CREATE TABLE plants (
    match_ordinal INTEGER NOT NULL, round_ordinal INTEGER NOT NULL,
    plant_ms INTEGER, plant_site INTEGER, defuse_ms INTEGER, explode_ms INTEGER,
    PRIMARY KEY (match_ordinal, round_ordinal),
    FOREIGN KEY (match_ordinal, round_ordinal) REFERENCES rounds
);
CREATE INDEX kills_round ON kills(match_ordinal, round_ordinal);
CREATE INDEX kills_killer ON kills(match_ordinal, killer_slot);
CREATE INDEX kills_victim ON kills(match_ordinal, victim_slot);
CREATE INDEX assists_player ON assists(match_ordinal, player_slot);
CREATE INDEX trades_round ON trades(match_ordinal, round_ordinal);
CREATE INDEX economy_player ON economy(match_ordinal, player_slot, round_ordinal);
CREATE INDEX plants_site ON plants(match_ordinal, plant_site);

CREATE VIEW v_player_kda AS
SELECT p.match_ordinal, p.player_slot, p.player_label, p.team,
    coalesce(p.live_enemy_kills, (
        SELECT count(*) FROM kills k
        WHERE k.match_ordinal=p.match_ordinal AND k.killer_slot=p.player_slot
          AND k.victim_slot IS NOT k.killer_slot AND k.enemy_kill IS NOT 0 AND k.live_kill IS NOT 0
    )) AS kills,
    coalesce(p.live_deaths, (
        SELECT count(*) FROM kills k
        WHERE k.match_ordinal=p.match_ordinal AND k.victim_slot=p.player_slot AND k.live_kill IS NOT 0
    )) AS deaths,
    coalesce(p.confirmed_assists, (
        SELECT count(*) FROM assists a JOIN kills k USING(match_ordinal, kill_ordinal)
        WHERE a.match_ordinal=p.match_ordinal AND a.player_slot=p.player_slot
          AND k.enemy_kill IS NOT 0 AND k.live_kill IS NOT 0
    )) AS assists
FROM players p;

CREATE VIEW v_site_outcomes AS
SELECT match_ordinal, plant_site, count(plant_ms) AS plants,
       count(CASE WHEN has_played_result AND winning_role='attacker' THEN plant_ms END) AS attacker_wins,
       count(CASE WHEN has_played_result AND winning_role='defender' THEN plant_ms END) AS defender_wins,
       count(defuse_ms) AS defuses, count(explode_ms) AS explosions
FROM plants JOIN rounds USING(match_ordinal, round_ordinal)
GROUP BY match_ordinal, plant_site;

CREATE VIEW v_round_summary AS
SELECT r.*, p.plant_site, p.plant_ms, p.defuse_ms, p.explode_ms,
       (SELECT count(*) FROM kills k WHERE k.match_ordinal=r.match_ordinal
          AND k.round_ordinal=r.round_ordinal) AS kills,
       (SELECT count(*) FROM trades t WHERE t.match_ordinal=r.match_ordinal
          AND t.round_ordinal=r.round_ordinal) AS trades
FROM rounds r LEFT JOIN plants p USING(match_ordinal, round_ordinal);
"""


def require(condition):
    if not condition:
        raise ValueError("invalid input or destination")


def number(value):
    if value is not None:
        require(type(value) is int and 0 <= value <= 0xffffffff)
    return value


def flag(value):
    require(value is None or type(value) is bool)
    return value


def token(value, choices):
    # Only return constants. This also excludes spreadsheet formulas.
    return next((item for item in choices if value == item), None)


def objects(rows):
    require(isinstance(rows, list) and all(isinstance(row, dict) for row in rows))
    return rows


def optional_rows(doc, name):
    value = doc.get(name)
    return [] if value is None else objects(value)


def document(path):
    require(atomic_io.is_file(path))
    doc = atomic_io.strict_json_loads(path.read_text(encoding="utf-8"))
    require(isinstance(doc, dict) and number(doc.get("schema_version", 1)) == 1)
    return doc


def report_rows(directory, doc, name):
    path = directory / (name + ".ndjson")
    if name == "economy" and atomic_io.path_lexists(directory / "economy.json"):
        require(doc.get(name) is None and not atomic_io.path_lexists(path))
        economy = document(directory / "economy.json")
        if "build" in economy and "replay_build" in doc:
            require(economy["build"] == doc["replay_build"])
        rows = objects(economy["round_snapshots"])
    elif atomic_io.path_lexists(path):
        require(doc.get(name) is None and atomic_io.is_file(path))
        rows = atomic_io.iter_json_objects(path)
    else:
        rows = optional_rows(doc, name)
    count = 0
    for count, row in enumerate(rows, 1):
        yield row
    counts = doc.get("counts", {})
    require(isinstance(counts, dict) and number(counts.get(name, count)) == count)


def insert_players(db, match, players, report):
    slots, teams = {}, {}
    for slot, row in enumerate(players, 1):
        key = number(row["player_state_net_guid" if report else "actor_net_guid"])
        require(key and key not in slots)
        slots[key] = slot
        teams[slot] = token(row.get("team"), TEAMS)
        stats = ("live_enemy_kills", "live_deaths", "confirmed_assists")
        db.execute("INSERT INTO players VALUES (?,?,?,?,?,?,?)",
                   (match, slot, f"Player {slot}", teams[slot],
                    *(number(row.get(field)) if report else None for field in stats)))
    return slots, teams


def insert_rounds(db, match, rounds, extra_plants):
    ordinals = {}
    plants = {}
    for ordinal, row in enumerate(rounds, 1):
        key = number(row.get("round_number"))
        if key is not None:
            require(key not in ordinals)
            ordinals[key] = ordinal
        result = token(row.get("result"), (*PLAYED, "surrendered"))
        played = flag(row.get("has_played_result", result in PLAYED))
        db.execute("INSERT INTO rounds VALUES (?,?,?,?,?,?,?,?,?,?)",
                   (match, ordinal, number(row.get("start_ms")), number(row.get("buy_end_ms")),
                    number(row.get("post_round_ms")), token(row.get("attacker_team"), TEAMS),
                    token(row.get("winning_team"), TEAMS), token(row.get("winning_role"), ROLES),
                    result, played))
        fields = {k: number(row[k]) for k in PLANT_FIELDS if row.get(k) is not None}
        if fields:
            plants[ordinal] = fields

    for row in extra_plants:
        ordinal = ordinals[number(row["round_number"])]
        fields = plants.setdefault(ordinal, {})
        for key in PLANT_FIELDS:
            value = number(row.get(key))
            if value is not None:
                require(fields.get(key, value) == value)
                fields[key] = value
    for ordinal, row in sorted(plants.items()):
        require(row and row.get("plant_site", 0) <= 2)
        db.execute("INSERT INTO plants VALUES (?,?,?,?,?,?)",
                   (match, ordinal, *(row.get(k) for k in PLANT_FIELDS)))
    return ordinals


def identity(row, role):
    who = row.get(role)
    if who is None:
        return None
    require(isinstance(who, dict))
    if who.get("status", "resolved") == "resolved":
        return number(who.get("player_state_ref"))
    return None


def insert_kills(db, match, doc, contacts, rounds, slots, teams):
    if contacts is not None:
        rows = contacts
    else:
        rows = objects(doc.get("deaths", []))
        observations = objects(doc.get("kill_data", []))

    ordinal = 0
    for row in rows:
        if contacts is not None:
            if not flag(row["fatal"]):
                continue
            killer = slots.get(number(row.get("killer")))
            victim = slots.get(number(row.get("victim")))
            live, enemy = flag(row.get("live_kill")), flag(row.get("enemy_kill"))
            time = number(row.get("death_ms"))
            assistants = [a.get("player_state_net_guid") for a in optional_rows(row, "assists")
                          if flag(a.get("confirmed"))]
        else:
            killer = slots.get(identity(row, "killer"))
            victim = slots.get(identity(row, "victim"))
            live = enemy = None
            if killer is not None and killer == victim:
                enemy = False
            elif teams.get(killer) and teams.get(victim):
                enemy = teams[killer] != teams[victim]
            time = number(row.get("time_ms"))
            index = number(row.get("observation_index"))
            assistants = []
            if index is not None and row.get("kill_data_status", "matched") == "matched":
                require(index < len(observations))
                observation = observations[index]
                require(number(observation.get("matched_death", ordinal)) == ordinal)
                assistants = observation.get("assisting_players", [])
                require(isinstance(assistants, list))

        ordinal += 1
        round_id = rounds.get(number(row.get("round_number")))
        db.execute("INSERT INTO kills VALUES (?,?,?,?,?,?,?,?)",
                   (match, ordinal, round_id, time, killer, victim, live, enemy))
        for slot in sorted({slots.get(number(ref)) for ref in assistants} - {None}):
            db.execute("INSERT INTO assists VALUES (?,?,?)", (match, ordinal, slot))


def insert_match(db, match, source, report):
    path = source / "match.json" if report else source
    insert_document(db, match, document(path), report, source if report else None)


def insert_document(db, match, doc, report, directory=None):
    """Project one input. Directories stream companions, session packs reuse checked rows."""
    def records(name):
        if directory is not None:
            return report_rows(directory, doc, name)
        return optional_rows(doc, name)

    players, rounds = objects(doc["players"]), objects(doc["rounds"])
    db.execute("INSERT INTO matches VALUES (?,?,?,?)",
               (match, "match_report" if report else "gameplay", len(players), len(rounds)))
    slots, teams = insert_players(db, match, players, report)
    ordinals = insert_rounds(db, match, rounds, records("plants") if report else ())
    insert_kills(db, match, doc, records("contacts") if report else None, ordinals, slots, teams)
    if report:
        for i, row in enumerate(records("trades"), 1):
            db.execute("INSERT INTO trades VALUES (?,?,?,?,?,?,?)",
                       (match, i, ordinals.get(number(row.get("round_number"))),
                        slots.get(number(row.get("lost_player"))), slots.get(number(row.get("traded_player"))),
                        slots.get(number(row.get("reply_player"))), number(row.get("delay_ms"))))
    for i, row in enumerate(records("economy"), 1):
        db.execute("INSERT INTO economy VALUES (?,?,?,?,?,?,?,?,?)",
                   (match, i, ordinals.get(number(row.get("round_number"))),
                    slots.get(number(row.get("player_state_net_guid"))),
                    number(row.get("start_money")), number(row.get("end_money")),
                    number(row.get("start_loadout_value")), number(row.get("end_loadout_value")),
                    number(row.get("money_low"))))


def write_tables(db, directory, fmt):
    for table in TABLES:
        rows = db.execute(f"SELECT * FROM {table} ORDER BY rowid")
        columns = [field[0] for field in rows.description]
        with (directory / f"{table}.{fmt}").open("w", encoding="utf-8", newline="") as stream:
            if fmt == "csv":
                writer = csv.writer(stream, lineterminator="\r\n")
                writer.writerow(columns)
                writer.writerows(rows)
            else:
                for row in rows:
                    record = dict(zip(columns, row, strict=True))
                    stream.write(json.dumps(record, sort_keys=True, separators=(",", ":")) + "\n")


def export(args):
    sources = args.gameplay_json or args.match_report
    out = atomic_io.output_entry(args.output)
    atomic_io.refuse_input_path(out, sources)
    require(not atomic_io.is_link(out))

    def populate(db):
        db.executescript(SCHEMA)
        with db:
            for match, source in enumerate(sources, 1):
                insert_match(db, match, source, bool(args.match_report))

    if args.format == "sqlite":
        def write(handle):
            # SQLite owns the temporary file until the connection closes.
            # Never pair the published database with an older journal.
            with closing(sqlite3.connect(handle.name)) as db:
                populate(db)
            for suffix in ("-journal", "-wal", "-shm"):
                require(not atomic_io.path_lexists(out.with_name(out.name + suffix)))

        atomic_io.atomic_write_file(out, write)
    else:
        require(not atomic_io.path_lexists(out) or (atomic_io.is_dir(out) and not any(out.iterdir())))
        with closing(sqlite3.connect(":memory:")) as db:
            populate(db)
            out.parent.mkdir(parents=True, exist_ok=True)
            with atomic_io.staging_directory(out.parent) as private:
                stage = private / "tables"
                stage.mkdir()
                write_tables(db, stage, args.format)
                os.replace(stage, out)


class Parser(argparse.ArgumentParser):
    def error(self, message):
        # argparse includes raw arguments (even unrecognized ones) in errors.
        super().error("choose one input profile, a format and an output")


def main(argv=None):
    parser = Parser(prog="export_formats.py", description=__doc__, allow_abbrev=False)
    group = parser.add_mutually_exclusive_group(required=True)
    group.add_argument("--gameplay-json", action="append", type=Path, metavar="FILE")
    group.add_argument("--match-report", action="append", type=Path, metavar="DIR")
    parser.add_argument("--format", required=True, choices=("csv", "ndjson", "sqlite"))
    parser.add_argument("--output", required=True, type=Path, metavar="FILE_OR_DIR")
    args = parser.parse_args(argv)
    try:
        export(args)
    except (OSError, ValueError, KeyError, TypeError, RecursionError, OverflowError, sqlite3.Error, csv.Error):
        print("Export failed. Check input documents and output destination.", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
