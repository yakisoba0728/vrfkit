"""Render an anonymous match card from gameplay JSON (use - for stdin) or a match_report directory.

Only roster positions, bounded measurements and closed vocabularies cross the
publication boundary. Round numbers on the wire start at zero. Optional enriched
rounds may supply credits/equipment maps keyed by Blue and Red, or economy
keyed by team with credits/equipment_value fields. A top-level economy list
can also provide round_number, team, credits and loadout_value.
"""
from __future__ import annotations

import argparse
from collections import Counter, defaultdict
import html
import json
from pathlib import Path
import sys
from unicodedata import east_asian_width

if __package__:
    from . import atomic_io
    from .equippable_table import EQUIPPABLE_BY_PATH
else:
    import atomic_io
    from equippable_table import EQUIPPABLE_BY_PATH

TEAMS = ("Blue", "Red")
REPORT_FILES = ("match.json", "receipt.json", "rounds.parquet", "players.parquet", "player_rounds.parquet",
                "contacts.ndjson", "rounds.ndjson", "trades.ndjson", "signals.ndjson",
                "scoreboard.ndjson", "ultimate_events.ndjson", "rejections.ndjson")
AGENTS = ("Astra Breach Brimstone Chamber Clove Cypher Deadlock Fade Gekko Harbor Iso Jett "
          "KAY/O Killjoy Miks Neon Omen Phoenix Raze Reyna Sage Skye Sova Tejo Veto Viper "
          "Vyse Waylay Yoru").split()
WEAPONS = {v[0] for v in EQUIPPABLE_BY_PATH.values()} | {"Bandit", "Knife"}
RESULTS = {"elimination": "E", "defuse": "D", "detonate": "P", "time_expired": "T"}
COLUMNS = ("player", "team", "side", "agent", "kills", "deaths", "assists", "kd",
           "plants", "defuses", "first_bloods", "damage")
LABELS = {
    "en": {
        "title": "Match summary", "scoreboard": "Scoreboard", "rounds": "Rounds",
        "headers": "Player|Team|First side|Agent|K|D|A|K/D|Plants|Defuses|First bloods|Damage",
        "player": "Player", "Blue": "Blue", "Red": "Red", "attacker": "Attack", "defender": "Defense",
        "confirmed": "Confirmed", "awarded": "Awarded", "unknown": "Unknown",
        "phases": ["Half 1", "Half 2", "Overtime"],
        "legend": "Blue perspective \u00b7 W win / L loss \u00b7 E elimination \u00b7 D defuse \u00b7 P detonation \u00b7 T time expired \u00b7 + award \u00b7 ? unknown",
        "note": "Published totals where available, otherwise observed counts. \u2014 means unavailable or undefined.",
        "feed": "Killfeed & key events", "plant": "Plant", "defuse": "Defuse", "detonate": "Detonation",
        "trade": "Trade", "headshot": "Headshot", "economy": "Economy", "credits": "Credits",
        "equipment": "Equipment", "missing": "unavailable", "unplaced": "Unassigned",
    },
    "ko": {
        "title": "\uacbd\uae30 \uc694\uc57d", "scoreboard": "\uc810\uc218\ud310", "rounds": "\ub77c\uc6b4\ub4dc",
        "headers": "\ud50c\ub808\uc774\uc5b4|\ud300|\uccab \uc9c4\uc601|\uc694\uc6d0|\ud0ac|\ub370\uc2a4|\ub3c4\uc6c0|K/D|\uc124\uce58|\ud574\uccb4|\uc120\ucde8 \ud0ac|\ud53c\ud574\ub7c9",
        "player": "\ud50c\ub808\uc774\uc5b4", "Blue": "\ube14\ub8e8", "Red": "\ub808\ub4dc", "attacker": "\uacf5\uaca9", "defender": "\uc218\ube44",
        "confirmed": "\ud655\uc815", "awarded": "\ubd80\uc5ec", "unknown": "\ubbf8\ud655\uc778",
        "phases": ["\uc804\ubc18", "\ud6c4\ubc18", "\uc5f0\uc7a5\uc804"],
        "legend": "\ube14\ub8e8 \uae30\uc900 \u00b7 W \uc2b9 / L \ud328 \u00b7 E \uc12c\uba78 \u00b7 D \ud574\uccb4 \u00b7 P \ud3ed\ubc1c \u00b7 T \uc2dc\uac04 \ucd08\uacfc \u00b7 + \ubd80\uc5ec \u00b7 ? \ubbf8\ud655\uc778",
        "note": "\uacf5\uc2dd \uc9d1\uacc4\uac00 \uc5c6\uc73c\uba74 \uad00\uce21 \ud69f\uc218\ub97c \ud45c\uc2dc\ud569\ub2c8\ub2e4. \u2014 \ud45c\uc2dc\ub294 \uc815\ubcf4\uac00 \uc5c6\uac70\ub098 \uacc4\uc0b0\ud560 \uc218 \uc5c6\ub294 \uac12\uc785\ub2c8\ub2e4.",
        "feed": "\ucc98\uce58 \uae30\ub85d \ubc0f \uc8fc\uc694 \uc774\ubca4\ud2b8", "plant": "\uc124\uce58", "defuse": "\ud574\uccb4", "detonate": "\ud3ed\ubc1c",
        "trade": "\ud2b8\ub808\uc774\ub4dc", "headshot": "\ud5e4\ub4dc\uc0f7", "economy": "\uacbd\uc81c", "credits": "\ud06c\ub808\ub4dc",
        "equipment": "\uc7a5\ube44", "missing": "\uc815\ubcf4 \uc5c6\uc74c", "unplaced": "\ub77c\uc6b4\ub4dc \ubbf8\ud655\uc778",
    },
}


def _int(value, limit=2**32 - 1):
    if type(value) is int and 0 <= value <= limit:
        return value


def _label(value, choices):
    if isinstance(value, str):
        folded = value.lower()
        return next((c for c in choices if c.lower() == folded), None)


def _rows(doc, key):
    rows = doc.get(key)
    if rows is None:
        return []
    if not isinstance(rows, list) or any(not isinstance(r, dict) for r in rows):
        raise ValueError("invalid rows")
    return rows


def _ref(value):
    if isinstance(value, dict):
        if value.get("status", "resolved") != "resolved":
            return None
        for key in ("player_state_ref", "player_state_net_guid", "actor_net_guid", "player_id", "id"):
            if key in value:
                return _ref(value[key])
    elif type(value) in (int, str) and value:
        return value


def _roster(players, rounds, conflicts):
    """Keep ambiguous references unresolved, including reused pawn references."""
    states, bodies = {}, {}

    def bind(table, ref, slot):
        if ref is not None and table.setdefault(ref, slot) != slot:
            table[ref] = None

    for slot, player in enumerate(players, 1):
        bind(states, _ref(player), slot)
        bind(bodies, _ref(player.get("character_net_guid")), slot)
        for body in player.get("character_net_guids") or ():
            bind(bodies, _ref(body), slot)
    for row in rounds:
        for entry in _rows(row, "players_at_buy_end"):
            body = entry.get("body") or {}
            bind(bodies, _ref(body.get("character_net_guid")), states.get(_ref(entry)))
    for ref in conflicts:
        bodies[_ref(ref)] = None
    return states, bodies


def _economy(row, records):
    economy = row.get("economy") or records
    result = {}
    for metric in ("credits", "equipment"):
        values = row.get(metric) or row.get("team_" + metric) or {}
        for team in TEAMS:
            entry = economy.get(team) or {}
            value = values.get(team, entry.get(metric, entry.get(metric + "_value")))
            if metric == "equipment" and value is None:
                value = entry.get("loadout_value")
            result.setdefault(metric, {})[team] = _int(value, 1_000_000)
    return result


def _linked(row, ordinal, index, updates):
    return (row.get("kill_data_status") == "matched" and index is not None and index < len(updates)
            and _int(updates[index].get("matched_death", ordinal)) == ordinal)


def _kills(doc, states, teams, stats):
    """Use the death ledger as the spine. Unmatched KillData is never a second kill."""
    updates = _rows(doc, "kill_data")
    replies = {_int(t.get("reply_damage_row_ordinal")) for t in _rows(doc, "trades")}
    replies.discard(None)
    contacts = "contacts" in doc
    stream = "contacts" if contacts else "deaths" if "deaths" in doc else "kills"
    for ordinal, row in enumerate(_rows(doc, stream)):
        if contacts and (row.get("fatal") is not True or row.get("live_kill") is False):
            continue
        update = {}
        index = _int(row.get("observation_index"))
        if _linked(row, ordinal, index, updates):
            update = updates[index]
        killer, victim = (states.get(_ref(row.get(k))) for k in ("killer", "victim"))
        if victim:
            stats[victim]["deaths"] += 1
        if killer != victim and not (teams.get(killer) and teams[killer] == teams.get(victim)):
            if killer:
                stats[killer]["kills"] += 1
            for ref in {_ref(a) for a in update.get("assisting_players") or ()}:
                if slot := states.get(ref):
                    stats[slot]["assists"] += 1
        number = _int(row.get("round_number"), 999)
        if row.get("round_status", "resolved") != "resolved":
            number = None
        weapon = _label(row.get("weapon") or row.get("weapon_name") or update.get("weapon"), WEAPONS)
        if not weapon:
            weapon = EQUIPPABLE_BY_PATH.get(row.get("equippable_class"), (None,))[0]
        time = _int(row.get("death_ms"))
        # KillData.damage_region labels are unverified. RegionalDamage is a separate enum.
        yield number, dict(kind="kill", time_ms=time if time is not None else _int(row.get("time_ms")),
                           killer=killer, victim=victim, weapon=weapon,
                           headshot=row.get("headshot") is True or update.get("headshot") is True
                           or _int(row.get("regional_damage")) == 1,
                           trade=row.get("trade") is True or _int(row.get("damage_row_ordinal")) in replies)


def _clock(event):
    if event["time_ms"] is not None:
        return event["time_ms"]
    # A known site can survive without a clock. Keep it before the outcome.
    return -1 if event["kind"] == "plant" else 2**32


def _objectives(row, states, bodies, stats):
    site = row.get("plant_site")
    index = _int(site, 2)
    site = "ABC"[index] if index is not None else _label(site, "ABC")
    for kind, field, actor in (("plant", "plant_ms", "planter"), ("defuse", "defuse_ms", "defuser"),
                               ("detonate", "explode_ms", None)):
        time = _int(row.get(field))
        evidence = site if kind == "plant" else row.get("result") == kind
        if time is None and not evidence:
            continue
        slot = None
        if actor:
            slot = states.get(_ref(row.get(actor))) or bodies.get(_ref(row.get(actor + "_guid")))
            if slot:
                stats[slot][kind + "s"] += 1
        yield dict(kind=kind, time_ms=time, player=slot, site=site)


def _scoreboard(players, stats, attacker, lang):
    aliases = {"kills": "live_enemy_kills", "deaths": "live_deaths", "assists": "confirmed_assists",
               "first_bloods": "opening_kills", "damage": "enemy_damage_taken_by_targets"}
    for slot, player in enumerate(players, 1):
        team = _label(player.get("team"), TEAMS)
        side = _label(player.get("side"), ("attacker", "defender"))
        if team and attacker:
            side = "attacker" if attacker == team else "defender"
        record = dict(player=f"{LABELS[lang]['player']} {slot}", team=team, side=side,
                      agent=_label(player.get("agent") or player.get("agent_name"), AGENTS))
        for key in ("kills", "deaths", "assists", "plants", "defuses", "first_bloods", "damage"):
            value = None
            for name in ("last_" + key, key, aliases.get(key)):
                candidate = player.get(name)
                if type(candidate) in (int, float) and 0 <= candidate <= 1_000_000:
                    if key == "damage" or type(candidate) is int:
                        value = candidate
                        break
            record[key] = value if value is not None else stats[slot].get(key)
        k, d = record["kills"], record["deaths"]
        record["kd"] = round(k / d, 2) if k is not None and d else None
        yield record


def _opening(row, group, states, teams):
    if "opening_killer" in row:
        return states.get(_ref(row["opening_killer"]))
    start, stop = _int(row.get("buy_end_ms")), _int(row.get("post_round_ms"))
    # An earlier self or team death cannot consume the first enemy kill.
    # An unresolved earlier death can, so retain it when checking ambiguity.
    timed = []
    for event in group:
        t, killer, victim = event["time_ms"], event["killer"], event["victim"]
        if t is None or (start is not None and t < start) or (stop is not None and t > stop):
            continue
        if killer and (killer == victim or (teams[killer] and teams[killer] == teams.get(victim))):
            continue
        timed.append(event)
    if not timed:
        return None
    first = min(timed, key=_clock)
    killer, victim = first["killer"], first["victim"]
    if (teams.get(killer) and teams.get(victim) and teams[killer] != teams[victim]
            and sum(e["time_ms"] == first["time_ms"] for e in timed) == 1):
        return killer


def build_card(doc, lang="en"):
    if not isinstance(doc, dict) or not ("players" in doc or "rounds" in doc):
        raise ValueError("missing match")
    players, rounds = _rows(doc, "players"), _rows(doc, "rounds")
    states, bodies = _roster(players, rounds, doc.get("conflicting_bodies") or ())
    stats, events = defaultdict(Counter), defaultdict(list)
    teams = {i: _label(p.get("team"), TEAMS) for i, p in enumerate(players, 1)}
    if any(isinstance(doc.get(key), list) for key in ("deaths", "kills", "contacts")):
        linked = (isinstance(doc.get("kill_data"), list) and isinstance(doc.get("deaths"), list)
                  and (doc.get("coverage") or {}).get("kill_data_supported", True)
                  and all(_linked(d, i, _int(d.get("observation_index")), doc["kill_data"])
                          for i, d in enumerate(doc["deaths"])))
        for slot in teams:
            stats[slot].update(kills=0, deaths=0)
            if linked:
                stats[slot]["assists"] = 0
    for number, event in _kills(doc, states, teams, stats):
        events[number].append(event)

    confirmed = dict.fromkeys(TEAMS, 0)
    awards = _rows(doc, "awarded")
    awarded = Counter(_label(a.get("winning_team"), TEAMS) for a in awards)
    extra = _int(doc.get("awarded_unplayed"), 1000) or 0
    awarded[None] += max(0, extra - len(awards))
    numbers = Counter(_int(r.get("round_number"), 999) for r in rounds)
    economy = defaultdict(dict)
    for entry in _rows(doc, "economy"):
        number = _int(entry.get("round_number"), 999)
        team = _label(entry.get("team"), TEAMS)
        if number is not None and team:
            economy[number][team] = entry
    half = next((i for i, r in enumerate(rounds[:12], 1) if _int(r.get("side_switch_ms")) is not None
                 or _int(r.get("switch_events"))), 12)
    timeline = []
    for i, row in enumerate(rounds):
        number = _int(row.get("round_number"), 999)
        position = number if number is not None else i
        team = _label(row.get("winning_team"), TEAMS)
        result = _label(row.get("result"), RESULTS)
        if row.get("score_award") is True or row.get("result") == "surrendered":
            status = "awarded"
            awarded[team] += 1
        elif team and row.get("has_played_result", result is not None) is True:
            status = "confirmed"
            confirmed[team] += 1
        else:
            status = "unknown"
        group = events.pop(number, []) if number is not None and numbers[number] == 1 else []
        if opener := _opening(row, group, states, teams):
            stats[opener]["first_bloods"] += 1
            if not group and "contacts" not in doc and "opening_killer" in row:
                # Standalone match.json carries only the opening pair.
                group.append(dict(kind="kill", time_ms=_int(row.get("opening_death_ms")), killer=opener,
                                  victim=states.get(_ref(row.get("opening_victim"))), weapon=None,
                                  headshot=False, trade=False))
        group.extend(_objectives(row, states, bodies, stats))
        timeline.append(dict(round=position + 1, phase=min(2, position // half),
                             status=status, winner=team if status != "unknown" else None, result=result,
                             events=sorted(group, key=_clock), economy=_economy(row, economy[number])))
    attacker = _label(rounds[0].get("attacker_team"), TEAMS) if rounds else None
    unplaced = [e for group in events.values() for e in group]
    labels = LABELS[lang]
    strips = {}
    for row in timeline:
        phase = labels["phases"][row["phase"]]
        strips.setdefault(phase, []).append(_token(row, labels))
    return dict(lang=lang, title=labels["title"], confirmed=confirmed,
                awarded={team: awarded[team] for team in TEAMS} | {"unknown": awarded[None]},
                unknown=sum(r["status"] == "unknown" for r in timeline),
                strips=strips, legend=labels["legend"], trends=_trends(timeline, labels),
                players=list(_scoreboard(players, stats, attacker, lang)), rounds=timeline,
                unplaced=sorted(unplaced, key=_clock))


def _table(headers, rows, fmt):
    if fmt == "html":
        head = "".join(f"<th>{html.escape(h)}</th>" for h in headers)
        body = "".join("<tr>" + "".join(f"<td>{html.escape(v)}</td>" for v in row) + "</tr>"
                       for row in rows)
        return f"<div><table><thead><tr>{head}</tr></thead><tbody>{body}</tbody></table></div>"
    if fmt == "markdown":
        return "\n".join("| " + " | ".join(row) + " |" for row in (headers, ["---"] * len(headers), *rows))

    def width(text):
        return sum(2 if east_asian_width(c) in ("W", "F") else 1 for c in text)

    widths = [max(map(width, column)) for column in zip(headers, *rows)]
    return "\n".join("  ".join(v + " " * (w - width(v)) for v, w in zip(row, widths)).rstrip()
                     for row in (headers, *rows))


def _sparkline(values, peak, svg):
    ramp = ".:-=+*#%@"
    if not svg:
        return "".join("?" if v is None else ramp[round(v * (len(ramp) - 1) / peak)] for v in values)
    bars = []
    for i, value in enumerate(values):
        x = i * 7
        if value is None:
            bars.append(f'<text x="{x}" y="24" font-size="9">?</text>')
        else:
            h = 1 + round(value * 23 / peak)
            bars.append(f'<rect x="{x}" y="{24-h}" width="5" height="{h}"/>')
    return (f'<svg aria-hidden="true" viewBox="0 0 {7*len(values)} 24" '
            f'width="{7*len(values)}" height="24">{"".join(bars)}</svg>')


def _trends(rounds, labels):
    trends = {}
    for metric in ("credits", "equipment"):
        series = {team: [r["economy"][metric][team] for r in rounds] for team in TEAMS}
        peak = max((v for values in series.values() for v in values if v is not None), default=None)
        if peak is None:
            trends[metric] = labels["missing"]
        else:
            trends[metric] = {"peak": peak, "sparklines": {
                team: _sparkline(values, peak or 1, False) for team, values in series.items()}}
    return trends


def _describe(event, labels):
    def who(slot):
        return f"{labels['player']} {slot}" if slot else "?"

    time = event["time_ms"]
    prefix = f"{time // 60000:02}:{time // 1000 % 60:02} " if time is not None else ""
    if event["kind"] == "kill":
        markers = [event["weapon"]] if event["weapon"] else []
        markers.extend(labels[k] for k in ("headshot", "trade") if event[k])
        tail = " [" + " \u00b7 ".join(markers) + "]" if markers else ""
        return prefix + who(event["killer"]) + " \u2192 " + who(event["victim"]) + tail
    parts = [labels[event["kind"]], event["site"], who(event["player"]) if event["player"] else None]
    return prefix + " ".join(filter(None, parts))


def _token(row, labels):
    if row["status"] == "unknown":
        return "?"
    if row["status"] == "awarded":
        return "+" + labels.get(row["winner"], "?")
    return ("W" if row["winner"] == "Blue" else "L") + "(" + RESULTS.get(row["result"], "?") + ")"


def render(card, fmt="markdown", *, first=True, last=True):
    if fmt == "json":
        return json.dumps(card, ensure_ascii=False, indent=2, allow_nan=False) + "\n"
    lang = card["lang"]
    labels = LABELS[lang]
    web = fmt == "html"
    lines = []

    def heading(text, level=2):
        if web:
            lines.append(f"<h{level}>{html.escape(text)}</h{level}>")
        elif fmt == "ansi":
            lines.append(f"\033[1;36m{text}\033[0m")
        else:
            lines.append("#" * level + " " + text)

    def paragraph(text):
        lines.append(f"<p>{html.escape(text)}</p>" if web else text)

    if web and first:
        lines.append(f'<!doctype html><html lang="{html.escape(lang)}"><meta charset="utf-8">'
                     '<meta name="viewport" content="width=device-width, initial-scale=1">'
                     f'<title>{html.escape(card["title"])}</title>' + """
<style>
body{max-width:68rem;margin:auto;padding:1.5rem;background:#101927;color:#e9eff8;
font:16px/1.6 system-ui,sans-serif;font-variant-numeric:tabular-nums}
h1,h2{color:#72e6cf;line-height:1.15}h2{margin-top:2rem}div{overflow:auto}
table{width:100%;white-space:nowrap;border-collapse:collapse}td,th{padding:.45rem;text-align:right}
td:first-child,th:first-child{text-align:left}th,tr:nth-child(even){background:#1d2b40}
svg{fill:#72e6cf;vertical-align:middle;max-width:100%}p{margin:.45rem 0}
</style><body>""")
    heading(card["title"], 1)
    for key in ("confirmed", "awarded"):
        score = card[key]
        text = f"{labels[key]} \u00b7 {labels['Blue']} {score['Blue']} \u2013 {score['Red']} {labels['Red']}"
        if score.get("unknown"):
            text += f" \u00b7 {labels['unknown']} {score['unknown']}"
        paragraph(text)
    paragraph(f"{labels['unknown']} \u00b7 {card['unknown']}")
    heading(labels["scoreboard"])
    rows = []
    for player in card["players"]:
        cells = []
        for key in COLUMNS:
            value = player[key]
            if value is None:
                cells.append("\u2014")
            elif key == "kd":
                cells.append(f"{value:.2f}")
            else:
                cells.append(labels.get(value, str(value)) if key in ("team", "side") else str(value))
        rows.append(cells)
    if rows:
        lines.append(_table(labels["headers"].split("|"), rows, fmt))
        paragraph(labels["note"])
    else:
        paragraph(labels["missing"])

    heading(labels["rounds"])
    rounds = card["rounds"]
    for name, tokens in card["strips"].items():
        paragraph(name + " \u00b7 " + " ".join(tokens))
    paragraph(card["legend"] if rounds else labels["missing"])

    heading(labels["feed"])
    groups = [(f"R{r['round']} {_token(r, labels)}", r["events"]) for r in rounds]
    if card["unplaced"]:
        groups.append((labels["unplaced"], card["unplaced"]))
    for name, events in groups:
        heading(name, 3)
        if events:
            descriptions = [_describe(e, labels) for e in events]
            if web:
                lines.append("<ul>" + "".join(f"<li>{html.escape(d)}</li>" for d in descriptions) + "</ul>")
            else:
                lines.append("\n".join("- " + d for d in descriptions))
        else:
            paragraph(labels["missing"])
    if not groups:
        paragraph(labels["missing"])

    heading(labels["economy"])
    for metric, trend in card["trends"].items():
        if isinstance(trend, str):
            paragraph(labels[metric] + " \u00b7 " + trend)
            continue
        heading(labels[metric], 3)
        for team in TEAMS:
            values = [r["economy"][metric][team] for r in rounds]
            numbers = " ".join("?" if v is None else str(v) for v in values)
            if web:
                spark = _sparkline(values, trend["peak"] or 1, True)
                lines.append(f"<p>{html.escape(labels[team])} {spark} \u00b7 {html.escape(numbers)}</p>")
            else:
                spark = trend["sparklines"][team]
                chart = f"`{spark}`" if fmt == "markdown" else spark
                paragraph(f"{labels[team]} {chart} \u00b7 {numbers}")
    if web and last:
        lines.append("</body></html>")
    return "\n\n".join(lines) + "\n"


def _load(source, output):
    if source == "-":
        if output:
            atomic_io.refuse_input_path(output, [])
        return atomic_io.strict_json_loads(sys.stdin.read())
    path = Path(source)
    directory = atomic_io.is_dir(path)
    if output:
        protected = [path / name for name in REPORT_FILES] if directory else [path]
        atomic_io.refuse_input_path(output, protected)
    if not directory:
        return atomic_io.strict_json_loads(path.read_bytes())
    doc = atomic_io.strict_json_loads((path / "match.json").read_bytes())
    for name in ("contacts", "trades", "rounds"):
        stream = path / (name + ".ndjson")
        if atomic_io.is_file(stream):
            rows = atomic_io.iter_json_objects(stream)
            if name == "rounds":
                # match.json omits pawn references and the buy-end lineup.
                for row, detail in zip(_rows(doc, name), rows, strict=True):
                    if row.get("round_number") != detail.get("round_number"):
                        raise ValueError("round mismatch")
                    for field in ("planter_guid", "defuser_guid", "players_at_buy_end", "side_switch_ms"):
                        row.setdefault(field, detail.get(field))
            elif name == "contacts":
                doc[name] = [r for r in rows if r.get("fatal") is True]
            else:
                doc[name] = list(rows)
    return doc


class _Parser(argparse.ArgumentParser):
    def error(self, message):
        # argparse normally echoes paths, invalid choices and unrecognized options.
        self.exit(2, "Invalid arguments. Use --help.\n")


def main(argv=None):
    parser = _Parser(prog="match_summary_card", description=__doc__, allow_abbrev=False)
    parser.add_argument("source", nargs="?", help="gameplay JSON, match report directory, or -")
    parser.add_argument("--input", help="alternative to positional source")
    parser.add_argument("--format", choices=("markdown", "html", "ansi", "json"), default="markdown")
    parser.add_argument("--lang", choices=tuple(LABELS), default="en")
    parser.add_argument("--output", type=Path)
    args = parser.parse_args(argv)
    if bool(args.source) == bool(args.input):
        parser.error("expected one input")
    try:
        card = build_card(_load(args.source or args.input, args.output), args.lang)
        result = render(card, args.format)
        if args.output:
            atomic_io.atomic_write_text(args.output, result)
        else:
            atomic_io.console(result.rstrip("\n"))
    except (OSError, ValueError, TypeError, KeyError, AttributeError, OverflowError, RecursionError, RuntimeError):
        atomic_io.best_effort_stderr("Cannot read match or write summary.")
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
