"""Verify ordered LifeChangeEvents children and build-dependent assist arrays."""
from __future__ import annotations

from ..wire import InputError, WireError, parse_array
from .inventory_slots import reference
from .parameters import TAGS, class_package, ref, scalar, small
from .player_identity import PLAYER_STATE_GROUPS
from .table_delta import check_delta

LIFE = "LifeChangeEvents"
ASSISTS = "AssistsList"
LIFE_KEYS = ("ChangedComponent", "LifeResult", "DeltaLife", "bAliveAfterChange")
INSTANCE, CLASS, TAG = "AssistingEquippable", "AssistingEquippableClass", "AssistTag"


def members(version):
    version = version.removeprefix("china-")
    base = (("AssistType", 3629164937), ("Assister", 2565130596))
    if version <= "12.00":
        return base
    if version <= "12.03":
        return (*base, (INSTANCE, 1085356819))
    base += ((CLASS, 3029460868),)
    return base if version <= "12.07" else (*base, (TAG, 2025165489))


def _items(row, parent, keys, *, member=None):
    try:
        delta = parse_array(row["raw_bits"], row["bit_count"], canonical=True)
        n, size, leaves = delta
    except InputError as exc:
        raise WireError("damage_array") from exc
    if (not 1 <= n <= 4 or size != n or len(leaves) != n * len(keys)
            or row["bit_count"] != 16 * (1 + n + len(leaves)) + sum(x.width for x in leaves)):
        raise WireError("damage_array_size")
    if member is not None:
        check_delta(row, delta, member, "damage_typed_column")
    stream = iter(leaves)
    for index in range(n):
        record = {}
        for offset, key in enumerate(keys, 1):
            leaf = next(stream)
            if leaf.index != index or leaf.handle != parent + offset:
                raise WireError("damage_array_slots")
            record[key] = leaf.payload, leaf.width
        yield record


def life(row, fn, parent, names, children, *, member=LIFE):
    result = []
    stream = iter(children)
    for index, item in enumerate(_items(row, parent, names)):
        record = {}
        for offset, (name, (raw, width)) in enumerate(item.items()):
            child = next(stream, None)
            if (not child or child["field_name"] != f"{fn}.{member}[{index}].{name}"
                    or child["compatible_checksum"] is not None
                    or (child["raw_bits"], child["bit_count"]) != (raw, width)):
                raise WireError("damage_child")
            try:
                if offset == 0:
                    column, value = "value_i64", ref(child)
                elif offset == 3:
                    column, value = "value_bool", small(child, 1, boolean=True)
                else:
                    column, value = "value_f64", scalar(child, "f")
                if child.get(column) is None:
                    raise WireError("missing projection")
            except InputError as exc:
                raise WireError("damage_child_value") from exc
            record[name] = value
        result.append(record)
    if next(stream, None) is not None:
        raise WireError("damage_extra_child")
    return result


def assists(row, fn, version, parent, declared, registry, actors):
    if fn.endswith("_Base") and version in {"11.09", "12.05", "13.08", "13.09"}:
        raise WireError("assist_scope")
    keys = [key for key, _ in members(version)]

    def member(leaf):
        offset = leaf.handle - parent
        if not 1 <= offset <= len(keys):
            raise WireError("damage_array_slots")
        name = keys[offset - 1]
        if name == "AssistType":
            return name, int.from_bytes(leaf.payload, "little")
        return name, reference(leaf.payload, leaf.width)

    unique, output = set(), []
    for raw in _items(row, parent, keys, member=member):
        code, width = raw.pop("AssistType")
        if width != 5 or not 1 <= code[0] <= 15:
            raise WireError("assist_type")
        item = {k: reference(*v) for k, v in raw.items()}
        item["AssistType"] = code[0]
        state = item["Assister"]
        opened = actors.at(state, row)
        if (not state or state & 1 or state in unique or not opened
                or opened["class_path"] not in PLAYER_STATE_GROUPS):
            raise WireError("assist_player")
        unique.add(state)
        item["player_state_open_ordinal"] = opened["physical_row_ordinal"]
        if instance := item.get(INSTANCE):
            observed = actors.at(instance, row)
            if instance & 1 or not observed:
                raise WireError("assist_instance")
            item.update(equippable_path=observed["class_path"], equippable_open_ordinal=observed["physical_row_ordinal"])
        if klass := item.get(CLASS):
            if not klass & 1:
                raise WireError("assist_class")
            item["equippable_path"], item["equippable_package"] = class_package(registry, klass)
        if TAG in item:
            index = item[TAG]
            tags = declared.get(TAGS, {})
            name, crc = tags.get(index, ("", None))
            if index == 65535 and index not in tags:
                item["tag_name"] = None
            elif 0 < index < 65535 and crc == 0 and name.startswith("Assist."):
                item["tag_name"] = name
            else:
                raise WireError("assist_tag")
        output.append(item)
    return output
