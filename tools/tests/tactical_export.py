"""Small independent match with combat, two rosters, a defuse and an award."""
from __future__ import annotations

import json

from support import write_rows
import tactical_fixtures as f
import test_extract_combat as combat
import test_extract_round_participants as participants
from test_extract_rounds import result_rows
from test_life_events import death, event, round_start
import test_team_state as teams
from wire_fixtures import field_row, packed

EXTRA = {36: ("PlayerScoreComponent", 30), 38: ("BombTeam", 30), 48: ("BombTeam", 90),
         300: ("RedTeam", 2), 302: ("BlueTeam", 2)}


def roster():
    for code, state, actor, component in ((0, 30, 120, 38), (1, 90, 124, 48)):
        yield teams.cell(teams.TEAM, 2, state, (8, bytes([code])), obj=component)
        yield teams.cell(f.PS, 26, state, teams.guid(actor))
        yield teams.cell(teams.BASE, 14, actor, teams.refs(15, [state, 0]))
        yield teams.cell(teams.BASE, 17, actor, teams.guid(300 + code * 2))
        yield teams.cell(teams.BASE, 19, actor, teams.role(1 + code))
    yield teams.cell(f.GAME, 53, 2, teams.refs(54, [120, 124]))


def records():
    rows = []
    channels = {i: r["channel_index"] for i, r in combat.a.PATHS.items()}

    def add(t, packet, *fields):
        for row in fields:
            actor = row["actor_net_guid"]
            group = f.PC if row["group_path"] == combat.a.PC else row["group_path"]
            rows.append(dict(row, time_ms=t, packet_id=packet, group_path=group,
                             channel_index=channels.get(actor, row["channel_index"])))
    add(10, 2, f.phase(2), field_row(field_name="ClientResetRound"))
    add(20, 3, f.phase(3), field_row(field_name="ClientRoundStart"),
        dict(participants.parent(20, (0, [participants.number(0)])), channel_index=1))
    for row in combat.source()[1:]:
        add(30, 5, row)
    add(50, 6, *roster(), dict(f.component(), raw_bits=packed(36), value_i64=36))
    add(80, 9, f.phase(4), field_row(field_name="ClientBuyPhaseEnd"))
    for row in combat.records()[len(combat.source()):]:
        add(row["time_ms"], row["packet_id"], row)
    add(100, 12, *f.notification(), *f.alarm())
    add(150, 20, dict(f.score(210), object_net_guid=36))
    add(500, 30, f.phase(5), *f.clutch(),
        dict(participants.parent(500, (0, [participants.penalty(90)])), channel_index=1))
    for t, name, value, label in result_rows(500, 0, "Blue", "defender", "defuse"):
        add(t, 30, field_row(field_name=name, value_i64=value, value_str=label))
    return sorted(rows, key=lambda r: r["packet_id"])


def events():
    return [round_start(20, 0), event("spikePlanted", 4, "EReplayEventGroup::SpikePlanted", [], 90),
            death(94, 20, 80), event("spikeDefused", 5, "EReplayEventGroup::SpikeDefused", [], 495)]


def fixture(root, *, fields=None, timeline=None):
    declarations = combat.a.declarations()
    declarations[f.PC] = declarations.pop(combat.a.PC)
    for schema in (combat.d.decl(), combat.r.declaration(False), {combat.GROUP: combat.DECL},
                   teams.schema(f.BUILD), f.GROUPS, {f.GAME: participants.MEMBERS}):
        for path, members in schema.items():
            declarations.setdefault(path, {}).update(members)
    src = combat.fixture(root, fields=fields if fields is not None else records(),
                         declarations=declarations, registry=EXTRA)
    doc = json.loads((src / "manifest.json").read_bytes())
    doc["players"] = [dict(actor_net_guid=state, subject="account") for state in (30, 90, 200, 202)]
    (src / "manifest.json").write_text(json.dumps(doc), encoding="utf-8")
    actors = [dict(a, class_path=f.PC) if a["class_path"] == combat.a.PC else a for a in combat.a.ACTORS]
    actors.extend([combat.r.actor(50, 12), combat.r.actor(52, 13), f.actor(2), f.actor(180)])
    actors.extend(a for a in teams.actors() if a["class_path"] == teams.BASE)
    write_rows(src / "actors.parquet", actors)
    write_rows(src / "events.parquet", events() if timeline is None else timeline)
    return src
