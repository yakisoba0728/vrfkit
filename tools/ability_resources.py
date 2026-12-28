"""Observed charge, purchase, cooldown and targeting component writes.

A field declaration identifies the scalar. The registered component and
outer identify its owner. A bare Nox instance stays anonymous. Only an
export with the matching native declaration can establish its counter.
"""
from __future__ import annotations

from charge_fields import CHARGE, COOL
from combat_reports import _typed
from continuous_values import scalar, small
from effect_links import witness
from inventory_slots import BUILDS
from wire_bits import WireError, check_typed_column, field_scope, same_coordinates

SIGNATURE = "/Script/ShooterGame.SignatureAbilityResourceComponent"
GUN = "/Game/Characters/Components/Comp_Ability_GunAmmoResourceComponent.Comp_Ability_GunAmmoResourceComponent_C"
AIM = "/Game/Characters/Global/ChargedProjectileTargeting/Comp_Equippable_Charged.Comp_Equippable_Charged_C"
BARE = "EquipmentChargeComp"
WALL = "/Game/Characters/Nox/S0/Ability_Q/Ability_Nox_Wall.Ability_Nox_Wall_C"
WRAITH = "/Game/Characters/Wraith/S0/Ability_4/Ability_Wraith_4_Smoke.Ability_Wraith_4_Smoke_C"
MAGE = "/Game/Characters/Mage/S0/Ability_E/Ability_Mage_E_WorldSmoke.Ability_Mage_E_WorldSmoke_C"
COOLDOWNS = ("Comp_Ability_CooldownComponent", "Comp_Ability_CooldownComponent1")
COMPONENTS = {CHARGE: ("EquipmentCharge", BARE), SIGNATURE: ("SignatureAbilityResource",),
              GUN: ("Comp_Ability_GunAmmoResourceComponent",), COOL: COOLDOWNS,
              AIM: ("Comp_Equippable_Charged",), BARE: (BARE,)}
AMOUNT = "AuthResourceAmount"
SIGNAL = "AuthSignatureChargeAmount"
DURATION = "CooldownSeconds"
LEGACY = "DEPRECATED_CooldownSeconds"
PAUSE = "CooldownPausedDuringPreRound"
START = "StartTimeStamp"
ACTIVE = "CooldownActive"
TARGETING = "CurrentCharge"
COUNTERS = {1: ("bIsActive", 2967469237), 2: (AMOUNT, 4065072363), 3: ("MaxCharges", 1692235569),
            5: ("ChargesBoughtThisRound", 3155560253), 6: ("CurrentTemporaryCharges", 3985094246),
            7: ("TotalChargesAllowedToPurchaseThisRound", 3388344896), 9: (SIGNAL, 1533792624)}
ROUTES = {
    CHARGE: {h: COUNTERS[h] for h in (1, 2, 3, 5, 6, 7)},
    SIGNATURE: {h: COUNTERS[h] for h in (2, 5, 6, 7, 9)},
    GUN: {h: COUNTERS[h] for h in (2, 5, 7)},
    COOL: {2: (DURATION, 2835612280), 3: (START, 1629969259), 4: (ACTIVE, 1670815227),
           5: (PAUSE, 774256419), 7: (LEGACY, 948235221)},
    AIM: {2: (TARGETING, 1908355023)},
}
EARLY = {"++Ares-Core+release-11." + v for v in ("06", "07", "08", "09", "10", "11")}
WALL_BUILDS = {"++Ares-Core+release-" + v for v in (
    "11.07", "11.09", "12.01", "12.04", "12.08", "13.01", "13.02", "13.04", "13.05", "13.10", "13.11")}
WALL_TEMPORARY = {"++Ares-Core+release-13.01", "++Ares-Core+release-13.05"}
PAUSE_BUILDS = {"++Ares-Core+release-" + v for v in ("12.01", "13.01", "13.05")}
AIM_BUILDS = {"++Ares-Core+release-" + v for v in (
    "11.09", "11.10", "11.11", "12.00", "12.01", "12.02", "12.04", "12.05", "12.07",
    "13.01", "13.02", "13.04", "13.05", "13.06", "13.08", "13.10", "13.11", "china-13.11")}


def _number(row):
    name = row["field_name"]
    flag = name in ("bIsActive", ACTIVE, PAUSE)
    real = name in (TARGETING, DURATION, START, LEGACY)
    key = "value_bool" if flag else "value_f64" if real else "value_i64"
    # Two properties can be raw in the export. If the exporter supplies
    # a typed column, it must also agree with the independent read.
    _typed(row, None if name in (LEGACY, PAUSE) and row[key] is None else key)
    if flag:
        return bool(small(row, 1, key))
    value = scalar(row, "<d", key, zero_error="resource_double") if real else scalar(row, "<i", key)
    if name == TARGETING and not 0. < value <= 1.:
        raise WireError("resource_charge")
    return value


class Decoder:
    def __init__(self, build, declared, registry, actors, scope=None):
        self.build, self.declared = build, declared
        self.registry, self.actors, self.scope = registry, actors, scope

    def _value(self, row, actor, component):
        group, h = row["group_path"], row["handle"]
        a, obj = row["actor_net_guid"], row["object_net_guid"]
        if obj and obj == a:
            raise WireError("resource_component")
        if (self.build not in BUILDS or group not in COMPONENTS or not field_scope(row, self.scope)
                or not same_coordinates(row, row)
                or group == COOL and h == 7 and self.build not in EARLY
                or group == COOL and h == 5 and self.build not in PAUSE_BUILDS
                or group == AIM and self.build not in AIM_BUILDS):
            raise WireError("resource_scope")
        path = actor and actor["class_path"]
        if (not path or a & 1 or actor["channel_index"] != row["channel_index"]
                or not path.startswith("/Game/Characters/") or not path.rsplit(".", 1)[-1].startswith("Ability_")
                or group == AIM and path not in (WRAITH, MAGE) or group == BARE and path != WALL):
            raise WireError("resource_actor")
        if not obj or obj & 1 or component[0] not in COMPONENTS[group] or component[1] != a:
            raise WireError("resource_component")
        pair = row["field_name"], row["compatible_checksum"]
        remapped = group == CHARGE and component[0] == BARE
        if remapped:
            if path != WALL:
                raise WireError("resource_actor")
            if self.build not in WALL_BUILDS or h == 6 and self.build not in WALL_TEMPORARY:
                raise WireError("resource_scope")
            if h not in (2, 5, 6, 7):
                raise WireError("resource_declaration")
        if group == BARE:
            if h not in (2, 5, 6, 7) or pair != (None, None) or group in self.declared:
                raise WireError("resource_declaration")
            _typed(row, None)
            word = scalar(row, "<I", "value_i64")
            if word not in (0, 1):
                raise WireError("resource_word")
            return None, word
        if ROUTES[group].get(h) != pair or self.declared.get(group, {}).get(h) != pair:
            raise WireError("resource_declaration")
        value = _number(row)
        if remapped and value not in (0, 1):
            raise WireError("resource_word")
        return value, None

    def observe(self, i, row):
        actor = self.actors.at(row["actor_net_guid"], row)
        component = self.registry.get(row["object_net_guid"], (None, None))
        try:
            value, word = self._value(row, actor, component)
            status = "decoded"
        except WireError as exc:
            value, word, status = None, None, str(exc)
        return dict(witness(row, i, value), status=status, anonymous_word=word,
                    checkpoint_index=row.get("checkpoint_index"), checkpoint_id=row.get("checkpoint_id"),
                    class_path=actor and actor["class_path"], component_path=component[0])


# A fuel component can be attached to a body or an ability. The amount and
# the drain flag are separate writes, even when the packet is shared.
FUEL = "/Game/Characters/Components/Comp_AbilityFuelSystem.Comp_AbilityFuelSystem_C"
FUEL_FIELDS = {2: ("CurrentFuel", 2364527316), 3: ("IsFuelDraining", 2158500965)}
FUEL_ACTORS = {
    "/Game/Characters/Pandemic/Pandemic_PC.Pandemic_PC_C",
    "/Game/Characters/Sprinter/Sprinter_PC.Sprinter_PC_C",
    "/Game/Characters/Guide/S0/Ability_4/Ability_Guide_4_Heal.Ability_Guide_4_Heal_C",
}


def fuel_write(row, roster, *, scope=None) -> float | bool:
    """Read a declared CurrentFuel double or an independent IsFuelDraining bit.

    The row identifies which value was transmitted. A missing flag is unknown.
    The same component on a character never implies a particular source ability.
    """
    actor, obj = row["actor_net_guid"], row["object_net_guid"]
    opened = roster.actors.on_channel(row)
    slot = row["handle"]
    expected = FUEL_FIELDS.get(slot)
    if (roster.build not in BUILDS or not field_scope(row, scope) or not same_coordinates(row, row)
            or not opened or opened["class_path"] not in FUEL_ACTORS or not actor or actor & 1
            or not obj or obj & 1 or obj == actor or roster.registry.get(obj) != ("Comp_AbilityFuelSystem", actor)
            or row["group_path"] != FUEL or not expected or roster.declared.get(FUEL, {}).get(slot) != expected
            or (row["field_name"], row["compatible_checksum"]) != expected):
        raise WireError("fuel_identity")
    if slot == 2:
        check_typed_column(row, "value_f64", "fuel_projection")
        return scalar(row, "<d", "value_f64")
    check_typed_column(row, "value_bool", "fuel_projection")
    return bool(small(row, 1, "value_bool"))
