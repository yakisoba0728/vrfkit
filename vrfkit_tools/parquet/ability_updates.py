"""Read the nested cast delta and require every physical projection to agree."""
from __future__ import annotations

from dataclasses import dataclass

from ..wire import ExactBits, InputError, WireError, array_window, parse_array
from .combat_reports import Write, child, projected
from .export_scan import RELEASE_PREFIX, release_builds
from .field_projection import check_array
from .inventory_slots import BUILDS, row_reference
from .parameters import scalar, small, transform
from .respawns import typed
from .subjects import account

COMPONENT = "Comp_AbilityStatisticsReplicator"
GROUP = f"/Game/Characters/_Core/{COMPONENT}.{COMPONENT}_C"
ARRAY = "AbilityCastsThisRound"
LOCATION = "EffectLocations_43_87E1E5154C2FB9C8A2D7FABF07AB5AF2"
# RepLayout identity includes the Blueprint-generated suffix. Child path
# aliases below are used only on projected rows for virtual array parents.
# Virtual array parents use short names only in projected paths. Their
# declaration identity includes the Blueprint property index and four FGuid words.
VIRTUAL = {13: "Effects", 18: "AffectedTargetsArray"}


def _array_name(handle, index, guid):
    return f"{VIRTUAL[handle]}_{index}_" + "".join(f"{part:08X}" for part in guid)


DECLARED = {
    2: (ARRAY, 576266545), 3: ("Player_11_0963330440D68BDF1A8E34B035420342", 1654862958),
    4: ("Slot_12_22D571914FAFD5F0EBD400B7E2F28B36", 4228208913),
    5: ("Round_22_905E6CC0448D2C6270A94C9690101E49", 2136933654),
    6: ("RoundPhase_25_84478C0047988409FEEC9E95C15DFB02", 2267879547),
    7: ("CastTime_4_5AE288704801A9B74D6D159DFC2BD147", 3411988874),
    8: ("CastLocation_21_61F4B6BC47A10FE8CD34D29141FC9B88", 2086392256),
    9: (LOCATION, 4177120669), 10: (LOCATION, 157437919),
    12: ("DestroyedCount_36_5936AB33418F8A2AB3A52DBF4492CF7F", 3570241064),
    13: (_array_name(13, 16, (0x261D1D46, 0x4B8B155A, 0xEE02A58E, 0x843AACB8)), 4212215710),
    14: ("Statistic_2_0868666A4F6501815AB301BB615B2B5C", 1046360960),
    15: ("LocalizedStat_14_C3A26F5E46CDAD94571AE6B0EDEA058B", 1501442154),
    16: ("Value_7_E46F38AE4D245059AF7BB09E301C3C65", 1381242086),
    17: ("Time_8_6CD58DD7441CBD0407DD1F89FDD05167", 3277153980),
    18: (_array_name(18, 29, (0xCA57B47B, 0x4F4CB9D6, 0x9F7E6186, 0x5EB48BD4)), 1657992962),
    19: ("AffectedPlayer_2_BAF988E34EAAE6B7A1D4758455186559", 1155505403),
    20: ("Value_5_203891704B7EF064EDB5528BFECC4807", 1449763166),
}
CHILDREN = {2: {3, 4, 5, 6, 7, 8, 9, 12, 13}, 9: {10}, 13: {14, 15, 16, 17, 18}, 18: {19, 20}}
TABLES = {path + "." + path.rpartition("/")[-1] for path in (
    "/Game/UI/InGame/CombatReport/AbilityEffects_Strings",
    "/Game/Characters/Global/StringTables/Characters_Global_Strings",
    "/Game/UI/Screens/OutOfGame/MainMenu/MatchDetails/UI_Match_Strings")}
OLD_ENUM = release_builds("11.06 11.07 11.08 11.09 11.10 11.11 12.00 12.01 12.02")


@dataclass(frozen=True, slots=True)
class Array:
    size: int
    items: dict[int, dict[int, Array | Write]]
    ordinal: int | None
    extra_zero: bool

    def shapes(self, path=()):
        yield dict(path=path, size=self.size, writes=list(self.items), extra_zero=self.extra_zero, array_row_ordinal=self.ordinal)
        for j, fields in self.items.items():
            for slot, value in fields.items():
                if isinstance(value, Array):
                    yield from value.shapes((*path, j, slot))


def layout(build, fields, saved=False):
    expected = DECLARED.copy()
    if build in OLD_ENUM:
        expected[14] = expected[14][0], 2902927578
    version = build.removeprefix(RELEASE_PREFIX)
    if (version == "13.01" and len(fields) in (10, 15)) or (saved and version == "13.02" and len(fields) == 10):
        expected = dict(list(expected.items())[:len(fields)])
    return build in BUILDS and fields == expected


def nested_window(raw, bits, allowed=None):
    values, extra = array_window(raw, bits, allowed, canonical=True)
    if extra and (values.elements or bits != 24):
        raise InputError("invalid ability array trailer")
    return values, extra


def _localized(row):
    bits = ExactBits(row["raw_bits"], row["bit_count"])

    def text():
        n = bits.i32()
        if not 2 <= n <= 256:
            raise WireError("cast_string_size")
        data = bits.take_bytes(n * 8)
        if not data.isascii() or data[-1] or 0 in data[:-1]:
            raise WireError("cast_string")
        return data[:-1].decode("ascii")

    if bits.i32() or bits.read(8) != 11 or bits.read(1):
        raise WireError("cast_text_header")
    table = text()
    if table not in TABLES or bits.i32():
        raise WireError("cast_text_table")
    label = text()
    bits.finish()
    if label != row["value_str"]:
        raise WireError("cast_text_disagreement")
    return table, label


def _decode_value(h, i, row, resolve):
    if h in {3, 8, 10, 15}:
        typed(row, "value_str")
        if h == 3:
            return resolve(account(row), row, i)
        return _localized(row) if h == 15 else transform(row)
    if h in {7, 16, 17, 20}:
        typed(row, "value_f64")
        return scalar(row, "f")
    if h == 14 and (row["bit_count"] != 7 or len(row["raw_bits"]) != 1 or row["raw_bits"][0] >= 128):
        raise WireError("enum_width_or_padding")
    typed(row, "value_i64")
    if h in (4, 6, 14):
        return small(row, 7 if h == 14 else 8)
    return row_reference(row) if h == 19 else scalar(row, "i")


class Decoder:
    def __init__(self, roster, *, checkpoint_index=None, slots=None):
        self.roster, self.scope = roster, checkpoint_index
        self.fields = roster.declared.get(GROUP, {})
        snapshot = self.scope is not None
        self.valid = slots == (25 if snapshot else None) and layout(roster.build, self.fields, saved=snapshot)

    def _array(self, parent, path, payload, size, children, ordinal=None):
        try:
            if parent in (9, 18):
                data, extra = nested_window(payload, size, CHILDREN[parent])
            else:
                data, extra = parse_array(payload, size, CHILDREN[parent], canonical=True), False
        except InputError as exc:
            raise WireError("cast_array") from exc
        last, items = (-1, -1), {}
        for leaf in data.leaves:
            j, h = leaf.index, leaf.handle
            if h not in self.fields or (j, h) <= last:
                raise WireError("cast_member")
            last = j, h
            member = f"{path}[{j}]"
            if h in VIRTUAL:
                value = self._array(h, member + "." + VIRTUAL[h], leaf.payload, leaf.width, children)
            else:
                if h != 10:
                    member += "." + self.fields[h][0]
                i, row = child(children, member, leaf, "cast")
                if h == 9:
                    check_array(row, self.fields, "cast member projection", parent=9)
                    value = self._array(h, member, leaf.payload, leaf.width, children, ordinal=i)
                else:
                    value = Write(i, _decode_value(h, i, row, self.roster.resolve))
            items.setdefault(j, {})[h] = value
        if len(items) != data.elements:
            raise WireError("cast_empty_element")
        return Array(data.capacity, items, ordinal, extra)

    def decode(self, rows):
        if not rows or not self.valid:
            raise WireError("cast_layout")
        end, parent = rows[-1]
        if (parent["group_path"] != GROUP or parent["handle"] != 2
                or (parent["field_name"], parent["compatible_checksum"]) != DECLARED[2]):
            raise WireError("cast_parent")
        children = projected(rows, "cast_position", scope=self.scope, declared=self.fields)
        actor, obj = parent["actor_net_guid"], parent["object_net_guid"]
        opened = self.roster.actors.on_channel(parent)
        if (not opened or actor & 1 or not opened["class_path"].endswith("_PC_C") or not obj or obj & 1
                or actor == obj or self.roster.registry.get(obj) != (COMPONENT, actor)):
            raise WireError("cast_component")
        tree = self._array(2, ARRAY, parent["raw_bits"], parent["bit_count"], children, end)
        if next(children, None) is not None:
            raise WireError("cast_extra_child")
        return tree
