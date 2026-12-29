"""Verify CombatReport.Rounds against every expanded child, including sparse writes.

A report contains another array of interactions, each with separate dealt
and received damage arrays. Both have regional subarrays. Output uses the
pre-13.10 handles for stable keys. The two new icon fields occupy unused
keys 36 and 71. Physical rows must still use the handles of their own build.
"""
from __future__ import annotations

from dataclasses import dataclass

from check_unique_ids import SHAPE
import continuous_values as payload
from export_scan import SAMPLED_12_10_TO_13_00
from extract_kill_observations import MEASURED_BUILDS
from force_damage import LATE
from inventory_slots import row_reference
from wire_bits import (GROUP_COORDINATES, InputError, WireError, check_typed_column, field_scope,
                       parse_array, same_array_source, valid_window)

GROUP = "/Game/GameModes/Bomb/Bomb_CombatReportComponent.Bomb_CombatReportComponent_C"
COORDS = GROUP_COORDINATES
OWNER = "/Script/ShooterGame.OwnerExclusivePlayerInfo"
PARENT = ("Rounds", 3363157907)
ROUND_ONLY = set(SAMPLED_12_10_TO_13_00)
ICONS = (36, 71)
NAMES = {
    2: PARENT, 3: ("RoundNum", 1435409732), 4: ("Reports", 385022507),
    5: ("RoundNumber", 3499351576), 10: ("Interactions", 1722537436),
    11: ("ParticipantSubject", 1665285997), 12: ("ParticipantTeamName", 857091899),
    13: ("ParticipantCharacterIcon", 1669262336),
    18: ("DamageDealt", 2327969556), 19: ("HitsDealt", 2726147293),
    20: ("DamageRecieved", 2069695773), 21: ("HitsRecieved", 1977845933),
    22: ("bDidKill", 3834132861), 23: ("AssistType", 1378464178),
    24: ("ParticipantsKillerState", 880819593), 25: ("bWasKiller", 1117738893),
    26: ("DealtIteractions", 2666639944), 35: ("DamageType", 459199495), 36: ("DamageIcon", 308118975),
    44: ("RegionalDamageInteractions", 1079137736), 45: ("Region", 2237993796), 46: ("Hits", 1675422667),
    47: ("Damage", 1930059113), 48: ("bIsWallPen", 3314226482), 49: ("bIsKill", 3701701484),
    50: ("DestroyedArmor", 2209813720), 61: ("ReceivedInteractions", 3232674248),
    70: ("DamageType", 3071313207), 71: ("DamageIcon", 2689883735),
    79: ("RegionalDamageInteractions", 2511148387), 80: ("Region", 6302035), 81: ("Hits", 2860344137),
    82: ("Damage", 4020777914), 83: ("bIsWallPen", 1829184726), 84: ("bIsKill", 1073812927),
    85: ("DestroyedArmor", 3269787121), 96: ("CombatReportIndex", 3279812356),
    98: ("ResurrectorPlayerState", 1749337708), 103: ("bDied", 1604446825),
    104: ("DeathLocation", 666426194),
}
CLOCKS = {
    6: (2805709627, 1166465800, 422039311, 115065496),
    14: (1860366709, 3074845049, 151179962, 4074180758),
    27: (3330809359, 418638227, 3300153431, 3500230988),
    31: (3358379472, 946882298, 325365816, 4144175145),
    62: (2182977190, 2500458381, 2160474288, 1930347418),
    66: (3429306343, 4253436331, 1136738133, 2063140407),
    99: (3988919085, 3273043072, 3793339844, 2349523235),
    105: (3421754260, 186512991, 2047631350, 1731223731),
}
for _start, _crcs in CLOCKS.items():
    NAMES.update(enumerate(zip(("HUDConfig", "StateRemainingTime", "GameTime", "GamePhase"), _crcs), _start))

# The wire has a single handle space, but a member also has a required parent.
CHILDREN = {
    2: {3, 4}, 4: {*range(5, 11), *range(98, 109)}, 10: {*range(11, 27), 61, 96},
    26: {*range(27, 37), 44}, 61: {*range(62, 72), 79},
    44: set(range(45, 51)), 79: set(range(80, 86)),
}
FLOATS = {"StateRemainingTime", "GameTime", "Damage", "DamageDealt", "DamageRecieved"}
INTS = {"RoundNum", "RoundNumber", "CombatReportIndex", "Hits", "HitsDealt", "HitsRecieved"}


@dataclass(frozen=True)
class Write:
    ordinal: int
    value: object


@dataclass(frozen=True)
class Patch:
    size: int
    items: dict[int, dict[int, Patch | Write]]


def _round_start(tree, *, snapshot=False):
    # Main appends one initial report. Each checkpoint stores the complete
    # prefix of those initial reports. Neither proves an interaction layout.
    if snapshot:
        return (0 < tree.size == len(tree.items)
                and all(i == j and _initial(i, entry)
                        for i, (j, entry) in enumerate(tree.items.items())))
    index = tree.size - 1
    return tree.items.keys() == {index} and _initial(index, tree.items[index])


def _initial(index, entry):
    if entry.keys() != {3, 4} or entry[3].value != index:
        return False
    reports = entry[4]
    if reports.size != 1 or reports.items.keys() != {0}:
        return False
    data = reports.items[0]
    return (data.keys() == {*range(5, 10), *range(98, 109)} and data[5].value == index
            and not data[98].value and not data[103].value)


def grouped(source, parent="Rounds"):
    """The exporter writes the parent immediately after its last child."""
    rows = []
    for i, row in source:
        if rows and i != rows[-1][0] + 1:
            yield rows
            rows = []
        rows.append((i, row))
        if row["field_name"] == parent:
            yield rows
            rows = []
    if rows:
        yield rows


def _subject(row):
    raw, subject = row.get("raw_bits"), row.get("value_str")
    if (row.get("bit_count") != 328 or not isinstance(raw, bytes) or len(raw) != 41
            or raw[:4] != b"%\0\0\0" or raw[-1] != 0
            or not SHAPE.fullmatch(raw[4:-1]) or raw[4:-1].decode("ascii") != subject):
        raise WireError("report_subject")
    return subject


def _typed(row, key):
    if key is not None and row[key] is None:
        raise WireError("report_columns")
    check_typed_column(row, key, "report_columns")


def array_children(rows, reason, *, scope=None):
    """Check scope, physical indices and keys before resolving a report or cast owner."""
    last, parent = rows[-1]
    if not field_scope(parent, scope):
        raise WireError(reason)
    for offset, (i, row) in enumerate(reversed(rows)):
        if i != last - offset or not same_array_source(row, parent):
            raise WireError(reason)
    _typed(parent, None)
    return iter(rows[:-1])


def physical_child(rows, path, handle, bits, raw, kind):
    pair = next(rows, None)
    if pair is None:
        raise WireError(f"{kind}_missing_child")
    _, row = pair
    if (row["field_name"] != path or row["handle"] != handle or row["compatible_checksum"] is not None
            or not valid_window(row.get("raw_bits"), row["bit_count"], bits) or row["raw_bits"] != raw):
        raise WireError(f"{kind}_child")
    return pair


def _value(name, row, ordinal, resolve):
    if name in FLOATS:
        _typed(row, "value_f64")
        return payload.scalar(row, "<f", "value_f64")
    if name in INTS:
        _typed(row, "value_i64")
        return payload.scalar(row, "<i", "value_i64")
    if name.startswith("b"):
        _typed(row, "value_bool")
        return bool(payload.small(row, 1, "value_bool"))
    if name in ("GamePhase", "Region", "AssistType"):
        _typed(row, "value_i64")
        value = payload.small(row, 5 if name == "AssistType" else 8, "value_i64")
        if name == "AssistType" and value > 15:
            raise WireError("report_assist_type")
        return value
    if name == "ParticipantSubject":
        _typed(row, "value_str")
        # The account string never enters the returned tree.
        return resolve(_subject(row), row, ordinal)
    if name == "ParticipantTeamName":
        _typed(row, "value_str")
        return payload.name(row)
    if name == "DeathLocation":
        _typed(row, "value_str")
        return payload.transform(row)
    _typed(row, "value_i64")
    return row_reference(row)


class Decoder:
    def __init__(self, build, declared, actors, resolve):
        self.build, self.actors, self.resolve = build, actors, resolve
        self.late = build.removeprefix("++Ares-Core+release-") in LATE
        fields = declared.get(GROUP, {})
        self.slots = {}
        for key, expected in NAMES.items():
            if key in ICONS and not self.late:
                continue
            actual = key + (int(key > 36) + int(key > 71) if self.late else 0)
            if fields.get(actual) == expected:
                self.slots[actual] = key

    def _name(self, key):
        if key == 26:
            return "DealtInteractions"  # exporter spelling differs from the declaration
        if key in (44, 79) and not self.late:
            return "Regions"
        return NAMES[key][0]

    def _array(self, parent, prefix, raw, width, rows):
        try:
            size, count, parts = parse_array(raw, width, canonical=True)
        except InputError as exc:
            raise WireError("report_array") from exc
        items = {}
        for index, h, bits, data in parts:
            key = self.slots.get(h)
            if key not in CHILDREN[parent]:
                raise WireError("report_slot")
            name = self._name(key)
            path = f"{prefix}[{index}].{name}"
            if key in CHILDREN:
                value = self._array(key, path, data, bits, rows)
            else:
                i, row = physical_child(rows, path, h, bits, data, "report")
                value = Write(i, _value(name, row, i, self.resolve))
            items.setdefault(index, {})[key] = value
        if len(items) != count:
            raise WireError("report_empty_update")
        return Patch(size, items)

    def decode(self, rows, *, scope=None):
        if not rows or (self.build not in MEASURED_BUILDS and self.build not in ROUND_ONLY):
            raise WireError("report_scope")
        _, parent = rows[-1]
        if (parent["group_path"] != GROUP or parent["handle"] != 2 or 2 not in self.slots
                or (parent["field_name"], parent["compatible_checksum"]) != PARENT):
            raise WireError("report_parent")
        children = array_children(rows, "report_coordinates", scope=scope)
        actor, obj = parent["actor_net_guid"], parent["object_net_guid"]
        who = self.actors.on_channel(parent)
        if not who or who["class_path"] != OWNER or actor & 1 or not obj or obj & 1 or obj == actor:
            raise WireError("report_source")
        tree = self._array(2, PARENT[0], parent["raw_bits"], parent["bit_count"], children)
        if next(children, None) is not None:
            raise WireError("report_extra_child")
        if self.build in ROUND_ONLY and not _round_start(tree, snapshot=scope is not None):
            raise WireError("report_round_only")
        return tree
