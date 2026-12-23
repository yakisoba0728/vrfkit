"""Read the four arrays of a main-stream ability statistics update.

Match every physical child against the enclosing bits. EffectLocations has
a physical array row before its elements. Effects and AffectedTargetsArray
do not. Never retain the account, parent payload or a hash of either here.
The original export remains the lossless source, indexed by row ordinal.
"""
from __future__ import annotations

from dataclasses import dataclass

from combat_reports import COORDS, Write, _subject, _typed
import continuous_values as payload
from extract_ability_stats import ARRAY, GROUP
from inventory_slots import BUILDS, LEGACY, reference
from wire_bits import ExactBits, InputError, WireError, parse_array

COMPONENT = "Comp_AbilityStatisticsReplicator"
LOCATION = "EffectLocations_43_87E1E5154C2FB9C8A2D7FABF07AB5AF2"
DECLARED = {
    2: (ARRAY, 576266545),
    3: ("Player_11_0963330440D68BDF1A8E34B035420342", 1654862958),
    4: ("Slot_12_22D571914FAFD5F0EBD400B7E2F28B36", 4228208913),
    5: ("Round_22_905E6CC0448D2C6270A94C9690101E49", 2136933654),
    6: ("RoundPhase_25_84478C0047988409FEEC9E95C15DFB02", 2267879547),
    7: ("CastTime_4_5AE288704801A9B74D6D159DFC2BD147", 3411988874),
    8: ("CastLocation_21_61F4B6BC47A10FE8CD34D29141FC9B88", 2086392256),
    9: (LOCATION, 4177120669), 10: (LOCATION, 157437919),
    12: ("DestroyedCount_36_5936AB33418F8A2AB3A52DBF4492CF7F", 3570241064),
    13: ("Effects_16_261D1D464B8B155AEE02A58E843AACB8", 4212215710),
    14: ("Statistic_2_0868666A4F6501815AB301BB615B2B5C", 1046360960),
    15: ("LocalizedStat_14_C3A26F5E46CDAD94571AE6B0EDEA058B", 1501442154),
    16: ("Value_7_E46F38AE4D245059AF7BB09E301C3C65", 1381242086),
    17: ("Time_8_6CD58DD7441CBD0407DD1F89FDD05167", 3277153980),
    18: ("AffectedTargetsArray_29_CA57B47B4F4CB9D69F7E61865EB48BD4", 1657992962),
    19: ("AffectedPlayer_2_BAF988E34EAAE6B7A1D4758455186559", 1155505403),
    20: ("Value_5_203891704B7EF064EDB5528BFECC4807", 1449763166),
}
CHILDREN = {2: {3, 4, 5, 6, 7, 8, 9, 12, 13}, 9: {10}, 13: {14, 15, 16, 17, 18}, 18: {19, 20}}
NESTED = {13: "Effects", 18: "AffectedTargetsArray"}
TABLES = {
    "/Game/UI/InGame/CombatReport/AbilityEffects_Strings.AbilityEffects_Strings",
    "/Game/Characters/Global/StringTables/Characters_Global_Strings.Characters_Global_Strings",
    "/Game/UI/Screens/OutOfGame/MainMenu/MatchDetails/UI_Match_Strings.UI_Match_Strings",
}


@dataclass(frozen=True)
class Array:
    size: int
    items: dict[int, dict[int, Array | Write]]
    ordinal: int | None
    extra_zero: bool


def _layout(build, fields):
    expected = DECLARED.copy()
    if build in LEGACY and build != "++Ares-Core+release-12.03":
        expected[14] = expected[14][0], 2902927578
    if build == "++Ares-Core+release-13.01" and len(fields) in (10, 15):
        end = 12 if len(fields) == 10 else 17
        expected = {k: pair for k, pair in expected.items() if k <= end}
    return build in BUILDS and fields == expected


def _string(bits):
    size = bits.i32()
    if not 2 <= size <= 256:
        raise WireError("cast_string_size")
    data = bits.take_bytes(size * 8)
    if data[-1] or not data.isascii() or b"\0" in data[:-1]:
        raise WireError("cast_string")
    return data[:-1].decode("ascii")


def _localized(row):
    bits = ExactBits(row["raw_bits"], row["bit_count"])
    if bits.i32() != 0 or bits.read(8) != 11 or bits.read(1):
        raise WireError("cast_text_header")
    table = _string(bits)
    if table not in TABLES or bits.i32() != 0:
        raise WireError("cast_text_table")
    key = _string(bits)
    bits.finish()
    if key != row["value_str"]:
        raise WireError("cast_text_disagreement")
    return table, key


def _value(h, row, i, resolve):
    if h in (3, 8, 10, 15):
        _typed(row, "value_str")
        if h == 3:
            return resolve(_subject(row), row, i)
        if h == 15:
            return _localized(row)
        return payload.transform(row)
    if h in (7, 16, 17, 20):
        _typed(row, "value_f64")
        return payload.scalar(row, "<f", "value_f64")
    _typed(row, "value_i64")
    if h in (4, 6, 14):
        return payload.small(row, 7 if h == 14 else 8, "value_i64")
    if h == 19:
        return reference(row["raw_bits"], row["bit_count"], row["value_i64"])
    return payload.scalar(row, "<i", "value_i64")


def _physical(rows, path, h, bits, raw):
    pair = next(rows, None)
    if pair is None:
        raise WireError("cast_missing_child")
    _, row = pair
    if (row["field_name"] != path or row["handle"] != h or row["compatible_checksum"] is not None
            or row["bit_count"] != bits or row["raw_bits"] != raw):
        raise WireError("cast_child")
    return pair


class Decoder:
    def __init__(self, roster):
        self.roster = roster
        self.fields = roster.declared.get(GROUP, {})
        self.valid = _layout(roster.build, self.fields)

    def _array(self, parent, prefix, raw, width, rows, ordinal=None):
        # Only these two branches showed a second 0 after the terminator.
        # Canonical parsing below also requires a single-byte capacity.
        extra = parent in (9, 18) and width == 24 and len(raw) == 3 and raw[1:] == b"\0\0"
        if extra:
            raw, width = raw[:2], 16
        try:
            size, count, leaves = parse_array(raw, width, CHILDREN[parent], canonical=True)
        except InputError as exc:
            raise WireError("cast_array") from exc
        items = {}
        last = (-1, -1)
        for index, h, bits, data in leaves:
            if h not in self.fields or (index, h) <= last:
                raise WireError("cast_member")
            last = index, h
            path = f"{prefix}[{index}]"
            if h in NESTED:
                value = self._array(h, path + "." + NESTED[h], data, bits, rows)
            else:
                if h != 10:
                    path += "." + self.fields[h][0]
                i, row = _physical(rows, path, h, bits, data)
                if h == 9:
                    _typed(row, None)
                    value = self._array(h, path, data, bits, rows, i)
                else:
                    value = Write(i, _value(h, row, i, self.roster.resolve))
            items.setdefault(index, {})[h] = value
        if len(items) != count:
            raise WireError("cast_empty_element")
        return Array(size, items, ordinal, extra)

    def decode(self, rows):
        if not self.valid or not rows:
            raise WireError("cast_layout")
        last, parent = rows[-1]
        if (parent["group_path"] != GROUP or parent["handle"] != 2
                or (parent["field_name"], parent["compatible_checksum"]) != DECLARED[2]):
            raise WireError("cast_parent")
        actor, obj = parent["actor_net_guid"], parent["object_net_guid"]
        who = self.roster.actors.at(actor, parent)
        if (not who or actor & 1 or not who["class_path"].endswith("_PC_C")
                or who["channel_index"] != parent["channel_index"] or not obj or obj & 1
                or obj == actor or self.roster.registry.get(obj) != (COMPONENT, actor)):
            raise WireError("cast_component")
        _typed(parent, None)
        for offset, (i, row) in enumerate(reversed(rows)):
            if last - offset != i or any(row[k] != parent[k] for k in COORDS):
                raise WireError("cast_position")
        children = iter(rows[:-1])
        tree = self._array(2, ARRAY, parent["raw_bits"], parent["bit_count"], children, last)
        if next(children, None) is not None:
            raise WireError("cast_extra_child")
        return tree
