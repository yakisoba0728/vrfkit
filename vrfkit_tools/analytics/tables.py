"""A single relational projection for SQLite, sorted-key NDJSON and RFC 4180 CSV."""

from __future__ import annotations

import csv
import json
import sqlite3
from collections.abc import Iterable, Iterator
from contextlib import closing
from pathlib import Path

from ..core import atomic_io as io
from ..core.errors import InputOutputError, InvalidInput, UsageError, require, service
from ..core.json_io import PathArg, read_object
from ..core.privacy import PLAYED, TEAMS, allowed
from .inputs import (
    Match,
    Profile,
    Source,
    indexed,
    load_match,
    number,
    optional,
    report_rows,
    rows,
    sources,
    version,
)
from .models import Artifact, TableDestination, TableFormat, TableManifest

TABLES = ("matches", "rounds", "players", "kills", "assists", "trades", "economy", "plants")
PLANT_FIELDS = ("plant_ms", "plant_site", "defuse_ms", "explode_ms")
SCORE_FIELDS = ("live_enemy_kills", "live_deaths", "confirmed_assists")
ECONOMY_FIELDS = ("start_money", "end_money", "start_loadout_value", "end_loadout_value", "money_low")
SCHEMA = """
PRAGMA foreign_keys=ON;
CREATE TABLE matches(
  match_ordinal INTEGER PRIMARY KEY, profile TEXT NOT NULL,
  player_count INTEGER NOT NULL, round_count INTEGER NOT NULL
);
CREATE TABLE rounds(
  match_ordinal INTEGER NOT NULL REFERENCES matches, round_ordinal INTEGER NOT NULL,
  start_ms INTEGER, buy_end_ms INTEGER, post_round_ms INTEGER, attacker_team TEXT,
  winning_team TEXT, winning_role TEXT, result TEXT, has_played_result INTEGER,
  PRIMARY KEY(match_ordinal,round_ordinal)
);
CREATE TABLE players(
  match_ordinal INTEGER NOT NULL REFERENCES matches, player_slot INTEGER NOT NULL,
  player_label TEXT NOT NULL, team TEXT, live_enemy_kills INTEGER, live_deaths INTEGER, confirmed_assists INTEGER,
  PRIMARY KEY(match_ordinal,player_slot)
);
CREATE TABLE kills(
  match_ordinal INTEGER NOT NULL REFERENCES matches, kill_ordinal INTEGER NOT NULL,
  round_ordinal INTEGER, time_ms INTEGER, killer_slot INTEGER, victim_slot INTEGER, live_kill INTEGER, enemy_kill INTEGER,
  PRIMARY KEY(match_ordinal,kill_ordinal),
  FOREIGN KEY(match_ordinal,round_ordinal) REFERENCES rounds,
  FOREIGN KEY(match_ordinal,killer_slot) REFERENCES players,
  FOREIGN KEY(match_ordinal,victim_slot) REFERENCES players
);
CREATE TABLE assists(
  match_ordinal INTEGER NOT NULL, kill_ordinal INTEGER NOT NULL, player_slot INTEGER NOT NULL,
  PRIMARY KEY(match_ordinal,kill_ordinal,player_slot),
  FOREIGN KEY(match_ordinal,kill_ordinal) REFERENCES kills,
  FOREIGN KEY(match_ordinal,player_slot) REFERENCES players
);
CREATE TABLE trades(
  match_ordinal INTEGER NOT NULL REFERENCES matches, trade_ordinal INTEGER NOT NULL,
  round_ordinal INTEGER, lost_slot INTEGER, traded_slot INTEGER, reply_slot INTEGER, delay_ms INTEGER,
  PRIMARY KEY(match_ordinal,trade_ordinal),
  FOREIGN KEY(match_ordinal,round_ordinal) REFERENCES rounds,
  FOREIGN KEY(match_ordinal,lost_slot) REFERENCES players,
  FOREIGN KEY(match_ordinal,traded_slot) REFERENCES players,
  FOREIGN KEY(match_ordinal,reply_slot) REFERENCES players
);
CREATE TABLE economy(
  match_ordinal INTEGER NOT NULL REFERENCES matches, economy_ordinal INTEGER NOT NULL, round_ordinal INTEGER,
  player_slot INTEGER, start_money INTEGER, end_money INTEGER, start_loadout_value INTEGER,
  end_loadout_value INTEGER, money_low INTEGER,
  PRIMARY KEY(match_ordinal,economy_ordinal),
  FOREIGN KEY(match_ordinal,round_ordinal) REFERENCES rounds,
  FOREIGN KEY(match_ordinal,player_slot) REFERENCES players
);
CREATE TABLE plants(
  match_ordinal INTEGER NOT NULL, round_ordinal INTEGER NOT NULL, plant_ms INTEGER,
  plant_site INTEGER, defuse_ms INTEGER, explode_ms INTEGER,
  PRIMARY KEY(match_ordinal,round_ordinal),
  FOREIGN KEY(match_ordinal,round_ordinal) REFERENCES rounds
);
CREATE INDEX kills_round ON kills(match_ordinal,round_ordinal);
CREATE INDEX kills_killer ON kills(match_ordinal,killer_slot);
CREATE INDEX kills_victim ON kills(match_ordinal,victim_slot);
CREATE INDEX assists_player ON assists(match_ordinal,player_slot);
CREATE INDEX trades_round ON trades(match_ordinal,round_ordinal);
CREATE INDEX economy_player ON economy(match_ordinal,player_slot,round_ordinal);
CREATE INDEX plants_site ON plants(match_ordinal,plant_site);

CREATE VIEW v_player_kda AS
WITH credits(match_ordinal,player_slot,k,d,a) AS (
  SELECT match_ordinal,killer_slot,1,0,0 FROM kills
    WHERE live_kill IS NOT 0 AND enemy_kill IS NOT 0 AND killer_slot IS NOT victim_slot
  UNION ALL
  SELECT match_ordinal,victim_slot,0,1,0 FROM kills WHERE live_kill IS NOT 0
  UNION ALL
  SELECT match_ordinal,player_slot,0,0,1 FROM assists JOIN kills USING(match_ordinal,kill_ordinal)
    WHERE live_kill IS NOT 0 AND enemy_kill IS NOT 0
)
SELECT p.match_ordinal,p.player_slot,p.player_label,p.team,
       coalesce(p.live_enemy_kills,sum(c.k),0) AS kills,
       coalesce(p.live_deaths,sum(c.d),0) AS deaths,
       coalesce(p.confirmed_assists,sum(c.a),0) AS assists
FROM players AS p LEFT JOIN credits AS c USING(match_ordinal,player_slot)
GROUP BY p.match_ordinal,p.player_slot;

CREATE VIEW v_site_outcomes AS
SELECT match_ordinal,plant_site,count(plant_ms) AS plants,
       count(plant_ms) FILTER (WHERE has_played_result AND winning_role='attacker') AS attacker_wins,
       count(plant_ms) FILTER (WHERE has_played_result AND winning_role='defender') AS defender_wins,
       count(defuse_ms) AS defuses,count(explode_ms) AS explosions
FROM rounds JOIN plants USING(match_ordinal,round_ordinal) GROUP BY match_ordinal,plant_site;

CREATE VIEW v_round_summary AS
SELECT r.*,p.plant_site,p.plant_ms,p.defuse_ms,p.explode_ms,coalesce(k.n,0) AS kills,coalesce(t.n,0) AS trades
FROM rounds AS r LEFT JOIN plants AS p USING(match_ordinal,round_ordinal)
LEFT JOIN (SELECT match_ordinal,round_ordinal,count(*) n FROM kills GROUP BY 1,2) k USING(match_ordinal,round_ordinal)
LEFT JOIN (SELECT match_ordinal,round_ordinal,count(*) n FROM trades GROUP BY 1,2) t USING(match_ordinal,round_ordinal);
"""


def _flag(value):
    require(value is None or type(value) is bool, "invalid flag")
    return value


def _identity(value):
    if value is None:
        return None
    require(isinstance(value, dict))
    return number(value.get("player_state_ref")) if value.get("status", "resolved") == "resolved" else None


def _players(db, index, players, report):
    lookup = indexed(players, "player_state_net_guid" if report else "actor_net_guid")
    slots, teams = {}, {}
    for slot, (player, row) in enumerate(lookup.items(), 1):
        slots[player] = slot
        teams[slot] = allowed(row.get("team"), TEAMS)
        score = [number(row.get(k)) if report else None for k in SCORE_FIELDS]
        db.execute(
            "INSERT INTO players VALUES(?,?,?,?,?,?,?)", (index, slot, f"Player {slot}", teams[slot], *score)
        )
    return slots, teams


def _rounds(db, index, rounds, extra):
    numbers, plants = {}, {}
    for ordinal, row in enumerate(rounds, 1):
        round_number = number(row.get("round_number"))
        if round_number is not None:
            require(round_number not in numbers)
            numbers[round_number] = ordinal
        result = allowed(row.get("result"), (*PLAYED, "surrendered"))
        db.execute(
            "INSERT INTO rounds VALUES(?,?,?,?,?,?,?,?,?,?)",
            (
                index,
                ordinal,
                *(number(row.get(key)) for key in ("start_ms", "buy_end_ms", "post_round_ms")),
                allowed(row.get("attacker_team"), TEAMS),
                allowed(row.get("winning_team"), TEAMS),
                allowed(row.get("winning_role"), ("attacker", "defender")),
                result,
                _flag(row.get("has_played_result", result in PLAYED)),
            ),
        )
        facts = {k: n for k in PLANT_FIELDS if (n := number(row.get(k))) is not None}
        if facts:
            plants[ordinal] = facts
    for row in extra:
        reference = number(row["round_number"])
        if reference is None or reference not in numbers:
            raise InvalidInput("unlinked plant observation")
        target = plants.setdefault(numbers[reference], {})
        for key in PLANT_FIELDS:
            value = number(row.get(key))
            if value is not None:
                require(target.setdefault(key, value) == value, "conflicting plant information")
    for ordinal, facts in sorted(plants.items()):
        require(facts and facts.get("plant_site", 0) <= 2)
        db.execute(
            "INSERT INTO plants VALUES(?,?,?,?,?,?)", (index, ordinal, *(facts.get(k) for k in PLANT_FIELDS))
        )
    return numbers


def _native(doc, slots, teams):
    observations = rows(doc.get("kill_data", []))
    for ordinal, row in enumerate(rows(doc.get("deaths", []))):
        k, v = (slots.get(_identity(row.get(role))) for role in ("killer", "victim"))
        enemy = None
        if k is not None and k == v:
            enemy = False
        elif teams.get(k) and teams.get(v):
            enemy = teams[k] != teams[v]
        assists = []
        link = number(row.get("observation_index"))
        if link is not None and row.get("kill_data_status", "matched") == "matched":
            require(link < len(observations))
            entry = observations[link]
            require(number(entry.get("matched_death", ordinal)) == ordinal, "stale observation")
            assists = entry.get("assisting_players", [])
            require(isinstance(assists, list))
        yield row, number(row.get("time_ms")), k, v, None, enemy, assists


def _fatal(contacts, slots):
    for hit in contacts:
        if not _flag(hit["fatal"]):
            continue
        k, v = (slots.get(number(hit.get(role))) for role in ("killer", "victim"))
        assists = [
            a.get("player_state_net_guid") for a in optional(hit, "assists") if _flag(a.get("confirmed"))
        ]
        yield (
            hit,
            number(hit.get("death_ms")),
            k,
            v,
            _flag(hit.get("live_kill")),
            _flag(hit.get("enemy_kill")),
            assists,
        )


def insert_document(
    db: sqlite3.Connection, index: int, match: Match, *, directory: Path | None = None
) -> None:
    """Insert a single isolated set of round and player slots."""
    doc, report = match.document, match.report

    def records(key: str) -> Iterable[dict]:
        if directory is None:
            return optional(doc, key)
        return report_rows(directory, doc, key)

    players, rounds = rows(doc["players"]), rows(doc["rounds"])
    db.execute(
        "INSERT INTO matches VALUES(?,?,?,?)",
        (index, "match_report" if report else "gameplay", len(players), len(rounds)),
    )
    slots, teams = _players(db, index, players, report)
    numbers = _rounds(db, index, rounds, records("plants") if report else ())
    kills = _fatal(records("contacts"), slots) if report else _native(doc, slots, teams)
    for i, (row, time, k, v, live, enemy, assistants) in enumerate(kills, 1):
        ref = numbers.get(number(row.get("round_number")))
        db.execute("INSERT INTO kills VALUES(?,?,?,?,?,?,?,?)", (index, i, ref, time, k, v, live, enemy))
        for slot in sorted({slots.get(number(p)) for p in assistants} - {None}):
            db.execute("INSERT INTO assists VALUES(?,?,?)", (index, i, slot))
    if report:
        for i, row in enumerate(records("trades"), 1):
            ref = numbers.get(number(row.get("round_number")))
            participants = (
                slots.get(number(row.get(role))) for role in ("lost_player", "traded_player", "reply_player")
            )
            db.execute(
                "INSERT INTO trades VALUES(?,?,?,?,?,?,?)",
                (index, i, ref, *participants, number(row.get("delay_ms"))),
            )
    for i, row in enumerate(records("economy"), 1):
        ref = numbers.get(number(row.get("round_number")))
        player = slots.get(number(row.get("player_state_net_guid")))
        db.execute(
            "INSERT INTO economy VALUES(?,?,?,?,?,?,?,?,?)",
            (index, i, ref, player, *(number(row.get(k)) for k in ECONOMY_FIELDS)),
        )


def write_tables(db: sqlite3.Connection, directory: Path, *, format: str) -> None:
    require(format in ("csv", "ndjson"))
    for table in TABLES:
        cursor = db.execute(f"SELECT * FROM {table} ORDER BY rowid")
        header = [field[0] for field in cursor.description]
        with (directory / f"{table}.{format}").open("w", encoding="utf-8", newline="") as stream:
            if format == "csv":
                writer = csv.writer(stream, lineterminator="\r\n")
                writer.writerow(header)
                writer.writerows(cursor)
            else:
                for values in cursor:
                    row = dict(zip(header, values, strict=True))
                    stream.write(
                        json.dumps(row, sort_keys=True, separators=(",", ":"), allow_nan=False) + "\n"
                    )


def _documents(items: list[Source], profile: Profile | None) -> Iterator[tuple[Match, Path | None]]:
    for item in items:
        directory = None
        if not isinstance(item, (Match, dict)) and io.is_dir(item):
            directory = Path(item)
            doc = read_object(directory / "match.json")
            version(doc, optional=True)
            match = Match("report", doc)
        else:
            match = load_match(item, purpose="tables")
        if profile is None:
            profile = match.profile
        require(profile == match.profile, "mixed export profiles")
        yield match, directory


@service
def export_tables(
    source: Source | Iterable[Source],
    *,
    destination: TableDestination | None = None,
    output: PathArg | None = None,
    format: TableFormat | str | None = None,
    profile: Profile | None = None,
) -> Artifact[TableManifest]:
    """Publish eight equivalent projections and return the counts verified before commit."""
    if destination is None:
        if output is None or format is None:
            raise UsageError
        destination = (
            TableDestination(format=format, output_file=output)
            if format == "sqlite"
            else TableDestination(format=format, output_dir=output)
        )
    elif type(destination) is not TableDestination or output is not None or format is not None:
        raise UsageError
    format = TableFormat(destination.format).value
    items = sources(source)
    path = io.output_entry(destination.path)
    counts: dict[str, int] = {}
    for item in items:
        if not isinstance(item, dict):
            io.refuse_input_path(path, item.protected if isinstance(item, Match) else (item,))

    def populate(db: sqlite3.Connection) -> None:
        db.executescript(SCHEMA)
        with db:
            for index, (match, directory) in enumerate(_documents(items, profile), 1):
                insert_document(db, index, match, directory=directory)
            require(db.execute("PRAGMA foreign_key_check").fetchone() is None)
            for name in TABLES:
                counts[name] = db.execute(f"SELECT COUNT(*) FROM {name}").fetchone()[0]

    def database(handle):
        with closing(sqlite3.connect(handle.name)) as db:
            populate(db)
        for suffix in ("-wal", "-journal", "-shm"):
            require(not io.path_lexists(path.with_name(path.name + suffix)), "existing SQLite sidecar")

    try:
        if format == "sqlite":
            io.atomic_write_file(path, database)
        else:
            with (
                closing(sqlite3.connect(":memory:")) as db,
                io.staged_directory(path, allow_empty=True) as stage,
            ):
                populate(db)
                write_tables(db, stage, format=format)
    except sqlite3.IntegrityError:
        raise InvalidInput("inconsistent relational evidence") from None
    except sqlite3.Error:
        raise InputOutputError from None
    paths = (path,) if format == "sqlite" else tuple(path / f"{name}.{format}" for name in TABLES)
    return Artifact(
        TableManifest(schema_version=1, format=format, tables=list(TABLES), row_counts=counts), paths
    )
