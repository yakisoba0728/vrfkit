"""English and Korean presentations of the same anonymous projection."""

from __future__ import annotations

import html
from typing import Any
from unicodedata import east_asian_width

from ..core.errors import require, service
from ..core.json_io import dumps
from ..core.privacy import TEAMS
from .models import Card, CardFormat

RESULTS = {"elimination": "E", "defuse": "D", "detonate": "P", "time_expired": "T"}
COLUMNS = (
    "player",
    "team",
    "side",
    "agent",
    "kills",
    "deaths",
    "assists",
    "kd",
    "plants",
    "defuses",
    "first_bloods",
    "damage",
)
LABELS: dict[str, dict[str, Any]] = {
    "en": {
        "title": "Match summary",
        "scoreboard": "Scoreboard",
        "rounds": "Rounds",
        "player": "Player",
        "headers": "Player|Team|First side|Agent|K|D|A|K/D|Plants|Defuses|First bloods|Damage",
        "Blue": "Blue",
        "Red": "Red",
        "attacker": "Attack",
        "defender": "Defense",
        "confirmed": "Confirmed",
        "awarded": "Awarded",
        "unknown": "Unknown",
        "phases": ("Half 1", "Half 2", "Overtime"),
        "legend": "Blue perspective \xb7 W win / L loss \xb7 E elimination \xb7 D defuse \xb7 P detonation \xb7 T time expired \xb7 + award \xb7 ? unknown",
        "note": "Published totals where available, otherwise observed counts. \u2014 means unavailable or undefined.",
        "feed": "Killfeed & key events",
        "plant": "Plant",
        "defuse": "Defuse",
        "detonate": "Detonation",
        "trade": "Trade",
        "headshot": "Headshot",
        "economy": "Economy",
        "credits": "Credits",
        "equipment": "Equipment",
        "missing": "unavailable",
        "unplaced": "Unassigned",
    },
    "ko": {
        "title": "\uacbd\uae30 \uc694\uc57d",
        "scoreboard": "\uc810\uc218\ud310",
        "rounds": "\ub77c\uc6b4\ub4dc",
        "player": "\ud50c\ub808\uc774\uc5b4",
        "headers": "\ud50c\ub808\uc774\uc5b4|\ud300|\uccab \uc9c4\uc601|\uc694\uc6d0|\ud0ac|\ub370\uc2a4|\ub3c4\uc6c0|K/D|\uc124\uce58|\ud574\uccb4|\uc120\ucde8 \ud0ac|\ud53c\ud574\ub7c9",
        "Blue": "\ube14\ub8e8",
        "Red": "\ub808\ub4dc",
        "attacker": "\uacf5\uaca9",
        "defender": "\uc218\ube44",
        "confirmed": "\ud655\uc815",
        "awarded": "\ubd80\uc5ec",
        "unknown": "\ubbf8\ud655\uc778",
        "phases": ("\uc804\ubc18", "\ud6c4\ubc18", "\uc5f0\uc7a5\uc804"),
        "legend": "\ube14\ub8e8 \uae30\uc900 \xb7 W \uc2b9 / L \ud328 \xb7 E \uc12c\uba78 \xb7 D \ud574\uccb4 \xb7 P \ud3ed\ubc1c \xb7 T \uc2dc\uac04 \ucd08\uacfc \xb7 + \ubd80\uc5ec \xb7 ? \ubbf8\ud655\uc778",
        "note": "\uacf5\uc2dd \uc9d1\uacc4\uac00 \uc5c6\uc73c\uba74 \uad00\uce21 \ud69f\uc218\ub97c \ud45c\uc2dc\ud569\ub2c8\ub2e4. \u2014 \ud45c\uc2dc\ub294 \uc815\ubcf4\uac00 \uc5c6\uac70\ub098 \uacc4\uc0b0\ud560 \uc218 \uc5c6\ub294 \uac12\uc785\ub2c8\ub2e4.",
        "feed": "\ucc98\uce58 \uae30\ub85d \ubc0f \uc8fc\uc694 \uc774\ubca4\ud2b8",
        "plant": "\uc124\uce58",
        "defuse": "\ud574\uccb4",
        "detonate": "\ud3ed\ubc1c",
        "trade": "\ud2b8\ub808\uc774\ub4dc",
        "headshot": "\ud5e4\ub4dc\uc0f7",
        "economy": "\uacbd\uc81c",
        "credits": "\ud06c\ub808\ub4dc",
        "equipment": "\uc7a5\ube44",
        "missing": "\uc815\ubcf4 \uc5c6\uc74c",
        "unplaced": "\ub77c\uc6b4\ub4dc \ubbf8\ud655\uc778",
    },
}
_STYLE = """
<style>
body{margin:auto;max-width:68rem;padding:1.5rem;background:#101927;color:#e9eff8;
font:16px/1.6 system-ui,sans-serif;font-variant-numeric:tabular-nums}
h1,h2{color:#72e6cf;line-height:1.15}div{overflow:auto}h2{margin-top:2rem}
table{width:100%;border-collapse:collapse;white-space:nowrap}td,th{padding:.45rem;text-align:right}
th,tr:nth-child(even){background:#1d2b40}td:first-child,th:first-child{text-align:left}
p{margin:.45rem 0}svg{fill:#72e6cf;vertical-align:middle;max-width:100%}
</style><body>"""


def token(row: dict, labels: dict) -> str:
    if row["status"] == "awarded":
        return "+" + labels.get(row["winner"], "?")
    if row["status"] != "confirmed":
        return "?"
    letter = "W" if row["winner"] == "Blue" else "L"
    return f"{letter}({RESULTS.get(row['result'], '?')})"


def trends(rounds: list[dict], labels: dict) -> dict:
    ramp = ".:-=+*#%@"
    result = {}
    for metric in ("credits", "equipment"):
        series = {team: [r["economy"][metric][team] for r in rounds] for team in TEAMS}
        peak = max((n for values in series.values() for n in values if n is not None), default=None)
        if peak is None:
            result[metric] = labels["missing"]
            continue
        sparks = {
            k: "".join("?" if n is None else ramp[round(8 * n / (peak or 1))] for n in values)
            for k, values in series.items()
        }
        result[metric] = {"peak": peak, "sparklines": sparks}
    return result


def _bars(values, peak):
    width = len(values) * 7
    markup = [f'<svg aria-hidden="true" viewBox="0 0 {width} 24" width="{width}" height="24">']
    for i, value in enumerate(values):
        if value is None:
            markup.append(f'<text x="{7 * i}" y="24" font-size="9">?</text>')
        else:
            height = 1 + round(23 * value / (peak or 1))
            markup.append(f'<rect x="{7 * i}" y="{24 - height}" width="5" height="{height}"/>')
    return "".join(markup) + "</svg>"


def _description(event, words):
    def name(slot):
        return f"{words['player']} {slot}" if slot else "?"

    clock = event["time_ms"]
    prefix = "" if clock is None else f"{clock // 60000:02}:{clock // 1000 % 60:02} "
    if event["kind"] == "kill":
        summary = f"{name(event['killer'])} \u2192 {name(event['victim'])}"
        tags = [event["weapon"], *(words[key] for key in ("headshot", "trade") if event[key])]
        marker = " \xb7 ".join(filter(None, tags))
        return prefix + summary + (f" [{marker}]" if marker else "")
    slot = event["player"]
    parts = (words[event["kind"]], event["site"], name(slot) if slot else None)
    return prefix + " ".join(filter(None, parts))


def _table(players, labels, fmt):
    def cell(key, value):
        if value is None:
            return "\u2014"
        if key == "kd":
            return f"{value:.2f}"
        return labels.get(value, str(value)) if key in ("team", "side") else str(value)

    head = labels["headers"].split("|")
    rows = [[cell(key, player[key]) for key in COLUMNS] for player in players]
    if fmt == "html":

        def record(tag, values):
            cells = "".join(f"<{tag}>{html.escape(text)}</{tag}>" for text in values)
            return f"<tr>{cells}</tr>"

        body = "".join(record("td", row) for row in rows)
        return f"<div><table><thead>{record('th', head)}</thead><tbody>{body}</tbody></table></div>"
    if fmt == "markdown":
        return "\n".join("| " + " | ".join(line) + " |" for line in [head, ["---"] * len(head), *rows])

    def width(text):
        return sum(1 + (east_asian_width(ch) in "WF") for ch in text)

    widths = [max(map(width, col)) for col in zip(head, *rows, strict=True)]
    return "\n".join(
        "  ".join(v + " " * (w - width(v)) for w, v in zip(widths, row, strict=True)).rstrip()
        for row in (head, *rows)
    )


@service
def render_card(
    card: Card, *, format: CardFormat | str = CardFormat.MARKDOWN, first: bool = True, last: bool = True
) -> str:
    """Render a projected card. first/last frame a multi-match HTML document."""
    require(format in ("json", "markdown", "ansi", "html"))
    if format == "json":
        return dumps(card, sort_keys=False)
    labels = LABELS[card["lang"]]
    web = format == "html"
    parts = []

    def heading(title, depth=2):
        if web:
            parts.append(f"<h{depth}>{html.escape(title)}</h{depth}>")
        elif format == "ansi":
            parts.append(f"\033[1;36m{title}\033[0m")
        else:
            parts.append("#" * depth + " " + title)

    def paragraph(text):
        parts.append(f"<p>{html.escape(text)}</p>" if web else text)

    if first and web:
        parts.append(
            f'<!doctype html><html lang="{html.escape(card["lang"])}"><meta charset="utf-8">'
            '<meta name="viewport" content="width=device-width, initial-scale=1">'
            f"<title>{html.escape(card['title'])}</title>" + _STYLE
        )
    heading(card["title"], 1)
    for key in ("confirmed", "awarded"):
        score = card[key]
        line = f"{labels[key]} \xb7 {labels['Blue']} {score['Blue']} \u2013 {score['Red']} {labels['Red']}"
        if score.get("unknown"):
            line += f" \xb7 {labels['unknown']} {score['unknown']}"
        paragraph(line)
    paragraph(f"{labels['unknown']} \xb7 {card['unknown']}")
    heading(labels["scoreboard"])
    if card["players"]:
        parts.append(_table(card["players"], labels, format))
        paragraph(labels["note"])
    else:
        paragraph(labels["missing"])
    heading(labels["rounds"])
    for phase, outcomes in card["strips"].items():
        paragraph(phase + " \xb7 " + " ".join(outcomes))
    paragraph(card["legend"] if card["rounds"] else labels["missing"])
    heading(labels["feed"])
    sections = [(f"R{r['round']} {token(r, labels)}", r["events"]) for r in card["rounds"]]
    if card["unplaced"]:
        sections.append((labels["unplaced"], card["unplaced"]))
    if not sections:
        paragraph(labels["missing"])
    for title, events in sections:
        heading(title, 3)
        entries = [_description(e, labels) for e in events]
        if not entries:
            paragraph(labels["missing"])
        elif web:
            parts.append("<ul>" + "".join(f"<li>{html.escape(entry)}</li>" for entry in entries) + "</ul>")
        else:
            parts.append("\n".join("- " + text for text in entries))
    heading(labels["economy"])
    for metric, trend in card["trends"].items():
        if isinstance(trend, str):
            paragraph(f"{labels[metric]} \xb7 {trend}")
            continue
        heading(labels[metric], 3)
        for team in TEAMS:
            values = [r["economy"][metric][team] for r in card["rounds"]]
            numbers = " ".join("?" if n is None else str(n) for n in values)
            if web:
                chart = _bars(values, trend["peak"])
                parts.append(f"<p>{labels[team]} {chart} \xb7 {html.escape(numbers)}</p>")
            else:
                spark = trend["sparklines"][team]
                chart = f"`{spark}`" if format == "markdown" else spark
                paragraph(f"{labels[team]} {chart} \xb7 {numbers}")
    if web and last:
        parts.append("</body></html>")
    return "\n\n".join(parts) + "\n"
