"""Bomb event coordinates and the independent sources of plant site evidence."""
from __future__ import annotations

import re
from collections import Counter

from ..core.economy_projection import check_omitted
from ..wire import VALUE_COLUMNS, WireError, valid_window
from .export_scan import character_asset
from .reader import match_labels
from .table_delta import check_json

BOMB = "/Game/GameModes/Bomb/TimedBomb.TimedBomb_C"
EVENTS = "/Game/GameModes/Components/Comp_BombEvents.Comp_BombEvents_C"
CACHE = EVENTS + "_ClassNetCache"
BOT = character_asset("AggroBot/S0/Ability_Q/Pawn_Aggrobot_SeekerNade")
BEGIN = "BombPlantStartRPC"
PLANT = "BombPlantedRPC"
CANCEL = "BombPlantCancelRPC"
START = "BombDefuseStartRPC"
HALF = "BombDefuseCheckpointReachedRPC"
STOP = "BombDefuseStopRPC"
DONE = "BombDefusedRPC"
EXPLODE = "BombExplodedRPC"
PICKUP, DROP = "BombPickedUpRPC", "BombDroppedRPC"
PLANTER_KILLED = "BombPlanterKilledRPC"
CARRIER_KILLED = "BombCarrierKilledRPC"
DEFUSER_KILLED = "BombDefuserKilledRPC"
SITE = "PlantedAtSite"
STATE = "BombDefuseState"
DEFUSER = "CurrentDefuser"
SECTION = "CurrentDefuseSection"
PROGRESS = "DefuseProgress"
FLAG = "BombHasBeenDefused"
SITE_EFFECT = "MulticastActivateBombSiteEffects.BombLocation"
SITE_LETTERS = dict(enumerate("ABC"))


def call_key(row):
    return (row.get("actor_net_guid"), row.get("object_net_guid"), row.get("packet_id"),
            row.get("time_ms"), row.get("channel_index"), row.get("group_path"))


def scoped_call(key) -> bool:
    actor, component, packet, _, _, group = key
    return bool(actor and component and actor != component and packet is not None and group == CACHE)


def empty_parameters(row) -> bool:
    if not valid_window(row.get("raw_bits"), row.get("bit_count"), 9) or row["raw_bits"] != bytes(2):
        return False
    if row.get("value_str") is None:
        return all(row.get(k) is None for k in VALUE_COLUMNS)

    label = row.get("field_name")
    if label == "MulticastBeep":
        try:
            check_omitted(row, "beep_projection")
        except WireError:
            return False
        return True
    if label not in (CANCEL, EXPLODE) or row.get("group_path") != CACHE or row.get("compatible_checksum") is not None:
        return False
    # Some spike reports select only the property columns, without the handle.
    if "handle" in row and (type(row["handle"]) is not int or row["handle"] != (9 if label == CANCEL else 7)):
        return False
    try:
        check_json(row, lambda: dict(method=label, body="omitted", arguments=[]), "empty_parameters")
    except WireError:
        return False
    return True


def bomb_destinations(source, counts: Counter, key: str, *, optional=False):
    select = match_labels("path", prefixes=("BombDestination_",))
    names, conflicts = source.names(select=select, optional=optional)
    counts[key] += len(conflicts)
    return {guid: (match[1] if (match := re.match("BombDestination_([A-Z])", name)) else None, name)
            for guid, name in names.items()}


def plant_site_evidence(prop, rpc, destination, *, planted, complete, unreadable, ambiguous=False):
    """Only an intact invocation can make omission an implicit A."""
    observed = None
    if ambiguous:
        reason = "ambiguous"
    elif prop is not None and rpc is not None and prop != rpc:
        reason = "conflict"
    elif prop is not None or rpc is not None:
        observed = rpc if prop is None else prop
        reason = "rpc" if prop is None else "property" if rpc is None else "both"
    elif unreadable:
        reason = "unreadable"
    elif complete:
        reason = "omitted"
    else:
        reason = "incomplete" if planted else None
    site = 0 if reason == "omitted" else observed
    agrees = SITE_LETTERS.get(site) == destination if destination and site is not None else None
    return site, dict(observed_site_index=observed, site_source=reason,
                      destination_site=destination, site_agrees_with_destination=agrees)


_SITE = ("PlantSite", 2721616182)
_PLANTER = ("Planter", 3204108415)
_DEFUSER = ("Defuser", 1324040165)
ARGS = {
    PLANT: (("PlantLocation", 2873175244), ("BombPlanter", 2737763130), _SITE),
    BEGIN: (_PLANTER, _SITE), CANCEL: (_SITE,), EXPLODE: (_SITE,), START: (_DEFUSER,),
    HALF: (_DEFUSER, ("CheckpointNumber", 4019761052), ("Progress", 1974666688)),
    DONE: (("DefusingCharacter", 2403630779),), CARRIER_KILLED: (("OldCarrier", 3650253119),),
    PLANTER_KILLED: (_PLANTER,), DEFUSER_KILLED: (("ShooterCharacter", 3160740819),),
    PICKUP: (("NewBombHolder", 143321527),), DROP: (("OldBombHolder", 2540096549),),
}
