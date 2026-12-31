"""Measured item, section and regeneration wire layouts for an isolated population."""
from __future__ import annotations

from ..wire import COORDINATE_COLUMNS, ExactBits, WireError, check_typed_column, field_scope, is_u32, same_coordinates
from .equippable_table import HEAVY_ARMOR as HEAVY, LIGHT_ARMOR as LIGHT, PLASMA_ARMOR as PLASMA
from .export_scan import RELEASE_PREFIX, SAMPLED_26
from .inventory_slots import actor_ref, row_reference
from .parameters import CACHE, scalar, small
from .recovered_rpcs import Function, SHOOTER, Schema, UNRESOLVED, call, number
from .table_delta import check_call, check_json

SECTION = "AttachedDamageSection"
PREVENT = "PreventDeathDamageSection"
BASIC = "/Game/Gear/BasicArmorAttachedDamageSection.BasicArmorAttachedDamageSection_C"
NATIVE = SHOOTER + "AttachedDamageSectionComponent"
ITEMS = {HEAVY, LIGHT, PLASMA}
REGEN = PLASMA + ":ForceRegenPoolUpdate"
CACHES = {BASIC + CACHE, NATIVE + CACHE}
CLEAR = Function("MulticastClearDamageOwner", 3028079814)
OWNER = Function("MulticastSetNewDamageOwner", 3554924304, NATIVE, ((0, "NewDamageOwner", 860202361),))
SET = Function("MulticastNotifySetLife", 34054743, SHOOTER + "DamageSectionComponent",
               ((0, "NewLife", 483411744), (1, "bNewAlive", 3653658445)), optional=(0,))
FUNCTIONS = dict(enumerate((CLEAR, OWNER, SET)))
LIFE = SET.name + ".NewLife"
ALIVE = SET.name + ".bNewAlive"
PROPERTIES = {2: ("bAlive", 622178691), 3: ("Life", 962760191), 5: ("LastKnownDamageOwner", 205313645)}
PLASMA_MARKERS = (
    ("force_pool", "ForceRegenPoolUpdate", 755830517), ("pool_depleted", "MulticastOnPoolDepleted", 2089776919),
    ("regen_end", "MulticastRegenEnd", 2315597037), ("regen_start", "MulticastRegenStart", 3631489947),
    ("shield_depleted", "MulticastShieldDepleted", 3928193208))
FIXED = {BASIC, NATIVE, SECTION, *CACHES, *(item + CACHE for item in ITEMS)}
PATHS = FIXED - {SECTION} | ITEMS | {OWNER.path, SET.path, REGEN}
COORDS = (*COORDINATE_COLUMNS, "checkpoint_index", "checkpoint_id")


def grouped(rows):
    """Only the physical next row can supply a missing alive flag."""
    pending = None
    for i, row in rows:
        if pending:
            j, prior = pending
            pending = None
            if (j + 1 == i and row["field_name"] == ALIVE and all(row.get(k) == prior.get(k) for k in COORDS)):
                yield [(j, prior), (i, row)]
                continue
            yield [(j, prior)]
        if row["group_path"] in CACHES and row["field_name"] == LIFE:
            pending = i, row
        else:
            yield [(i, row)]
    if pending:
        yield [pending]


def typed(row, kind):
    column = {None: None, bool: "value_bool", int: "value_i64", float: "value_f64"}[kind]
    check_typed_column(row, column, "armor_typed_value")


def _identity(row, label, crc=None):
    if (row["field_name"], row["compatible_checksum"]) != (label, crc):
        raise WireError("armor_member_identity")


def _marker(row, label, terminated=False):
    _identity(row, label)
    layout = (9, b"\0\0") if terminated else (0, None)
    if type(row["bit_count"]) is not int or (row["bit_count"], row["raw_bits"]) != layout:
        raise WireError("armor_marker")
    if label == "OnArmorBreak":
        check_typed_column(row, "value_bool", "armor_typed_value", expected=True)
    elif terminated and label == "ForceRegenPoolUpdate":
        check_json(row, lambda: dict(method=label, body="omitted", arguments=[]), "armor_typed_value")
    else:
        typed(row, None)


def _alive(row):
    typed(row, bool)
    if not small(row, 1, boolean=True):
        raise WireError("armor_alive")
    return True


def _pool(row):
    typed(row, float)
    amount = scalar(row, "d")
    if not 0 <= amount <= 50:
        raise WireError("armor_pool_range")
    return amount


def _native_ref(row):
    typed(row, None)
    bits = ExactBits(row["raw_bits"], row["bit_count"])
    if bits.end not in (41, 49) or bits.raw[-1] > 1:
        raise WireError("armor_owner_body")
    if bits.read(1) or bits.packed() != 1 or bits.packed() != bits.end - 25:
        raise WireError("armor_owner_parameter")
    offset, value = bits.pos, bits.packed()
    if bits.packed():
        raise WireError("armor_owner_terminator")
    bits.finish()
    return value, offset


class Decoder:
    def __init__(self, schema: Schema, registry, actors, *, checkpoint=False):
        self.schema, self.registry, self.actors = schema, registry, actors
        self.checkpoint = checkpoint
        self.version = schema.build.removeprefix(RELEASE_PREFIX)
        self.shift = int(self.version >= "12.06")

    def slots(self, path, n):
        self.schema.check_slots({path: n}, required=self.checkpoint, reason="armor_slots")

    def _handler(self, guid):
        path, actor = self.registry.get(guid, (None, None))
        if not guid or guid & 1 or path != "DamageHandlerComponent" or not actor or actor & 1:
            raise WireError("armor_handler")
        return actor

    def _section_property(self, row):
        h = row["handle"]
        if h not in PROPERTIES or h == 3 and not self.checkpoint:
            raise WireError("armor_section_handle")
        self.slots(BASIC, 7)
        self.schema.require(BASIC, h, *PROPERTIES[h])
        native = row["group_path"] == NATIVE
        if native:
            self.slots(NATIVE, 7)
            self.schema.require(NATIVE, 2, *PROPERTIES[2])
        hidden = native and h != 2
        if hidden and h in self.schema.declarations[NATIVE]:
            raise WireError("armor_native_conflict")
        _identity(row, *((None,) if hidden else PROPERTIES[h]))
        data = dict(declaration_group=BASIC, member=PROPERTIES[h][0], source="native_property" if hidden else "property")
        if h == 2:
            return dict(data, kind="alive", value=_alive(row))
        if h == 3:
            typed(row, float)
            return dict(data, kind="life", value=scalar(row, "f"))
        typed(row, int)
        guid = row_reference(row)
        return dict(data, kind="last_owner", value=guid, character_net_guid=self._handler(guid) if guid else 0)

    def _parameters(self, rows, native):
        row = rows[0][1]
        h = row["handle"]
        self.slots(BASIC + CACHE, 3)
        if not is_u32(h) or h not in FUNCTIONS:
            raise WireError("armor_function")
        fn = FUNCTIONS[h]
        self.schema.require(BASIC + CACHE, h, fn.name, fn.checksum)
        if native:
            path = NATIVE + CACHE
            self.slots(path, 3)
            self.schema.require(path, 2, SET.name, SET.checksum)
            if h != 2 and h in self.schema.declarations[path]:
                raise WireError("armor_native_function")
        if h == 0:
            _marker(row, None if native else fn.name)
            return 0, None
        self.slots(fn.path, h + 1)
        if h == 1:
            self.schema.require(fn.path, *fn.fields[0])
            if native:
                _identity(row, None)
                return _native_ref(row)
            _identity(row, fn.name + "." + fn.fields[0][1], fn.fields[0][2])
            typed(row, int)
            if row["bit_count"] not in (16, 24):
                raise WireError("armor_owner_width")
            return row_reference(row), 0
        value = None
        if len(rows) == 2:
            self.schema.require(fn.path, *fn.fields[0])
            _identity(row, LIFE, fn.fields[0][2])
            typed(row, float)
            value = scalar(row, "f")
        self.schema.require(fn.path, *fn.fields[1])
        flag = rows[-1][1]
        _identity(flag, ALIVE, fn.fields[1][2])
        _alive(flag)
        return value, 0 if value is not None else None

    def _value(self, name, bits):
        if name == "NewLife":
            life = number(bits)
            if not 0 < life <= 50:
                raise WireError("number_range")
            return life
        if name == "bNewAlive":
            if not bits.read(1):
                raise WireError("unmeasured_flag")
            return True
        guid = bits.packed()
        if not guid or guid & 1:
            raise WireError("reference_kind")
        path, outer = self.registry.get(guid, (None, None))
        if path != "DamageHandlerComponent" or not outer:
            raise WireError("damage_handler")
        return guid

    def _preserved(self, row):
        _identity(row, UNRESOLVED)
        if row["group_path"] != SECTION or row["handle"] != 0xFFFFFFFF:
            raise WireError("armor_envelope_identity")
        data = call(row, self.schema, BASIC, 3, FUNCTIONS, self._value)
        h = data["function_handle"]
        if h in (0, 1):
            check_call(row, data, "armor_typed_value")
        else:
            typed(row, None)
        if not h:
            return h, 0, None
        self.slots(data["parameter_group"], h + 1)
        first = data["parameters"][0]
        if h == 1 and first["bit_count"] not in (16, 24):
            raise WireError("armor_owner_width")
        if first["handle"] != 0:
            return h, None, None
        return h, first["value"], first["bit_offset"]

    def _command(self, rows):
        first = rows[0][1]
        path = first["group_path"]
        if path in CACHES:
            h = first["handle"]
            native = path == NATIVE + CACHE
            value, offset = self._parameters(rows, native)
            source = ("native_parameters" if h == 2 else "native_body") if native else "blueprint_parameters"
        else:
            h, value, offset = self._preserved(first)
            source = "preserved"
        result = dict(kind=("clear_owner", "set_owner", "set_life")[h], function=FUNCTIONS[h].name, source=source,
                      value=value, declaration_group=BASIC + CACHE, function_handle=h, parameter_bit_offset=offset)
        if h == 2:
            return dict(result, alive=True)
        return dict(result, character_net_guid=self._handler(value) if h else 0)

    def _item_property(self, row, item):
        h, name = row["handle"], row["field_name"]
        self.slots(item, 20 + self.shift if item == PLASMA else 15)
        result = dict(declaration_group=item, member=name, source="property")
        if h in (11, 13) and name in ("Owner", "Instigator"):
            typed(row, int)
            actor = actor_ref(row, self.schema.declarations)
            if actor & 1:
                raise WireError("armor_actor_reference")
            return dict(result, kind=name.lower(), value=actor)
        if item != PLASMA or h != 14 + self.shift:
            raise WireError("armor_pool_handle")
        self.schema.require(item, h, "CurrentRegenPool", 2095197785)
        _identity(row, "CurrentRegenPool", 2095197785)
        return dict(result, kind="pool", value=_pool(row))

    def _item_call(self, row, item):
        path, h = row["group_path"], row["handle"]
        self.slots(path, 7 + self.shift if item == PLASMA else 2)
        if item != PLASMA and h == 0:
            kind, name, crc = "break", "OnArmorBreak", 2036006895
        elif item == PLASMA and h - self.shift in range(len(PLASMA_MARKERS)):
            kind, name, crc = PLASMA_MARKERS[h - self.shift]
            if (self.version == "13.09" and kind != "shield_depleted"
                    or self.version in {"12.04", "12.07", "13.08"} and kind == "pool_depleted"):
                raise WireError("armor_marker_build")
        else:
            raise WireError("armor_item_function")
        self.schema.require(path, h, name, crc)
        value = None
        if kind == "force_pool" and row["field_name"] == name + ".RegenPool":
            self.slots(REGEN, 2)
            self.schema.require(REGEN, 0, "RegenPool", 3985044800)
            _identity(row, name + ".RegenPool", 3985044800)
            value = _pool(row)
        else:
            _marker(row, name, kind in ("break", "force_pool"))
        return dict(source="item_call", kind=kind, function=name, declaration_group=path, function_handle=h, value=value)

    def _reset(self, i, row, previous):
        if (not previous or self.version not in ("13.01", "13.02", "13.05", "13.11")
                or row["group_path"] not in CACHES):
            return False
        j, prior = previous
        if (j + 1 != i or prior["group_path"] != PLASMA + CACHE or type(prior["packet_id"]) is not int
                or prior["packet_id"] + 1 != row["packet_id"]
                or any(prior[k] != row[k] for k in ("actor_net_guid", "channel_index", "time_ms"))):
            return False
        event = self.decode([previous])
        return event["kind"] == "force_pool" and event["value"] == 50.0

    def decode(self, rows, *, previous=None):
        if self.schema.build not in SAMPLED_26:
            raise WireError("armor_build")
        if len(rows) not in (1, 2):
            raise WireError("armor_group")
        i, row = rows[0]
        if not field_scope(row, row.get("checkpoint_index") if self.checkpoint else None):
            raise WireError("armor_population")
        if any(type(j) is not int or j < 0 or not same_coordinates(r, row) for j, r in rows):
            raise WireError("armor_coordinates")
        group, obj = row["group_path"], row["object_net_guid"]
        if len(rows) == 2 and (group not in CACHES or row["handle"] != 2 or rows[1][0] != i + 1
                               or not field_scope(rows[1][1], None)):
            raise WireError("armor_pair")
        opened = self.actors.on_channel(row)
        if not opened or opened["class_path"] not in ITEMS:
            raise WireError("armor_actor")
        item = opened["class_path"]
        if group in (NATIVE, NATIVE + CACHE) and self.version in {"11.06", "12.06", "12.07"}:
            raise WireError("armor_native_build")
        if group in (item, item + CACHE):
            if obj is not None:
                raise WireError("armor_item_identity")
            if group != item and self.checkpoint:
                raise WireError("armor_checkpoint_call")
            event = self._item_property(row, item) if group == item else self._item_call(row, item)
        else:
            if not obj or obj & 1 or self.registry.get(obj) != (SECTION, row["actor_net_guid"]):
                raise WireError("armor_section_identity")
            if group not in (BASIC, NATIVE) and self.checkpoint:
                raise WireError("armor_checkpoint_call")
            event = self._section_property(row) if group in (BASIC, NATIVE) else self._command(rows)
            if event["kind"] in ("life", "set_life"):
                value = event["value"]
                if value is None and item == PLASMA:
                    if not self._reset(i, row, previous):
                        raise WireError("armor_missing_amount")
                    event["force_pool_row_ordinal"] = previous[0]
                elif value is not None and (not 0 <= value <= (50 if item == HEAVY else 25)
                                            or value == 0 and event["kind"] == "set_life"):
                    raise WireError("armor_life_range")
        return dict(event, item_class=item, actor_open_ordinal=opened["physical_row_ordinal"], section_net_guid=obj)
