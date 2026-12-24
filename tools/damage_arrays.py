"""Complete LifeChangeEvents and AssistsList windows on damage notifications.

The former also has emitted child rows which must agree with the parent.
The latter has four declarations, including two different three-slot layouts.
"""
from __future__ import annotations

from continuous_effects import TAGS, class_package
import extract_section_observations as sections
from force_damage import DIRECT
from inventory_slots import reference
from player_identity import PLAYER_STATE_GROUPS
from wire_bits import InputError, WireError, parse_array

LIFE = "LifeChangeEvents"
ASSISTS = "AssistsList"
PLAYER = (("AssistType", 3629164937), ("Assister", 2565130596))
INSTANCE = "AssistingEquippable"
CLASS = "AssistingEquippableClass"
TAG = "AssistTag"
OLD = {"11.06", "11.07", "11.08", "11.09", "11.10", "11.11", "12.00"}
NO_BASE_ASSISTS = {"11.09", "12.05", "13.08", "13.09"}


def members(version):
    if version in OLD:
        return PLAYER
    if version in {"12.01", "12.02", "12.03"}:
        return *PLAYER, (INSTANCE, 1085356819)
    fields = (*PLAYER, (CLASS, 3029460868))
    if version in {"12.04", "12.05", "12.06", "12.07"}:
        return fields
    return *fields, (TAG, 2025165489)


def _items(row, parent, names):
    raw, width = row["raw_bits"], row["bit_count"]
    try:
        n, count, leaves = parse_array(raw, width)
    except InputError as exc:
        raise WireError("damage_array") from exc
    if (not 1 <= n <= 4 or n != count or len(leaves) != n * len(names)
            or width != 16 + 16 * n + sum(16 + w for _, _, w, _ in leaves)
            or (width % 8 and raw[-1] >> (width % 8))):
        raise WireError("damage_array_size")
    remaining = iter(leaves)
    for index in range(n):
        item = {}
        for offset, key in enumerate(names, 1):
            i, h, w, buf = next(remaining)
            if i != index or h != parent + offset:
                raise WireError("damage_array_slots")
            item[key] = buf, w
        yield item


def life(row, fn, parent, names, children, *, member=LIFE):
    """Verify the four leaves against every preceding expanded child.

    Heal and decay have the same element shape at a different array slot.
    The caller validates the specific parent and child declarations.
    """
    readers = (sections.reference, sections.f32, sections.f32, sections.boolean)
    results = []
    remaining = iter(children)
    for index, fields in enumerate(_items(row, parent, names)):
        item = {}
        for (key, (raw, width)), read in zip(fields.items(), readers):
            r = next(remaining, None)
            if (r is None or r["field_name"] != f"{fn}.{member}[{index}].{key}"
                    or r["compatible_checksum"] is not None or r["raw_bits"] != raw or r["bit_count"] != width):
                raise WireError("damage_child")
            try:
                item[key] = read(r)
            except InputError as exc:
                raise WireError("damage_child_value") from exc
            if key == "ChangedComponent":
                reference(raw, width, item[key])  # also require minimal packing
        results.append(item)
    if next(remaining, None) is not None:
        raise WireError("damage_extra_child")
    return results


def _equippable(item, row, registry, actors):
    if guid := item.get(INSTANCE):
        actor = actors.at(guid, row)
        if guid & 1 or not actor:
            raise WireError("assist_instance")
        item.update(equippable_path=actor["class_path"], equippable_open_ordinal=actor["physical_row_ordinal"])
    if guid := item.get(CLASS):
        if not guid & 1:
            raise WireError("assist_class")
        item["equippable_path"], item["equippable_package"] = class_package(registry, guid)


def assists(row, fn, version, parent, declared, registry, actors):
    if fn == DIRECT and version in NO_BASE_ASSISTS:
        raise WireError("assist_scope")
    names = tuple(key for key, _ in members(version))
    tags = declared.get(TAGS, {})
    seen, results = set(), []
    for fields in _items(row, parent, names):
        code, width = fields.pop("AssistType")
        if width != 5 or not 1 <= code[0] <= 15:
            raise WireError("assist_type")
        item = {"AssistType": code[0], **{key: reference(*leaf) for key, leaf in fields.items()}}
        ps = item["Assister"]
        actor = actors.at(ps, row)
        if not ps or ps & 1 or ps in seen or not actor or actor["class_path"] not in PLAYER_STATE_GROUPS:
            raise WireError("assist_player")
        item["player_state_open_ordinal"] = actor["physical_row_ordinal"]
        seen.add(ps)
        _equippable(item, row, registry, actors)
        if TAG in item:
            index = item[TAG]
            name, crc = tags.get(index, ("", None))
            if index == 65535 and index not in tags:
                item["tag_name"] = None
            elif 0 < index < 65535 and crc == 0 and name.startswith("Assist."):
                item["tag_name"] = name
            else:
                raise WireError("assist_tag")
        results.append(item)
    return results
