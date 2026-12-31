"""Checkpoint corroboration of measured map targeting and teleport commands."""
from __future__ import annotations

from collections import defaultdict

from ..wire import FIELD_IDENTITY, InputError, WireError, is_u32, raw_hex
from . import recovered_rpcs as rpc
from .combat_abilities import check_command
from .export_scan import RELEASE_PREFIX, SAMPLED_26, character_asset
from .parameters import CACHE
from .replication_schema import main_declarations, registries
from .table_delta import check_call

COMPONENT = rpc.SHOOTER + "MapTargetingStateComponent"
GROUP = COMPONENT + CACHE
MAP = "MapTargetingState"
TELEPORT = "ChooseTeleportSpot_StateComponent"
RECEIVERS = {MAP: character_asset("States/StateComponent_RangeLimited_MultiMapTargeting"),
             TELEPORT: character_asset("States/ChooseMapLocationOnNavMesh_StateComponent")}
CLASSES = {
    MAP: {"Ability_Smonk_E_MapTargetSmokeV2_C", "Ability_Smonk_E_PostDeath_C",
          "Ability_Cashew_E_Airstrike_C", "Ability_Cashew_X_Airstrike_C"},
    TELEPORT: {"Ability_Wraith_X_GlobalTeleport_C"},
}
CLOSE = rpc.Function("ClientMapClosed", 1788383080)
MULTI = rpc.Function("MulticastRespondToValidMapClick", 963423239, COMPONENT,
                     ((0, "WorldLocation", 2052180909),), ((1, "WorldLocation", 3965480401),))
SINGLE = rpc.Function("MulticastRespondToValidSingleMapClick", 3690958569, COMPONENT,
                      ((0, "ClickedLocation", 975869058),))
CLEAR = rpc.Function("MulticastClearClickedLocations", 3019433521, COMPONENT, ((0, "bShouldPlayFXC", 3845285),),
                     optional=(0,))
STOP = rpc.Function("MulticastStopClickedLocationsFXCs", 1508343430)
LAYOUTS = {6: {0: CLOSE, 2: MULTI}, 12: {0: CLOSE, 1: CLEAR, 3: MULTI, 4: SINGLE, 5: STOP}}
CHECKPOINT_GROUPS = {
    rpc.SHOOTER + "TrapComponent", rpc.SHOOTER + "TrapComponent:MulticastTransitionToState",
    "/Game/Audio/Core/AmbientAudio.AmbientAudio_C:MulticastPlayAmbientAudio",
    "/Game/Audio/Aud_Blueprints/Aud_AmbientAudio/Breeze/AmbientAudio_Breeze_Def_Pipe."
    "AmbientAudio_Breeze_Def_Pipe_C:PlayAmbientAudio",
    "/Game/Environment/Plummet/Blueprints/GymControlPanel.GymControlPanel_C", rpc.SHOOTER + "UsableComponent",
    "/Game/Interactable/TimedDoorEvac.TimedDoorEvac_C", "/Game/Blueprint/SoundBarrier.SoundBarrier_C",
    "/Game/VFX/Blueprint/BP_Pot_3.BP_Pot_3_C", "/Game/VFX/Blueprint/BP_Destructible_BASE.BP_Destructible_BASE_C",
    "/Game/Blueprint/SoundBarrier.SoundBarrier_C:ClientOnGameplayActiveChanged",
    character_asset("Mage/S0/Ability_X/GameObject_Mage_X_TidalWave_Chunk") + ":MulticastInitialize",
}


def _value(name, bits):
    if name == "ClickedLocation":
        return rpc.number(bits, "ddd")
    if name == "bShouldPlayFXC":
        if not bits.read(1):
            raise WireError("unmeasured_flag")
        return True
    size = bits.packed()
    if size not in (1, 2):
        raise WireError("array_count")
    values = []
    for _ in bits.array_indices(size):
        declared = rpc.members(bits)
        if declared.keys() != {1}:
            raise WireError("array_members")
        values.append(rpc.number(declared[1], "ddd"))
        declared[1].finish()
    return values


class Recovery:
    def __init__(self, source):
        sizes = defaultdict(set)
        for _, row in source.records("checkpoint_export_groups", ("group_path", "declared_slots"), text=("group_path",)):
            path = row["group_path"]
            if not isinstance(path, str):
                raise InputError("checkpoint declaration has null group_path or invalid label")
            if path.endswith(CACHE) or path in CHECKPOINT_GROUPS:
                if not is_u32(row["declared_slots"]):
                    raise InputError("invalid checkpoint declared_slots")
                sizes[path].add(row["declared_slots"])
        self.schema = rpc.Schema(source.build, main_declarations(source.info), sizes)
        registry, classes = registries(source)
        self.registry, self.classes = registry[None], classes[None]

    def _call(self, row, path):
        rpc.check_field(row, "value_str", "route_identity")
        if row["field_name"] != rpc.UNRESOLVED or row["handle"] != 0xffffffff or row["compatible_checksum"] is not None:
            raise WireError("route_identity")
        actor, obj, label = row["actor_net_guid"], row["object_net_guid"], row["group_path"]
        if not obj or not actor or obj == actor or self.registry.get(obj) != (label, actor):
            raise WireError("component_identity")
        if not path or path.rsplit(".", 1)[-1] not in CLASSES[label]:
            raise WireError("actor_class")
        build = self.schema.build
        if build not in SAMPLED_26 or label == MAP and build == RELEASE_PREFIX + "12.05":
            raise WireError("unvalidated_build")
        slots = 6 if build <= RELEASE_PREFIX + "12.04" else 12
        result = rpc.call(row, self.schema, RECEIVERS[label], slots, LAYOUTS[slots], _value)
        if result["function"] in (CLOSE.name, CLEAR.name, STOP.name):
            check_call(row, result, "route_identity")
        elif result["function"] in (MULTI.name, SINGLE.name):
            check_command(row, result, "route_identity")
        elif row.get("value_str") is not None:
            raise WireError("route_identity")
        return result

    def observe(self, i, row):
        path = self.classes.get(row["actor_net_guid"])
        result = dict(physical_row_ordinal=i, identity={k: row[k] for k in FIELD_IDENTITY}, actor_class=path,
                      raw_bits_hex=raw_hex(row["raw_bits"]), call=None, state_observation=None)
        try:
            result.update(call=self._call(row, path), status="decoded")
        except WireError as exc:
            result["status"] = str(exc)
        return result
