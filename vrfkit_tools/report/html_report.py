"""Render one offline HTML document from a closed anonymous projection."""
from __future__ import annotations

from collections import Counter
from html import escape
from statistics import median

from ..analytics.inputs import Source
from ..analytics.mechanics import analyze_match

_STYLE = """
*{box-sizing:border-box}
body{margin:auto;padding:3vw;max-width:1280px;background:#0b1018;color:#eef3fc;
 font:15px/1.55 system-ui,sans-serif;font-variant-numeric:tabular-nums}
header,section{padding:clamp(14px,2.4vw,32px);margin:0 0 20px;border:1px solid #293747;
 background:#121c28;border-radius:12px}
header{border-top:4px solid #72f2c8;display:flex;align-items:center;justify-content:space-between;flex-wrap:wrap}
h1,h2,p{margin:0 0 .55rem}h1{font-size:clamp(22px,4vw,36px)}h2{font-size:20px}
small{color:#72f2c8;letter-spacing:.14em;text-transform:uppercase;font-weight:700}
p,footer{color:#b0c0d3;font-size:14px}strong{font-size:2em}
.blue{color:#83cbff}.red{color:#ff939e}
.scroll{overflow:auto}table{width:100%;border-collapse:collapse;font-size:14px}
td,th{padding:10px;text-align:right;border-bottom:1px solid #2b394a;white-space:nowrap}
th{color:#b0c0d3;font-size:12px}td:first-child,th:first-child{text-align:left;font-weight:600}
tbody tr:hover{background:#1c2b3d}
ol{display:grid;grid-template-columns:repeat(auto-fit,minmax(138px,1fr));list-style:none;padding:0;gap:6px}
li{display:flex;flex-direction:column;border-top:3px solid;padding:8px;background:#0b131f;font-size:13px}
li b{color:#eef3fc}svg{display:block;width:100%;height:auto}
td svg{min-width:120px}details{margin-top:14px}summary{cursor:pointer;color:#72f2c8}
@media print{section,tr{break-inside:avoid}.scroll{overflow:visible}td,th{font-size:9px;padding:3px}}
"""


def _text(value):
    return escape(str(value) if value is not None else "-", quote=True)


def _table(headers, rows, charts=None):
    head = "".join(f'<th scope="col">{_text(v)}</th>' for v in headers)
    body = []
    for i, row in enumerate(rows):
        cells = "".join(f"<td>{_text(v)}</td>" for v in row)
        if charts is not None:
            cells += "<td>" + charts[i] + "</td>"
        body.append("<tr>" + cells + "</tr>")
    return f'<div class="scroll"><table><thead><tr>{head}</tr></thead><tbody>{"".join(body)}</tbody></table></div>'


def _percent(a, b):
    return f"{100 * a / b:.1f}%" if b else None


def _median(rows, key):
    values = [r[key] for r in rows if r[key] is not None]
    return round(median(values), 1) if values else None


def _bars(series, maximum, title, height):
    width = max(10, len(series[0])) * 20
    bars = []
    for j, values in enumerate(series):
        for i, value in enumerate(values):
            if value is not None:
                h = round(height * value / max(1, maximum), 2)
                x = 20 * i + j * 9 + 1
                color = ("#83cbff", "#ff939e")[j] if len(series) > 1 else "#72f2c8"
                bars.append(f'<rect x="{x}" y="{height-h:.2f}" width="{16//len(series)}" height="{h}" fill="{color}"/>')
    if not bars:
        return "-"
    return f'<svg role="img" viewBox="0 0 {width} {height}"><title>{_text(title)}</title>{"".join(bars)}</svg>'


def _score_bar(score):
    total = score["Blue"] + score["Red"]
    if not total:
        return ""
    blue = round(100 * score["Blue"] / total, 2)
    return (f'<svg viewBox="0 0 100 1" role="img"><title>Share of round wins</title>'
            f'<rect width="100" height="1" fill="#ff939e"/>'
            f'<rect width="{blue}" height="1" fill="#83cbff"/></svg>')


def _economy(rounds):
    teams = ("Blue", "Red")
    series = [[r["economy"][team]["start_money"] for r in rounds] for team in teams]
    maximum = max((v for values in series for v in values if v is not None), default=0)
    if not any(v is not None for values in series for v in values):
        return "<p>No starting balances observed.</p>"
    chart = _bars(series, maximum, "Average starting credits per player by round", 70)
    rows = [[r["round_number"] + 1, *[r["economy"][team][key] for team in teams
                                   for key in ("start_money", "end_money", "start_loadout_value")]] for r in rounds]
    table = _table(["Round", "Blue start", "End", "Loadout", "Red start", "End", "Loadout"], rows)
    return (f'<p>Mean starting credits per player, 0 to {_text(maximum)}. '
            '<span class="blue">Blue</span> / <span class="red">Red</span></p>' + chart
            + "<details><summary>Round balances and starting loadouts</summary>" + table + "</details>")


def _aim(profiles):
    rows, charts, refits = [], [], []
    for p in profiles:
        for r in p["rounds"]:
            local = r["refit"]
            if local and local["sensitivity"] is not None:
                refits.append([f'Player {p["player"]}', r["round_number"] + 1, local["sensitivity"],
                               local["coherence"], local["samples"], ", ".join(local["warnings"])])
        rows.append([f'Player {p["player"]}', p["sensitivity"], p["coherence"], p["samples"],
                     _median(p["rounds"], "rms_yaw_deg"), ", ".join(p["warnings"]) or "-"])
        charts.append(_bars([[r["coherence"] for r in p["rounds"]]], 1, "Round coherence, 0 to 1", 54))
    table = _table(["Player", "Sensitivity", "Coherence", "Ticks", "RMS deg", "Cautions", "By round"], rows, charts)
    if refits:
        table += ("<details><summary>Independent round estimates where the match fit was weak</summary>"
                  + _table(["Player", "Round", "Sensitivity", "Coherence", "Ticks", "Cautions"], refits)
                  + "</details>")
    return table


def _mechanics(players):
    patterns, mistakes, movement = [], [], []
    for p in players:
        name = f'Player {p["player"]}'
        events = p["engagements"]
        kinds = Counter(s["pattern"] for s in events)
        moves = Counter(s["movement"] for s in events)
        gaze = Counter(f["gaze"] for f in p["flashes"])
        patterns.append([name, kinds["tap"], kinds["burst"], kinds["spray"], _median(events, "pre_aim_error_deg"),
                         _median(events, "aim_error_deg"),
                         _median(events, "time_to_damage_ms"), _median(events, "time_to_kill_ms")])
        movement.append([name, *[moves[k] for k in ("standing", "counter_strafe_deadzone", "lateral_ad",
                                                    "forward_back_ws", "airborne", None)]])
        mistakes.append([name, f'{p["utility_deaths"]}/{p["equipment_observed"]}',
                         f'{p["reload_deaths"]}/{p["reload_observed"]}',
                         len(p["banked_rounds"]) if p["charge_observed"] else None,
                         gaze["looked_at"], gaze["partial_turn"], gaze["dodged"]])
    return (_table(["Player", "Tap", "Burst", "Spray", "Pre-aim (deg)", "Aim error (deg)", "Damage (ms)", "Kill (ms)"], patterns)
            + "<h3>Movement at first shot</h3>"
            + _table(["Player", "Standing", "Deadzone", "Lateral", "Forward / back", "Airborne", "Unknown"], movement)
            + "<h3>Mistakes and flash gaze</h3>"
            + "<p>Deaths with non-gun or reload state / observed deaths. Banked counts consecutive full-charge "
              "rounds after the first, using observed pre-cast charge as a proxy. Gaze covers measured flashes only.</p>"
            + _table(["Player", "Non-gun", "Reload", "Banked", "Looked at", "Partial turn", "Dodged"], mistakes))


def html_report(source: Source, *, redact: bool = True) -> str:
    """Return a self-contained dossier. Roster labels stay anonymous in every mode."""
    data = analyze_match(source)
    players, rounds = data["players"], data["rounds"]
    score = Counter(r["winner"] for r in rounds)
    board = []
    for p in sorted(players, key=lambda row: (row["team"] or "?", -(row["acs"] or 0))):
        board.append([f'Player {p["player"]}', p["team"], p["kills"], p["deaths"], p["assists"],
                      round(p["acs"], 1) if p["acs"] is not None else None, p["adr"],
                      _percent(p["head_hits"], p["hits"]), _percent(p["head_kills"], p["observed_kills"])])
    scoreboard = _table(["Player", "Team", "K", "D", "A", "ACS", "ADR", "VALORANT HS% hits", "CS2 HS% kills"], board)
    timeline = "".join(f'<li class="{_text((r["winner"] or "").lower())}">R{r["round_number"]+1:02} '
                       f'{_text(r["winner"])}<b>{_text(r["reason"])}</b></li>' for r in rounds)
    duos = []
    for pair in data["duos"]:
        a, b = pair["players"]
        distance = pair["untraded_distance_cm"]
        duos.append([f"Player {a} + {b}", pair["trades"], pair["opportunities"],
                     _percent(pair["trades"], pair["opportunities"]), pair["opening_pairs"],
                     round(distance / 100, 1) if distance is not None else None, pair["distance_samples"]])
    pairs = _table(["Pair", "Trades", "Deaths", "Rate", "Opening trades", "Untraded (m)", "Samples"], duos)
    return f"""<!doctype html>
<html lang="en"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'">
<title>Match dossier | vrfkit</title><style>{_STYLE}</style></head><body>
<header><div><small>vrfkit / Tactical review</small><h1>Match dossier</h1>
<p>{len(rounds)} round{'s' if len(rounds) != 1 else ''} &middot;
{len(players)} player{'s' if len(players) != 1 else ''} &middot; Anonymous</p></div>
<strong><span class="blue">Blue {score['Blue']}</span> &ndash; <span class="red">{score['Red']} Red</span></strong>{_score_bar(score)}</header>
<main><section><h2>Scoreboard</h2><p>Headshots as a share of regional firearm hits and of enemy kills.</p>
{scoreboard}</section><section><h2>Round timeline</h2><p>One priority win reason per round, inferred from observed events.</p>
<ol>{timeline}</ol></section><section><h2>Economy</h2>{_economy(rounds)}</section>
<section><h2>Mouse sensitivity estimates</h2><p>128 Hz yaw lattice. Coherence runs from 0 to 1.
RMS is the median round turn magnitude on retained ticks. Quantization may hide smaller steps.</p>
{_aim(data['sensitivity'])}</section>
<section><h2>Mechanics and mistakes</h2><p>Shots group within 350 ms. Medians use linked events only.
Angles to the first hit target use standing eye height, 100 ms before and at burst start.</p>
{_mechanics(players)}</section><section><h2>Duo synergy</h2>
<p>Pair trades per combined enemy-caused death. Distance is the mean separation at untraded deaths.</p>
{pairs}</section></main><footer>A dash marks unavailable evidence. Counts reflect observations only.</footer>
</body></html>
"""


def main(argv=None) -> int:
    """Standalone entry point for explicitly redacted local HTML publication."""
    from ..cli import _Parser
    import sys
    from pathlib import Path

    from ..core import atomic_io
    from ..core.errors import ToolError

    parser = _Parser(description="Write an offline anonymous HTML match report.", allow_abbrev=False)
    parser.add_argument("source", type=Path)
    parser.add_argument("-o", "--output", type=Path, required=True)
    parser.add_argument("--redact", action="store_true", default=True, help="Use anonymous labels (always on).")
    try:
        args = parser.parse_args(argv)
        atomic_io.refuse_input_path(args.output, [args.source])
        atomic_io.atomic_write_text(args.output, html_report(args.source, redact=args.redact))
    except ToolError as error:
        print(error.public_message, file=sys.stderr)
        return error.exit_code
    except OSError:
        print("local I/O failure", file=sys.stderr)
        return 4
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
