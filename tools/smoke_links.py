"""Pair the two targeting components before asking about a cast or a projectile."""
from __future__ import annotations

from collections import Counter, defaultdict

from ability_resources import AMOUNT, TARGETING
from reload_evidence import _prior
from resource_history import ORDER, TIME, precedes
from smoke_fields import CLOCK, CURRENT, EQUIP, PAWNS, POSE, RELEASE, STATE_MACHINE, TOGGLE, WAIT
from smoke_geometry import height
from wire_bits import WireError

SHIFT = 2000
CAST_LAG = 750
SPEND_LAG = 80
SLOT = 5
AGAIN = "Reactivate_ReactivateTimeState"


def _ordered(seq, row):
    if seq and not precedes(seq[-1], row):
        raise WireError("smoke_order")
    seq.append(row)


def _one(seq):
    return seq[0] if len(seq) == 1 else None


def _ordinal(row):
    return row and ORDER(row)


class Machines:
    """A clock may arrive alone. A state must have its own following clock.

    The toggle and release clocks are independent writes. Keep both and
    the original item owner, even when another reference arrives later.
    """

    def __init__(self, actors, observations, owners, resources):
        self.owners = defaultdict(list)
        self.amounts = defaultdict(list)
        self.charges = defaultdict(list)
        self.poses = defaultdict(list)
        self.states = []
        self.releases = []
        self.reactivations = defaultdict(list)
        for row in owners:
            _ordered(self.owners[row["actor_net_guid"]], row)
        for row in resources:
            a = row["actor_net_guid"]
            if row["field_name"] == AMOUNT:
                _ordered(self.amounts[a], row)
            if row["field_name"] == TARGETING:
                _ordered(self.charges[a], row)
        current, clocks = [], defaultdict(list)
        for row in observations:
            a = row["actor_net_guid"]
            if row["field_name"] == POSE:
                _ordered(self.poses[a], row)
            elif row["field_name"] == CURRENT:
                _ordered(current, row)
            elif row["field_name"] == CLOCK:
                clocks[a, row["object_net_guid"], row["packet_id"]].append(row)
        self._states(actors, current, clocks)

    def _states(self, actors, current, clocks):
        toggles = defaultdict(list)
        counts = Counter((v["actor_net_guid"], v["object_net_guid"], v["packet_id"]) for v in current)
        active = {}
        for row in current:
            a, item, obj, p = (row[k] for k in ("actor_net_guid", "class_path", "object_net_guid", "packet_id"))
            c = _one(clocks[a, obj, p])
            valid = (c and counts[a, obj, p] == 1 and c["status"] == row["status"] == "decoded" and TIME(c) == TIME(row)
                     and 1 <= ORDER(c) - ORDER(row) <= 2)
            owner = _prior(self.owners[a], row)
            who = owner and owner["value"]
            body = actors.at(who, row) if who else None
            who = who if body and body["class_path"] == PAWNS.get(item) else None
            state = dict(physical_row_ordinal=ORDER(row), time_ms=TIME(row), packet_id=p, actor_net_guid=a,
                         object_net_guid=obj, class_path=item, state=row["state_path"], component=row["component_path"],
                         owner_row_ordinal=_ordinal(owner), character_net_guid=who, clock_row_ordinal=_ordinal(c),
                         seconds=c["value"] if valid else None, status="decoded" if valid else "smoke_state_clock")
            self.states.append(state)
            if state["component"] == TOGGLE:
                toggles[a, p].append(state)
                continue
            if state["component"] != STATE_MACHINE:
                raise WireError("smoke_component")
            if not valid or state["state"] in (None, "InactiveState", "UnequipState"):
                active.pop(a, None)
            elif state["state"] == EQUIP:
                active[a] = state
            if state["state"] == AGAIN:
                self.reactivations[a].append(state)
            if state["state"] == RELEASE:
                self.releases.append((state, active.pop(a, None)))
        self.releases = [self._release(row, equip, toggles[row["actor_net_guid"], row["packet_id"]])
                         for row, equip in self.releases]

    def _release(self, row, equip, toggles):
        a, who, t, i = row["actor_net_guid"], row["character_net_guid"], TIME(row), ORDER(row)
        toggle = _one(toggles)
        paired = bool(toggle and who and toggle["character_net_guid"] == who and toggle["state"] == WAIT
                      and toggle["seconds"] is not None and toggle["seconds"] == row["seconds"]
                      and TIME(toggle) == t and row["clock_row_ordinal"] < ORDER(toggle)
                      and toggle["object_net_guid"] != row["object_net_guid"])
        if equip and (not who or equip["character_net_guid"] != who
                      or equip["object_net_guid"] != row["object_net_guid"]
                      or equip["owner_row_ordinal"] != row["owner_row_ordinal"]):
            equip = None
        # A later gain in this window must not hide or create a spend.
        amounts, spend = [], None
        for write in self.amounts[a]:
            if ORDER(write) <= i:
                continue
            if not precedes(row, write) or TIME(write) - t > SPEND_LAG:
                break
            if not amounts and write["difference"] == -1:
                spend = write
            amounts.append(ORDER(write))
        charge = _prior(self.charges[a], row)
        if not equip or charge and not precedes(equip, charge):
            charge = None
        return dict(row, equip_row_ordinal=_ordinal(equip), toggle_row_ordinal=_ordinal(toggle),
                    toggle_clock_row_ordinal=toggle and toggle["clock_row_ordinal"], paired=paired,
                    amount_rows=amounts, spend_row_ordinal=_ordinal(spend),
                    spend_lag_ms=TIME(spend)-t if spend else None, charge_row_ordinal=_ordinal(charge),
                    pose=height(self.poses[who], row) if who else None)


class CastLinks:
    """Many-to-many evidence stays visible in both directions."""

    def __init__(self, casts, placements, releases):
        self.casts = {}
        self.placements = defaultdict(list)
        by_body = defaultdict(list)
        for cast in casts:
            who = cast["source_character_net_guid"]
            if who and cast["actor_net_guid"] == who and cast["values"]["slot"] == SLOT:
                self.casts[cast["cast_index"]] = cast
                by_body[who].append(cast)
        for write in placements:
            n = write["cast_index"]
            if n in self.casts:
                self.placements[n].append(write)
        self.observed = defaultdict(list)
        self.candidates = {}
        for row in releases:
            def matches(shift):
                return [q["cast_index"] for q in by_body.get(row["character_net_guid"], ())
                        if 0 <= q["first_seen_ms"] - TIME(row) - shift <= CAST_LAG]

            at, later = matches(0), matches(SHIFT)
            self.candidates[ORDER(row)] = at, later
            for n in at:
                self.observed[n].append(ORDER(row))

    def compare(self, row):
        at, later = self.candidates[ORDER(row)]
        n = _one(at)
        unique = n is not None and len(self.observed[n]) == 1
        cast = self.casts[n] if unique else None
        return {"casts": at, "shifted_casts": later, "cast_index": n if unique else None,
                "cast_lag_ms": cast["first_seen_ms"] - TIME(row) if cast else None,
                "placement_parents": [q["parent_row_ordinal"] for q in self.placements[n]] if unique else []}
