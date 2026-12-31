"""Reconstruct nested combat-report deltas, retaining physical witnesses at each depth."""
from __future__ import annotations

from dataclasses import dataclass
from typing import NamedTuple

from ..wire import (InputError, WireError, check_typed_column, field_scope, parse_array,
                    same_array_source, valid_window)
from .export_scan import SAMPLED_12_10_TO_13_00, SAMPLED_29, release_builds
from .field_projection import check_array
from .parameters import fname, ref, scalar, small, transform
from .roster import OWNER
from .subjects import account

GROUP = "/Game/GameModes/Bomb/Bomb_CombatReportComponent.Bomb_CombatReportComponent_C"
LATE = release_builds("13.10 13.11 china-13.11")
# Canonical slot numbers refer to the early layout. Newer builds add an icon on each side.
MEMBERS = {
    2: ("Rounds", 3363157907), 3: ("RoundNum", 1435409732), 4: ("Reports", 385022507),
    5: ("RoundNumber", 3499351576), 10: ("Interactions", 1722537436),
    11: ("ParticipantSubject", 1665285997), 12: ("ParticipantTeamName", 857091899),
    13: ("ParticipantCharacterIcon", 1669262336), 18: ("DamageDealt", 2327969556),
    19: ("HitsDealt", 2726147293), 20: ("DamageRecieved", 2069695773), 21: ("HitsRecieved", 1977845933),
    22: ("bDidKill", 3834132861), 23: ("AssistType", 1378464178), 24: ("ParticipantsKillerState", 880819593),
    25: ("bWasKiller", 1117738893), 26: ("DealtIteractions", 2666639944), 61: ("ReceivedInteractions", 3232674248),
    96: ("CombatReportIndex", 3279812356), 98: ("ResurrectorPlayerState", 1749337708),
    103: ("bDied", 1604446825), 104: ("DeathLocation", 666426194),
}
CLOCKS = {
    6: (2805709627, 1166465800, 422039311, 115065496), 14: (1860366709, 3074845049, 151179962, 4074180758),
    27: (3330809359, 418638227, 3300153431, 3500230988), 31: (3358379472, 946882298, 325365816, 4144175145),
    62: (2182977190, 2500458381, 2160474288, 1930347418), 66: (3429306343, 4253436331, 1136738133, 2063140407),
    99: (3988919085, 3273043072, 3793339844, 2349523235), 105: (3421754260, 186512991, 2047631350, 1731223731),
}
for _slot, _checks in CLOCKS.items():
    MEMBERS.update(enumerate(zip(("HUDConfig", "StateRemainingTime", "GameTime", "GamePhase"), _checks), _slot))
for _slot, _a, _b in (
    (35, 459199495, 3071313207), (36, 308118975, 2689883735), (44, 1079137736, 2511148387),
    (45, 2237993796, 6302035), (46, 1675422667, 2860344137), (47, 1930059113, 4020777914),
    (48, 3314226482, 1829184726), (49, 3701701484, 1073812927), (50, 2209813720, 3269787121),
):
    _name = {35: "DamageType", 36: "DamageIcon", 44: "RegionalDamageInteractions", 45: "Region",
             46: "Hits", 47: "Damage", 48: "bIsWallPen", 49: "bIsKill", 50: "DestroyedArmor"}[_slot]
    MEMBERS[_slot], MEMBERS[_slot + 35] = (_name, _a), (_name, _b)
PARENTS = {2: {3, 4}, 4: {*range(5, 11), *range(98, 109)}, 10: {*range(11, 27), 61, 96},
           26: {*range(27, 37), 44}, 61: {*range(62, 72), 79}, 44: range(45, 51), 79: range(80, 86)}
FLOATS = {"GameTime", "StateRemainingTime", "Damage", "DamageDealt", "DamageRecieved"}
INTS = {"Hits", "HitsDealt", "HitsRecieved", "RoundNum", "RoundNumber", "CombatReportIndex"}


class Write(NamedTuple):
    ordinal: int
    value: object


@dataclass(frozen=True, slots=True)
class Patch:
    size: int
    items: dict[int, dict[int, Write | Patch]]


def grouped(rows, parent="Rounds"):
    block = []
    for i, row in rows:
        if block and i != block[-1][0] + 1:
            yield block
            block = []
        block.append((i, row))
        if row["field_name"] == parent:
            yield block
            block = []
    if block:
        yield block


def projected(rows, reason, *, scope=None, declared=None, parent_column=None):
    end, parent = rows[-1]
    if (not field_scope(parent, scope)
            or any(i != end - offset or not same_array_source(r, parent)
                   for offset, (i, r) in enumerate(reversed(rows)))):
        raise WireError(reason)
    if declared is None:
        check_typed_column(parent, parent_column, "report_columns")
    else:
        check_array(parent, declared, "report_columns")
    return iter(rows[:-1])


def child(rows, name, leaf, kind):
    i, row = next(rows, (None, None))
    if row is None:
        raise WireError(f"{kind}_missing_child")
    if (row["field_name"] != name or row["handle"] != leaf.handle or row["compatible_checksum"] is not None
            or not valid_window(row["raw_bits"], row["bit_count"], leaf.width) or row["raw_bits"] != leaf.payload):
        raise WireError(f"{kind}_child")
    return i, row


def _leaf(row, i, label, resolve):
    if all(row[k] is None for k in ("value_str", "value_i64", "value_bool", "value_f64")):
        raise WireError("report_columns")
    if label in FLOATS or label in INTS:
        return scalar(row, "f" if label in FLOATS else "i")
    if label.startswith("b"):
        return small(row, 1, boolean=True)
    if label in ("Region", "GamePhase"):
        return small(row, 8)
    if label == "AssistType":
        code = small(row, 5)
        if code > 15:
            raise WireError("report_assist_type")
        return code
    if label == "ParticipantSubject":
        return resolve(account(row), row, i)
    if label == "ParticipantTeamName":
        return fname(row)
    if label == "DeathLocation":
        return transform(row)
    return ref(row)


def _initial(tree, scope):
    keys = list(range(tree.size)) if scope is not None else [tree.size - 1]
    if not tree.size or list(tree.items) != keys:
        return False
    for index, item in tree.items.items():
        if item.keys() != {3, 4} or item[3].value != index or item[4].size != 1 or item[4].items.keys() != {0}:
            return False
        data = item[4].items[0]
        if (data.keys() != {*range(5, 10), *range(98, 109)}
                or data[5].value != index or data[98].value or data[103].value):
            return False
    return True


class Decoder:
    def __init__(self, build, declared, actors, resolve):
        self.build, self.actors, self.resolve = build, actors, resolve
        self.late = build in LATE
        self.handles = {}
        self.fields = declared.get(GROUP, {})
        for h, member in MEMBERS.items():
            if not self.late and h in (36, 71):
                continue
            index = h + ((h > 36) + (h > 71) if self.late else 0)
            if self.fields.get(index) == member:
                self.handles[index] = h

    def _walk(self, parent, prefix, data, size, rows):
        try:
            delta = parse_array(data, size, canonical=True)
        except InputError as exc:
            raise WireError("report_array") from exc
        items = {}
        for leaf in delta.leaves:
            h = self.handles.get(leaf.handle)
            if h not in PARENTS[parent]:
                raise WireError("report_slot")
            name = MEMBERS[h][0]
            if h == 26:
                name = "DealtInteractions"
            elif not self.late and h in (44, 79):
                name = "Regions"
            path = f"{prefix}[{leaf.index}].{name}"
            if h in PARENTS:
                result = self._walk(h, path, leaf.payload, leaf.width, rows)
            else:
                i, r = child(rows, path, leaf, "report")
                result = Write(i, _leaf(r, i, name, self.resolve))
            items.setdefault(leaf.index, {})[h] = result
        if len(items) != delta.elements:
            raise WireError("report_empty_update")
        return Patch(delta.capacity, items)

    def decode(self, run, *, scope=None):
        if not run or self.build not in SAMPLED_29:
            raise WireError("report_scope")
        parent = run[-1][1]
        if (parent["group_path"] != GROUP or parent["handle"] != 2 or 2 not in self.handles
                or (parent["field_name"], parent["compatible_checksum"]) != MEMBERS[2]):
            raise WireError("report_parent")
        rows = projected(run, "report_coordinates", scope=scope, declared=self.fields)
        actor, obj, opened = parent["actor_net_guid"], parent["object_net_guid"], self.actors.on_channel(parent)
        if not opened or opened["class_path"] != OWNER or actor & 1 or not obj or obj & 1 or obj == actor:
            raise WireError("report_source")
        tree = self._walk(2, "Rounds", parent["raw_bits"], parent["bit_count"], rows)
        if next(rows, None) is not None:
            raise WireError("report_extra_child")
        if self.build in SAMPLED_12_10_TO_13_00 and not _initial(tree, scope):
            raise WireError("report_round_only")
        return tree


def value(row, slot):
    return row[slot].value if slot in row else None


def ordinal(row, slot):
    return row[slot].ordinal if slot in row else None


def _key(row, slot):
    data = value(row, slot)
    return data["player_state_net_guid"] if data is not None and slot == 11 else data


class Revision(NamedTuple):
    before: dict
    after: dict
    writes: dict
    branches: dict


def apply(earlier, delta, identities=(11, 35, 70, 45, 80)):
    """A replaced participant, damage class or region starts without inherited counters."""
    state = {k: v for k, v in earlier.items() if k < delta.size}
    changes = {}
    for pos, writes in delta.items.items():
        old = state.get(pos, {})
        if any(h in writes and (_key(writes, h) is None or _key(old, h) != _key(writes, h)) for h in identities):
            old = {}
        fresh, branches = dict(old), {}
        for slot, part in writes.items():
            if isinstance(part, Patch):
                fresh[slot], branches[slot] = apply(old.get(slot, {}), part, identities)
            else:
                fresh[slot] = part
        state[pos] = fresh
        changes[pos] = Revision(old, fresh, writes, branches)
    return state, changes


def _counter(change, amount, hits, killed, binding=11):
    old, current, written, _ = change
    basis, count, damage = "unknown", None, None
    if hits not in written and amount not in written:
        basis = "flag_only"
    elif amount in old and hits in old:
        count = value(current, hits) - value(old, hits)
        damage = value(current, amount) - value(old, amount)
        basis = "decreased" if min(count, damage) < 0 else "prior"
    elif {amount, hits, binding} <= written.keys():
        count, damage, basis = value(written, hits), value(written, amount), "first"
    result = dict(basis=basis, hit_change=count, damage_change=damage, kill_after=value(current, killed),
                  kill_change=bool(value(written, killed) and not value(old, killed)), kill_row_ordinal=ordinal(current, killed))
    for prefix, source in (("", current), ("previous_", old)):
        for name, h in (("hits", hits), ("damage", amount)):
            result[prefix + name] = value(source, h)
            result[prefix + name + "_row_ordinal"] = ordinal(source, h)
    return result


def _regions(change):
    for direction, types, kind, buckets in (("dealt", 26, 35, 44), ("received", 61, 70, 79)):
        region, hits, amount, wall, lethal, armor = range(buckets + 1, buckets + 7)
        for n, damage in change.branches.get(types, {}).items():
            for m, part in damage.branches.get(buckets, {}).items():
                record = _counter(part, amount, hits, lethal, region)
                record.update(side=direction, damage_index=n, region_index=m, region=value(part.after, region),
                              region_row_ordinal=ordinal(part.after, region), wall_before=value(part.before, wall),
                              wall_after=value(part.after, wall), wall_row_ordinal=ordinal(part.after, wall))
                for label, item, h in (("damage_type", damage.after, kind), ("damage_icon", damage.after, kind + 1),
                                       ("destroyed_armor", part.after, armor)):
                    record[label + "_net_guid"] = value(item, h)
                    record[label + "_row_ordinal"] = ordinal(item, h)
                yield record


def _interaction(pos, change):
    writes, now = change.writes, change.after
    data = dict(interaction_index=pos, participant=value(now, 11), participant_row_ordinal=ordinal(now, 11),
                combat_report_index=value(now, 96), regions=list(_regions(change)), assist=None)
    if 23 in writes or 24 in writes:
        kind, who = ordinal(writes, 23), ordinal(writes, 24)
        data["assist"] = dict(type=value(writes, 23), killer_player_state_net_guid=value(writes, 24),
                              type_row_ordinal=kind, killer_row_ordinal=who,
                              adjacent_writes=kind is not None and kind + 1 == who)
    for side, slots in (("dealt", (18, 19, 22)), ("received", (20, 21, 25))):
        data[side] = _counter(change, *slots) if writes.keys() & set(slots) else None
    return data


class History:
    def __init__(self, *, check_round=False):
        self.states = {}
        self.identities = (3, 5, 11, 35, 70, 45, 80) if check_round else (11, 35, 70, 45, 80)

    def reject(self, row):
        self.states.pop((row["actor_net_guid"], row["object_net_guid"]), None)

    def observe(self, row, tree):
        key = row["actor_net_guid"], row["object_net_guid"]
        self.states[key], updates = apply(self.states.get(key, {}), tree, self.identities)
        for r, top in updates.items():
            for n, item in top.branches.get(4, {}).items():
                interactions = [_interaction(j, sub) for j, sub in item.branches.get(10, {}).items()]
                yield dict(round_index=r, round_num=value(top.after, 3), report_index=n, round_number=value(item.after, 5),
                           resurrector_player_state_net_guid=value(item.writes, 98), died=value(item.writes, 103),
                           death_location=value(item.writes, 104), interactions=interactions)
