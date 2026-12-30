"""Tactical rates over explicit opportunities, keeping unknown and excluded units separate."""

from __future__ import annotations

import os
from collections import Counter, defaultdict
from collections.abc import Callable, Iterable
from typing import cast, overload

from ..core.errors import require, service
from ..core.privacy import PLAYED, TEAMS, anonymous_slot, unsigned
from .evidence import Evidence, bounded, gameplay_round, live, report_round
from .inputs import Match, Source, indexed, load_match, number, rows, sources, version
from .models import Participant, Rate, TacticalMatch, TacticalReport

ROLES = ("attack", "defense")
TIERS = ("pistol", "eco", "half_force", "full_buy")
SITES = ("A", "B", "C")
BUCKETS = ("2K", "3K", "4K", "5K+")
DEFINITIONS = (
    "Labels are local to one input. Repeated inputs are separate matches.",
    (
        "Observed is the numerator or measured total. Eligible units have known outcomes. "
        "Unknown lacks evidence. Excluded is outside the population. Unstarted awards appear only in round totals."
    ),
    (
        "K/A/S/T count rounds with enemy kill, confirmed assist, no live death, or a trade within 5000 ms. "
        "Team KAST and multi-kills pool player-rounds. Team ADR sums enemy damage per measured team-round."
    ),
    (
        "HS uses positive enemy hits with region 0, 1 or 2. Fatal HS uses killing blows only. "
        "Gameplay JSON only establishes participation through linked deaths, kills and assists. "
        "It lacks all-hit damage and continuous lineup evidence."
    ),
    "FK% uses FK / (FK + FD). Clutches require continuous 5v5 starting lineups and verified windows.",
    "Site rates require an explicitly observed site. Retake wins require a subsequent defuse.",
    (
        "Economy requires five starting snapshots and an explicit pistol flag. Non-pistol mean loadout "
        "thresholds are 1500 for half/force and 3900 for full buy."
    ),
)


def percent(n: float, d: int) -> float | None:
    return round(100 * n / d, 2) if d else None


class _Sample:
    __slots__ = ("eligible", "excluded", "observed", "unknown")

    def __init__(self, excluded: int = 0):
        self.observed: float = 0
        self.eligible = self.unknown = 0
        self.excluded = excluded

    def add(self, value: float | None, applies: bool | None = True) -> None:
        if applies is False:
            self.excluded += 1
        elif value is None or applies is None:
            self.unknown += 1
        else:
            self.observed += value
            self.eligible += 1

    def counts(self) -> Rate:
        return Rate(
            observed=self.observed, eligible=self.eligible, unknown=self.unknown, excluded=self.excluded
        )

    def rate(self) -> dict:
        return dict(self.counts(), pct=percent(self.observed, self.eligible))


def _samples(names: Iterable[str]) -> dict[str, _Sample]:
    return {name: _Sample() for name in names}


def _rates(samples: dict[str, _Sample]) -> dict:
    return {name: sample.rate() for name, sample in samples.items()}


def _tier(r: dict, ev: Evidence, team: str) -> str | None:
    snapshots = r.get("starting_economy")
    pistol = r.get("pistol_round")
    if snapshots is None or type(pistol) is not bool:
        return None
    by_player = indexed(snapshots, "player_state_net_guid")
    members = [p for p, assigned in ev.teams.items() if assigned == team]
    if len(members) != 5 or any(p not in by_player for p in members):
        return None
    money = [by_player[p].get("start_money") for p in members]
    equipment = [by_player[p].get("start_loadout_value") for p in members]
    if not all(map(unsigned, money + equipment)):
        return None
    if pistol:
        return "pistol" if set(money) == {800} else None
    total = sum(value for value in equipment if value is not None)
    return "eco" if total < 5 * 1500 else "half_force" if total < 5 * 3900 else "full_buy"


def _site(r: dict) -> str | bool | None:
    """False excludes a known non-plant. None withholds unverifiable placements."""
    if not bounded(r) or r.get("objective_loss"):
        return None
    plant, site = r.get("plant_ms"), r.get("plant_site")
    if plant is None:
        if r["result"] in ("detonate", "defuse") or any(
            r.get(field) is not None for field in ("plant_site", "defuse_ms", "explode_ms", "planter_guid")
        ):
            return None
        return False
    if not live(r, plant) or not unsigned(site, 2):
        return None
    if "site_source" in r:
        if (
            r["site_source"] not in ("property", "rpc", "both")
            or r.get("observed_site_index") != site
            or r.get("site_agrees_with_destination") is False
        ):
            return None
    elif r.get("plant_site_source") not in ("timed_bomb", "plant_rpc", "both"):
        return None
    return SITES[site]


def _retake(r: dict, won: bool | None) -> bool | None:
    defuse, explode, stop = (r.get(k) for k in ("defuse_ms", "explode_ms", "next_open_ms"))
    for clock in (defuse, explode):
        if clock is not None and (
            not unsigned(clock) or clock <= r["plant_ms"] or stop is not None and clock >= stop
        ):
            return None
    if won is False and defuse is None and r["result"] in ("detonate", "elimination"):
        return False
    if won and r["result"] == "defuse" and defuse is not None and explode is None:
        return True
    return None


def _within(parent: bool | None, actual: object, expected: object) -> bool | None:
    if parent is not True or actual is None:
        return parent if parent is not True else None
    return actual == expected


def _role(r: dict, team: str | None) -> str | None:
    attacker, winner = r.get("attacker_team"), r.get("winning_team")
    if team not in TEAMS or attacker not in TEAMS:
        return None
    if (
        winner in TEAMS
        and r.get("winning_role") is not None
        and r["winning_role"] != ("attacker" if winner == attacker else "defender")
    ):
        return None
    return "attack" if attacker == team else "defense"


class _Metrics:
    """Each team pools KAST over its player-rounds, and ADR over team-rounds."""

    def __init__(self):
        self.kast, self.damage, self.hits, self.fatal, self.multi, self.clutch = (_Sample() for _ in range(6))
        self.parts = _samples("KAST")
        self.buckets = dict.fromkeys(BUCKETS, 0)
        self.duels = _samples(("all", *ROLES))
        self.fd: Counter = Counter()
        self.sizes = _samples(f"1v{n}" for n in range(1, 6))
        self.attempts: Counter = Counter()
        self.buys = _samples(TIERS)
        self.sides = _samples(ROLES)
        self.sites = {site: _samples((*ROLES, "post_plant", "retake")) for site in SITES}

    def participation(self, ev: Evidence, player: int, applies: bool | None) -> None:
        flags = ev.kast(player)
        assist = applies is None and player in ev.assists
        for name, flag in flags.items():
            self.parts[name].add(flag, True if assist and name == "A" else applies)
        combined = True if any(flags.values()) else None if None in flags.values() else False
        self.kast.add(combined, True if assist else applies)
        kills = ev.kills[player]
        self.multi.add(kills >= 2 if ev.complete else None, applies)
        if applies and ev.complete and kills >= 2:
            self.buckets[BUCKETS[min(kills, 5) - 2]] += 1

    def outcome(
        self,
        r: dict,
        ev: Evidence,
        members: set,
        team: str | None,
        applies: bool | None,
        tier: str | None,
        planted: str | bool | None,
    ) -> None:
        role = _role(r, team)
        winner = r.get("winning_team")
        win = team == winner if team in TEAMS and winner in TEAMS else None
        for side, sample in self.sides.items():
            sample.add(win, _within(applies, role, side))
        for buy, sample in self.buys.items():
            # A full snapshot proves buy participation even outside the death ledger.
            sample.add(win, _within(True if tier else applies, tier, buy))
        for site, samples in self.sites.items():
            here = _within(applies, planted, site)
            for side in ROLES:
                include = _within(here, role, side)
                samples[side].add(win, include)
                if side == "attack":
                    samples["post_plant"].add(win, include)
                else:
                    samples["retake"].add(_retake(r, win) if include else None, include)
        total = sum(ev.damage[p] for p in members) if members and ev.damage is not None else None
        self.damage.add(total, applies)
        if applies:
            for member in members:
                for sample, regions in ((self.hits, ev.regions), (self.fatal, ev.fatal_regions)):
                    for region in regions.get(member, ()):
                        sample.add(region == 1 if unsigned(region, 2) else None)
        first, victim = ev.opening or (None, None)
        for category, sample in self.duels.items():
            scope = applies if category == "all" else _within(applies, role, category)
            sample.add(first in members if ev.opening_known else None, scope)
            if scope and ev.opening_known and victim in members:
                self.fd[category] += 1
        size = None if ev.clutches is None else next((ev.clutches[p] for p in members if p in ev.clutches), 0)
        self.clutch.add(None if size is None else bool(size), applies)
        if size and applies:
            self.attempts[f"1v{size}"] += 1
        for index, sample in enumerate(self.sizes.values(), 1):
            sample.add(win, _within(applies, size, index))

    def output(self) -> dict:
        opening = {}
        for key, sample in self.duels.items():
            fk, fd = int(sample.observed), self.fd[key]
            opening[key] = dict(sample.counts(), fk=fk, fd=fd, fk_pct=percent(fk, fk + fd))
        clutches: dict = dict(self.clutch.counts())
        for key, sample in self.sizes.items():
            clutches[key] = dict(sample.rate(), attempts=self.attempts[key], wins=sample.observed)
        damage = self.damage
        return {
            "kast": dict(self.kast.rate(), breakdown=_rates(self.parts)),
            "adr": dict(
                damage.counts(),
                value=round(damage.observed / damage.eligible, 2) if damage.eligible else None,
            ),
            "hs": dict(self.hits.rate(), unknown_rounds=damage.unknown),
            "fatal_hs": self.fatal.rate(),
            "opening": opening,
            "multi_kills": dict(self.multi.counts(), **self.buckets),
            "clutches": clutches,
            "economy": _rates(self.buys),
            "sides": _rates(self.sides),
            "sites": {site: _rates(samples) for site, samples in self.sites.items()},
        }


def _confirmed(r: dict, report: bool) -> bool | None:
    if r.get("score_award") is True or r.get("result") == "surrendered":
        return False
    if not unsigned(r.get("round_number")) or r.get("result") not in PLAYED:
        return None
    if report:
        return True if r.get("has_played_result") is True else None
    start, native = r.get("start_ms"), r.get("native_start_ms")
    if unsigned(start) and unsigned(native) and start - native in (0, 1) and r.get("winning_team") in TEAMS:
        return True
    return None


def _summarize(
    roster: dict, rounds: list[dict], read: Callable[[dict], Evidence], awards: int, *, report: bool
) -> TacticalMatch:
    players = {p: _Metrics() for p in roster}
    teams = {name: _Metrics() for name in TEAMS}
    counts = _Sample(excluded=awards)
    seen = set()
    for r in rounds:
        n = number(r.get("round_number"))
        if n is not None:
            require(n not in seen, "duplicate round")
            seen.add(n)
        confirmed = _confirmed(r, report)
        counts.add(True, confirmed)
        ev = read(r) if confirmed else Evidence({})
        site = _site(r) if confirmed else None
        tiers = {team: _tier(r, ev, team) for team in TEAMS}
        for player, stats in players.items():
            assigned = ev.teams.get(player)
            active = confirmed if player in ev.active or confirmed is not True else None
            stats.participation(ev, player, active)
            stats.outcome(r, ev, {player}, assigned, active, tiers.get(assigned) if assigned else None, site)
            team = assigned if assigned in TEAMS else roster[player]
            if team in TEAMS:
                teams[team].participation(ev, player, active)
        for team, stats in teams.items():
            members = {p for p in roster if ev.teams.get(p) == team}
            stats.outcome(r, ev, members, team, confirmed, tiers[team], site)
    names = {team: f"T{i}" for i, team in enumerate(TEAMS, 1)}
    return {
        "source": "match_report" if report else "gameplay",
        "rounds": counts.counts(),
        "players": [
            cast(Participant, dict(id=anonymous_slot(i), team=names.get(roster[p]), **stats.output()))
            for i, (p, stats) in enumerate(players.items(), 1)
        ],
        "teams": [cast(Participant, dict(id=names[key], **stats.output())) for key, stats in teams.items()],
    }


def gameplay(doc: dict) -> TacticalMatch:
    version(doc)
    roster = {}
    for key, row in indexed(doc["players"], "actor_net_guid").items():
        team = row.get("team")
        if "blue_reports" in row or "red_reports" in row:
            blue, red = row.get("blue_reports"), row.get("red_reports")
            require(unsigned(blue) and unsigned(red))
            require(team == ("Blue" if blue and not red else "Red" if red and not blue else None))
        roster[key] = team
    coverage, counts = doc.get("coverage", {}), doc.get("counts", {})
    deaths = defaultdict(list)
    ordinals = set()
    for index, death in enumerate(rows(doc.get("deaths", []))):
        ordinal = death["event_row_ordinal"]
        require(unsigned(ordinal) and ordinal not in ordinals)
        ordinals.add(ordinal)
        deaths[number(death["round_number"])].append((index, death))
    observations = rows(doc.get("kill_data", []))
    clocks = ("partial_rows", "decode_errors", "unknown_events")
    # A JSON boolean compares equal to 0 or 1 in Python. Counters must
    # supply actual integer evidence before any negative fact is inferred.
    clean = all(unsigned(coverage.get(key)) and coverage[key] == 0 for key in clocks)
    usable = (
        coverage.get("block_verdict") == "passed"
        and coverage.get("kill_data_supported") is True
        and coverage.get("team_reports_supported") is True
        and clean
        and "deaths" in doc
        and "kill_data" in doc
        and not deaths[None]
        and number(counts.get("deaths", len(ordinals))) == len(ordinals)
    )
    rounds, awards = rows(doc["rounds"]), rows(doc.get("awarded", []))
    for field, items in (("players", roster), ("played", rounds), ("awarded", awards)):
        require(number(counts.get(field, len(items))) == len(items))
    if (
        number(counts.get("unplaced_spike_events"))
        or number(counts.get("repeated_spike_values"))
        or any(number(coverage.get(k)) for k in clocks)
    ):
        rounds = [dict(r, objective_loss=True) for r in rounds]

    def read(r: dict) -> Evidence:
        return gameplay_round(r, roster, deaths[r["round_number"]], observations, usable)

    return _summarize(roster, rounds, read, len(awards), report=False)


def report_metrics(doc: dict) -> TacticalMatch:
    players = indexed(doc["players"], "player_state_net_guid")
    roster = {p: row.get("team") for p, row in players.items()}
    contacts: defaultdict[int | None, list[dict]] = defaultdict(list)
    trades: defaultdict[int | None, list[dict]] = defaultdict(list)
    records = rows(doc.get("contacts", []))
    require(all(unsigned(h["damage_row_ordinal"], (1 << 64) - 1) for h in records))
    require(len({h["damage_row_ordinal"] for h in records}) == len(records))
    for values, groups in ((records, contacts), (rows(doc.get("trades", [])), trades)):
        for row in values:
            groups[number(row["round_number"])].append(row)
    awards = doc["awarded_unplayed"]
    require(unsigned(awards))

    def read(r: dict) -> Evidence:
        if "contacts" not in doc:
            return Evidence(roster)
        n = r["round_number"]
        return report_round(r, players, contacts[n], trades[n])

    return _summarize(roster, rows(doc["rounds"]), read, awards, report=True)


def _match(source: Source) -> TacticalMatch:
    match = load_match(source, purpose="tactical")
    return report_metrics(match.document) if match.report else gameplay(match.document)


@overload
def tactical_metrics(source: Source) -> TacticalMatch: ...


@overload
def tactical_metrics(source: list[Source] | tuple[Source, ...]) -> TacticalReport: ...


@overload
def tactical_metrics(source: Iterable[Source]) -> TacticalMatch | TacticalReport: ...


@service
def tactical_metrics(source: Source | Iterable[Source]) -> TacticalMatch | TacticalReport:
    """A batch has one independently labeled projection per input, in source order."""
    if isinstance(source, (str, os.PathLike, Match, dict)):
        return _match(source)
    return document([_match(item) for item in sources(source)])


def document(matches: list[TacticalMatch]) -> TacticalReport:
    return {
        "schema": "vrfkit.tactical_metrics",
        "schema_version": 1,
        "definitions": list(DEFINITIONS),
        "matches": matches,
    }


def markdown(doc: TacticalReport) -> str:
    def value(n, unit=""):
        return "?" if n is None else f"{n:g}{unit}"

    def rate(s):
        return (
            f"{value(s['pct'], '%')} ({s['observed']}/{s['eligible']}, {s['unknown']}?, {s['excluded']} out)"
        )

    lines = [
        "# Tactical metrics",
        "",
        "vrfkit.tactical_metrics v1",
        "",
        *["- " + d for d in DEFINITIONS],
        "",
        "Rates show observed/eligible followed by unknown and excluded counts.",
        "",
    ]
    for index, match in enumerate(doc["matches"], 1):
        count = match["rounds"]
        lines += [
            f"## Match {index} ({match['source']})",
            "",
            f"{count['eligible']} confirmed rounds, {count['unknown']} unknown, {count['excluded']} excluded.",
            "",
            "| Label | Team | KAST | ADR | HS | FK | FD | FK% | Clutches |",
            "|---|---|---:|---:|---:|---:|---:|---:|---:|",
        ]
        groups = [*match["teams"], *match["players"]]
        for group in groups:
            opening, clutch = group["opening"]["all"], group["clutches"]
            cells = (
                group["id"],
                group.get("team") or "-",
                value(group["kast"]["pct"], "%"),
                value(group["adr"]["value"]),
                value(group["hs"]["pct"], "%"),
                opening["fk"],
                opening["fd"],
                value(opening["fk_pct"], "%"),
                clutch["observed"] if clutch["eligible"] else "?",
            )
            lines.append("| " + " | ".join(map(str, cells)) + " |")
        lines.append("")
        for group in groups:
            kast, adr, multi = group["kast"], group["adr"], group["multi_kills"]
            lines += [
                f"### {group['id']} {group.get('team') or ''}".rstrip(),
                "",
                f"- KAST {rate(kast)}",
                "- " + ", ".join(f"{k} {rate(v)}" for k, v in kast["breakdown"].items()),
                f"- ADR {value(adr['value'])} over {adr['eligible']} rounds, {adr['unknown']} unknown",
                f"- HS {rate(group['hs'])}, fatal HS {rate(group['fatal_hs'])}",
                "- "
                + ", ".join(f"{key} {multi[key]}" for key in BUCKETS)
                + f" over {multi['eligible']} player-rounds, {multi['unknown']} unknown",
            ]
            for label, item in group["opening"].items():
                lines.append(
                    f"- Opening {label} FK {item['fk']}, FD {item['fd']}, FK% {value(item['fk_pct'], '%')} "
                    f"over {item['eligible']} rounds, {item['unknown']} unknown"
                )
            clutches = {
                k: v for k, v in group["clutches"].items() if k.startswith("1v") and isinstance(v, dict)
            }
            for label, items in (
                ("Clutch", clutches),
                ("Buy", group["economy"]),
                ("Side", group["sides"]),
                *group["sites"].items(),
            ):
                lines.append(f"- {label} " + " / ".join(f"{k} {rate(v)}" for k, v in items.items()))
            lines.append("")
    return "\n".join(lines)
