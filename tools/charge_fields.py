"""Fissure release, state-machine time, cooldown and cast corroboration.

The double on SetSizeFromCharge is more precise than the corresponding float
on a manager update. A nine-bit argument terminator supplies no number.
"""
from __future__ import annotations

import re

import continuous_values as payload
from effect_links import actor_ref
from inventory_slots import BUILDS
from reload_evidence import MACHINE, STATE_MACHINE
from wire_bits import WireError, check_typed_column, same_coordinates

CHARACTER = "/Game/Characters/Breach/Breach_PC.Breach_PC_C"
ROOT = "/Game/Characters/Breach/S0/Ability_E/"
ITEM = ROOT + "Ability_Breach_E_Fissure.Ability_Breach_E_Fissure_C"
ZONE = ROOT + "GameObject_Breach_E_SweetSpotFissure.GameObject_Breach_E_SweetSpotFissure_C"
CACHE = ZONE + "_ClassNetCache"
SIZE = "SetSizeFromCharge"
ARG = SIZE + ".ChargePercent"
DETONATE = "DetonateZone"
LOCATION = "CharacterLocation"
TIME = "ReplayLastTransformUpdateTimeStamp"
COOL = "/Game/Characters/Components/Comp_Ability_CooldownComponent.Comp_Ability_CooldownComponent_C"
CHARGE = "/Script/ShooterGame.EquipmentChargeComponent"
STATS = "/Game/Characters/_Core/Comp_AbilityStatisticsReplicator.Comp_AbilityStatisticsReplicator_C"
SLOT = "Slot_12_22D571914FAFD5F0EBD400B7E2F28B36"
POINT = "CastLocation_21_61F4B6BC47A10FE8CD34D29141FC9B88"
CAST = "AbilityCastsThisRound"
INDEX = re.compile(r"AbilityCastsThisRound\[(0|[1-9][0-9]{0,4})\]\.(" + SLOT + "|" + POINT + ")")
ARGUMENT = "ChargePercent", 1228278361
SCALARS = {
    (ZONE, LOCATION): (16, 3040835906), (CHARACTER, TIME): (26, 1381193882),
    (MACHINE, "AuthStartWorldTime"): (4, 3155614714), (CHARGE, "AuthResourceAmount"): (2, 4065072363),
    (COOL, "StartTimeStamp"): (3, 1629969259), (COOL, "CooldownActive"): (4, 1670815227),
}
ACTOR = {STATS: CHARACTER, CHARACTER: CHARACTER, ZONE: ZONE, CACHE: ZONE, MACHINE: ITEM, COOL: ITEM, CHARGE: ITEM}
PROJECTIONS = {
    **dict.fromkeys(("Owner", "Instigator", "AuthResourceAmount"), "value_i64"),
    **dict.fromkeys((TIME, "AuthStartWorldTime", "StartTimeStamp", ARG), "value_f64"),
    LOCATION: "value_str", "CooldownActive": "value_bool",
}
COMPONENT = {STATS: "Comp_AbilityStatisticsReplicator", MACHINE: STATE_MACHINE,
             CHARGE: "EquipmentCharge", COOL: "Comp_Ability_CooldownComponent"}


class Decoder:
    def __init__(self, build, declared, registry, actors):
        self.build, self.declared, self.registry, self.actors = build, declared, registry, actors
        self.items = {a for a, row in actors.opens.items() if row["class_path"] == ITEM}
        self.characters = {a for a, row in actors.opens.items() if row["class_path"] == CHARACTER}

    def relevant(self, row):
        g, key, actor = row["group_path"], row["field_name"] or "", row["actor_net_guid"]
        if g == CACHE or (g == ZONE and key in (LOCATION, "Owner", "Instigator")):
            return True
        if g == STATS:
            return actor in self.characters and INDEX.fullmatch(key) is not None
        return (g, key) in SCALARS and (g == CHARACTER or actor in self.items)

    def _rpc(self, row):
        name, h = row["field_name"], row["handle"]
        target = (0, DETONATE, 2333344391) if name == DETONATE else (1, SIZE, 3062871082)
        if h != target[0] or self.declared.get(CACHE, {}).get(h) != target[1:]:
            raise WireError("charge_route")
        if name == ARG:
            if (row["compatible_checksum"] != ARGUMENT[1]
                    or self.declared.get(ZONE + ":" + SIZE, {}).get(0) != ARGUMENT):
                raise WireError("charge_argument")
            percent = payload.scalar(row, "<d", "value_f64")
            if not 0. < percent <= 1.:
                raise WireError("charge_percent")
            return percent
        if row["compatible_checksum"] is not None or name != target[1]:
            raise WireError("charge_marker")
        if name == DETONATE:
            if type(row["bit_count"]) is not int or row["bit_count"] != 0 or row["raw_bits"] is not None:
                raise WireError("charge_empty")
        elif payload.small(row, 9, "value_i64"):
            raise WireError("charge_omission")
        return None

    def _child(self, row):
        # Only select the two emitted non-account children. No identity
        # FString from the parent is copied to the report.
        decl = self.declared.get(STATS, {})
        m = INDEX.fullmatch(row["field_name"] or "")
        h = row["handle"]
        if (not m or decl.get(2) != (CAST, 576266545) or row["compatible_checksum"] is not None
                or (h, m[2]) not in ((4, SLOT), (8, POINT))
                or decl.get(h) != (m[2], 4228208913 if h == 4 else 2086392256)):
            raise WireError("charge_statistic")
        return payload.small(row, 8, "value_i64") if h == 4 else payload.transform(row)

    def decode(self, row):
        group, key = row["group_path"], row["field_name"]
        actor, obj = row["actor_net_guid"], row["object_net_guid"]
        active = self.actors.at(actor, row)
        if (self.build not in BUILDS or not same_coordinates(row, row)
                or not active or actor & 1 or active["class_path"] != ACTOR.get(group)
                or active["channel_index"] != row["channel_index"]):
            raise WireError("charge_actor")
        if group in COMPONENT:
            if not obj or obj == actor or obj & 1 or self.registry.get(obj) != (COMPONENT[group], actor):
                raise WireError("charge_component")
        elif obj is not None:
            raise WireError("charge_object")
        column = PROJECTIONS.get(key)
        if group == STATS:
            column = "value_i64" if row["handle"] == 4 else "value_str"
        check_typed_column(row, column, "charge_projection")
        if group == CACHE:
            return self._rpc(row)
        if group == STATS:
            return self._child(row)
        if group == ZONE and key in ("Owner", "Instigator"):
            return actor_ref(row, self.declared)
        h, crc = row["handle"], row["compatible_checksum"]
        if SCALARS.get((group, key)) != (h, crc) or self.declared.get(group, {}).get(h) != (key, crc):
            raise WireError("charge_property")
        if key == LOCATION:
            return payload.transform(row)
        if key == "CooldownActive":
            return bool(payload.small(row, 1, "value_bool"))
        if key == "AuthResourceAmount":
            return payload.scalar(row, "<i", "value_i64")
        return payload.scalar(row, "<d" if key == "StartTimeStamp" else "<f", "value_f64")
