"""Measured armor item, attached section and regeneration fields.

The native group also serves PreventDeathDamageSection. The actor open,
the exact subobject path and its outer select the concrete armor class.
Blueprint cache rows carry named parameters or a zero-bit marker. Older
exports can instead carry a whole unresolved envelope or a native fallback
that has already consumed its header and may have split the parameters.
"""
from __future__ import annotations

from continuous_values import scalar, small
from effect_links import actor_ref
from inventory_slots import reference
import recovered_rpcs
import rpc_signatures as sig
from wire_bits import ExactBits, WireError

BASIC = sig.DAMAGE_CLASSES[sig.ARMOR]
NATIVE = sig.DAMAGE_CLASSES[sig.PREVENT]
CNC = sig.CNC
SECTION_CACHES = {NATIVE + CNC, recovered_rpcs.ARMOR_CACHE}
PLASMA = "/Game/Gear/PlasmaArmor/PlasmaArmorItem.PlasmaArmorItem_C"
HEAVY = "/Game/Gear/HeavyArmorItem.HeavyArmorItem_C"
LIGHT = "/Game/Gear/LightArmorItem.LightArmorItem_C"
ITEMS = {PLASMA, LIGHT, HEAVY}
REGEN = PLASMA + ":ForceRegenPoolUpdate"
PATHS = ({BASIC, NATIVE, *ITEMS} | {g + CNC for g in (BASIC, NATIVE, *ITEMS)}
         | {sig.DAMAGE[1].path, sig.LIFE.path, REGEN})
BUILDS = {sig.PREFIX + b for b in sig.BUILDS - {"12.10", "12.11", "13.00"}}
SAME_CALL = ("time_ms", "packet_id", "channel_index", "actor_net_guid", "object_net_guid",
             "group_path", "handle", "checkpoint_index", "checkpoint_id")
MEMBERS = {2: ("bAlive", 622178691), 3: ("Life", 962760191), 5: ("LastKnownDamageOwner", 205313645)}
PLASMA_CALLS = (
    ("force_pool", "ForceRegenPoolUpdate", 755830517),
    ("pool_depleted", "MulticastOnPoolDepleted", 2089776919),
    ("regen_end", "MulticastRegenEnd", 2315597037),
    ("regen_start", "MulticastRegenStart", 3631489947),
    ("shield_depleted", "MulticastShieldDepleted", 3928193208),
)
LIFE = sig.LIFE.name + ".NewLife"
ALIVE = sig.LIFE.name + ".bNewAlive"


def grouped(rows):
    """Join only an adjacent amount and flag. Keep orphan rows visible."""
    first = None
    for i, row in rows:
        if first:
            if (i == first[0] + 1 and row["field_name"] == ALIVE
                    and all(first[1].get(k) == row.get(k) for k in SAME_CALL)):
                yield [first, (i, row)]
                first = None
                continue
            yield [first]
            first = None
        if row["group_path"] in SECTION_CACHES and row["field_name"] == LIFE:
            first = i, row
        else:
            yield [(i, row)]
    if first:
        yield [first]


def _identity(row, name, checksum=None):
    if row["field_name"] != name or row["compatible_checksum"] != checksum:
        raise WireError("armor_member_identity")


def typed(row, kind):
    """Only the named leaf may also carry a matching scalar projection."""
    if row.get("value_str") is not None:
        raise WireError("armor_typed_value")
    for col, dtype in (("value_bool", bool), ("value_i64", int), ("value_f64", float)):
        value = row.get(col)
        if value is not None and (kind is not dtype or type(value) is not dtype):
            raise WireError("armor_typed_value")


def _marker(row, name, *, terminated=False):
    typed(row, None)
    _identity(row, name)
    expected = (9, b"\0\0") if terminated else (0, None)
    if type(row["bit_count"]) is not int or (row["bit_count"], row["raw_bits"]) != expected:
        raise WireError("armor_marker")


def _pool(row):
    typed(row, float)
    value = scalar(row, "<d", "value_f64")
    if not 0 <= value <= 50:
        raise WireError("armor_pool_range")
    return value


def _owner_body(row):
    typed(row, None)
    bits = ExactBits(row["raw_bits"], row["bit_count"])
    if bits.end not in (41, 49) or bits.raw[-1] >> 1:
        raise WireError("armor_owner_body")
    if bits.read(1) or bits.packed() != 1 or bits.packed() != bits.end - 25:
        raise WireError("armor_owner_parameter")
    offset = bits.pos
    ref = bits.packed()
    if bits.packed():
        raise WireError("armor_owner_terminator")
    bits.finish()
    return ref, offset


class Decoder:
    """Read one population with its own declarations and registries."""

    def __init__(self, schema, registry, actors, *, checkpoint=False):
        self.schema, self.registry, self.actors = schema, registry, actors
        self.checkpoint = checkpoint
        self.version = schema.build.removeprefix(sig.PREFIX)
        self.shift = int(self.version >= "12.06")

    def slots(self, group, count):
        observed = self.schema.checkpoint_slots.get(group)
        if (observed is not None or self.checkpoint) and observed != {count}:
            raise WireError("armor_slots")

    def _handler(self, value):
        name, outer = self.registry.get(value, (None, None))
        if (not value or value & 1 or name != "DamageHandlerComponent" or not outer or outer & 1):
            raise WireError("armor_handler")
        return outer

    def _property(self, row):
        path, h = row["group_path"], row["handle"]
        if h not in MEMBERS or (h == 3 and not self.checkpoint):
            raise WireError("armor_section_handle")
        self.slots(BASIC, 7)
        self.schema.require(BASIC, h, *MEMBERS[h])
        if path == NATIVE:
            self.slots(path, 7)
            self.schema.require(path, 2, *MEMBERS[2])
        hidden = path == NATIVE and h != 2
        if hidden:
            if h in self.schema.declarations[path]:
                raise WireError("armor_native_conflict")
            _identity(row, None)
        else:
            _identity(row, *MEMBERS[h])
        result = {"declaration_group": BASIC, "member": MEMBERS[h][0],
                  "source": "native_property" if hidden else "property"}
        if h == 2:
            typed(row, bool)
            if not small(row, 1, "value_bool"):
                raise WireError("armor_alive")
            return {**result, "kind": "alive", "value": True}
        if h == 3:
            typed(row, None if hidden else float)
            return {**result, "kind": "life", "value": scalar(row, "<f", "value_f64")}
        typed(row, None if hidden else int)
        value = reference(row["raw_bits"], row["bit_count"], row["value_i64"])
        return {**result, "kind": "last_owner", "value": value,
                "character_net_guid": self._handler(value) if value else 0}

    def _section_rows(self, rows):
        row = rows[0][1]
        path, h = row["group_path"], row["handle"]
        self.slots(BASIC + CNC, 3)
        fn = recovered_rpcs.armor_function(self.schema, h)
        native = path == NATIVE + CNC
        if native:
            self.slots(path, 3)
            self.schema.require(path, 2, sig.LIFE.name, sig.LIFE.checksum)
            if h != 2 and h in self.schema.declarations[path]:
                raise WireError("armor_native_function")
        if h == 0:
            _marker(row, None if native else fn.name)
            return h, 0, None
        if h == 1:
            self.slots(fn.path, 2)
            self.schema.require(fn.path, *fn.fields[0])
            if native:
                _identity(row, None)
                ref, offset = _owner_body(row)
                return h, ref, offset
            _, param, checksum = fn.fields[0]
            _identity(row, f"{fn.name}.{param}", checksum)
            typed(row, int)
            if row["bit_count"] not in (16, 24):
                raise WireError("armor_owner_width")
            return h, reference(row["raw_bits"], row["bit_count"], row["value_i64"]), 0
        self.slots(fn.path, 3)
        value = None
        if len(rows) == 2:
            self.schema.require(fn.path, *fn.fields[0])
            _identity(row, LIFE, fn.fields[0][2])
            typed(row, float)
            value = scalar(row, "<f", "value_f64")
        self.schema.require(fn.path, *fn.fields[1])
        flag = rows[-1][1]
        _identity(flag, ALIVE, fn.fields[1][2])
        typed(flag, bool)
        if not small(flag, 1, "value_bool"):
            raise WireError("armor_alive")
        return h, value, 0 if value is not None else None

    def _section_call(self, rows):
        row = rows[0][1]
        if row["group_path"] in SECTION_CACHES:
            h, value, offset = self._section_rows(rows)
            source = "blueprint_parameters"
            if row["group_path"] == NATIVE + CNC:
                source = "native_parameters" if h == 2 else "native_body"
        else:
            _identity(row, sig.UNRESOLVED)
            typed(row, None)
            if row["group_path"] != sig.ARMOR or row["handle"] != 0xffffffff:
                raise WireError("armor_envelope_identity")
            call = recovered_rpcs.decode(sig.ARMOR, row["raw_bits"], row["bit_count"], self.schema, self.registry)
            h, params = call["function_handle"], call["parameters"]
            source, offset, value = "preserved", None, 0
            if h:
                self.slots(call["parameter_group"], h + 1)
                offset = params[0]["bit_offset"] if params[0]["handle"] == 0 else None
                if h == 1:
                    if params[0]["bit_count"] not in (16, 24):
                        raise WireError("armor_owner_width")
                    value = params[0]["value"]["net_guid"]
                else:
                    value = params[0]["value"] if offset is not None else None
        result = {"kind": ("clear_owner", "set_owner", "set_life")[h], "source": source,
                  "declaration_group": BASIC + CNC, "function": sig.DAMAGE[h].name,
                  "function_handle": h, "parameter_bit_offset": offset, "value": value}
        if h == 2:
            result["alive"] = True
        else:
            result["character_net_guid"] = self._handler(value) if h else 0
        return result

    def _item(self, row, item):
        h = row["handle"]
        self.slots(item, 20 + self.shift if item == PLASMA else 15)
        result = {"declaration_group": item, "source": "property", "member": row["field_name"]}
        if h in (11, 13) and row["field_name"] in ("Owner", "Instigator"):
            typed(row, int)
            value = actor_ref(row, self.schema.declarations)
            if value & 1:
                raise WireError("armor_actor_reference")
            return {**result, "kind": row["field_name"].lower(), "value": value}
        if item != PLASMA or h != 14 + self.shift:
            raise WireError("armor_pool_handle")
        self.schema.require(item, h, "CurrentRegenPool", 2095197785)
        _identity(row, "CurrentRegenPool", 2095197785)
        return {**result, "kind": "pool", "value": _pool(row)}

    def _item_call(self, row, item):
        path, h = row["group_path"], row["handle"]
        self.slots(path, 7 + self.shift if item == PLASMA else 2)
        if item != PLASMA and h == 0:
            kind, name, checksum = "break", "OnArmorBreak", 2036006895
        elif item == PLASMA and self.shift <= h < self.shift + len(PLASMA_CALLS):
            kind, name, checksum = PLASMA_CALLS[h - self.shift]
            if ((self.version == "13.09" and kind != "shield_depleted")
                    or (kind == "pool_depleted" and self.version in ("12.04", "12.07", "13.08"))):
                raise WireError("armor_marker_build")
        else:
            raise WireError("armor_item_function")
        self.schema.require(path, h, name, checksum)
        value = None
        if kind == "force_pool" and row["field_name"] == name + ".RegenPool":
            self.slots(REGEN, 2)
            self.schema.require(REGEN, 0, "RegenPool", 3985044800)
            _identity(row, name + ".RegenPool", 3985044800)
            value = _pool(row)
        else:
            _marker(row, name, terminated=kind in ("break", "force_pool"))
        return {"source": "item_call", "kind": kind, "function": name,
                "declaration_group": path, "function_handle": h, "value": value}

    def _plasma_reset(self, previous, i, flag):
        # These calls ended after bNewAlive, immediately following
        # a full-pool call on the item. Never fill in NewLife from the pool.
        if (self.version not in ("13.01", "13.02", "13.05") or flag["group_path"] not in SECTION_CACHES
                or previous is None):
            return False
        j, row = previous
        if (j + 1 != i or row["group_path"] != PLASMA + CNC or type(row["packet_id"]) is not int
                or row["packet_id"] + 1 != flag["packet_id"]
                or any(row[k] != flag[k] for k in ("actor_net_guid", "channel_index", "time_ms"))):
            return False
        before = self.decode([previous])
        return before["kind"] == "force_pool" and before["value"] == 50.

    def decode(self, rows, *, previous=None):
        if self.schema.build not in BUILDS:
            raise WireError("armor_build")
        if len(rows) not in (1, 2):
            raise WireError("armor_group")
        i, first = rows[0]
        if not self.checkpoint and (first.get("checkpoint_index") is not None or first.get("checkpoint_id") is not None):
            raise WireError("armor_population")
        group, obj, actor = (first[k] for k in ("group_path", "object_net_guid", "actor_net_guid"))
        if len(rows) == 2:
            j, other = rows[1]
            if (group not in SECTION_CACHES or first["handle"] != 2 or j != i + 1
                    or any(first.get(k) != other.get(k) for k in SAME_CALL)):
                raise WireError("armor_pair")
        opened = self.actors.at(actor, first)
        if (not opened or opened["class_path"] not in ITEMS
                or opened["channel_index"] != first["channel_index"]):
            raise WireError("armor_actor")
        item = opened["class_path"]
        if group in (NATIVE, NATIVE + CNC) and self.version in ("11.06", "12.06", "12.07"):
            raise WireError("armor_native_build")
        if group in (item, item + CNC):
            if obj is not None:
                raise WireError("armor_item_identity")
            if group == item:
                event = self._item(first, item)
            elif not self.checkpoint:
                event = self._item_call(first, item)
            else:
                raise WireError("armor_checkpoint_call")
        else:
            if not obj or obj & 1 or self.registry.get(obj) != (sig.ARMOR, actor):
                raise WireError("armor_section_identity")
            if group in (BASIC, NATIVE):
                event = self._property(first)
            elif not self.checkpoint:
                event = self._section_call(rows)
            else:
                raise WireError("armor_checkpoint_call")
            if event["kind"] in ("life", "set_life"):
                value = event["value"]
                if value is None and item == PLASMA:
                    if not self._plasma_reset(previous, i, first):
                        raise WireError("armor_missing_amount")
                    event["force_pool_row_ordinal"] = previous[0]
                elif value is not None and (not 0 <= value <= (50 if item == HEAVY else 25)
                                            or (value == 0 and event["kind"] == "set_life")):
                    raise WireError("armor_life_range")
        return {"item_class": item, "actor_open_ordinal": opened["physical_row_ordinal"],
                "section_net_guid": obj, **event}
