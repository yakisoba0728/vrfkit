"""Keep the wire representation of field families introduced after Valplay v2."""
from __future__ import annotations

from collections import defaultdict
from functools import cache
import re

from ..core.catalog import CatalogUnavailable, load_catalog
from ..core.requirements import receiver
from . import bundle_companions
from ._catalog import BUILDS
from .reflection_schema import measured, parameter_name, rows

# The packaged catalog describes the current overlay. These scoped entries
# originally fell through to the wire blob (including the explicit Raw route).
_SCOPED = {
    "200": 2250887200, "B": 2260609057, "GameStateHUDConfig": 1566030155,
    "LocalDisplayRemainingTime": 1539086331, "MulticastAddSmokeScreenPoint.249": 177696787,
    "MulticastBeep.BombTickState": 1266963872, "MulticastEndRound.Type": 3239582843,
    "MulticastEnterPlayspace.NewPlayspace": 2470654279, "MulticastSetTimerDuration.NewDuration": 4069010149,
    "MulticastStopContinuousEffect.StopEffectType": 2591136279, "MulticastTransitionToState.NewState": 1194457553,
    "PlayDoorSounds.New State": 330103867, "PlayDoorSounds.Old State": 1474932876, "PlayDoorSounds.isMoveTo": 323528737,
    "Points": 438473869, "Reset Segment.NewLocation": 1845417484, "Subequippable": 3069725431,
    "Trigger Zone Warning.DistanceRemaining": 2765052769, "UpdateHalosEvent.CommActionEnum": 2753932650,
    "Wins": 1645329855, "bIsStoreEnabled": 2088896265,
}
_SPECIAL = ("MeleeImpact", "ZoomTransition", "ZoomCooldown", "VoiceEvent", "VoicePriority", "TripWire",
            "EntranceResults", "ExitResults", "LastRevealSource")
_ASSISTS = re.compile(r"KillData\[[0-9]+\]\.AssistingPlayers\Z")


@cache
def _catalog():
    try:
        return load_catalog()
    except CatalogUnavailable:
        # Standalone conversions can run without a packaged route catalog.
        return None


@cache
def _bindings(build):
    catalog = _catalog()
    rules = defaultdict(set)
    if catalog is None:
        return rules
    for table in ("properties", "analytics", "arrays"):
        for crc, name, _, group, _, h, _, _, parameters, slot, _, coverage in rows(table):
            if not measured(coverage, build, False):
                continue
            checksum, handle = int(crc), int(h)
            declaration, index, label = group, handle, name
            if parameters != "-":
                declaration, index, label = parameters, int(slot), name.partition(".")[2]
                # The effect reader already emitted these arrays in v2.
                if label in ("FloatValues", "ObjectValues", "VectorValues"):
                    continue
            kind, origin = catalog.resolve(declaration, label, index, checksum)
            if kind in (None, "Raw", "Skip") or origin == "scoped" and _SCOPED.get(name) == checksum:
                rules[name].add((group, handle, checksum))
    arguments = defaultdict(list)
    for label, path, crc in catalog.scoped:
        name = path.partition(":")[2] + "." + label
        if _SCOPED.get(name) == crc:
            arguments[path].append((name, crc))
    for fn, group, h, _, _, _, params, _, shape, coverage in rows("methods"):
        if not measured(coverage, build, False):
            continue
        if shape == "omitted":
            rules[fn].add((group, int(h), None))
        for name, crc in arguments.get(params, ()):
            rules[name].add((group, int(h), crc))

    profiles = catalog.profiles(build)
    for name in _SPECIAL:
        route = profiles.get(name)
        if not route or not route.enabled:
            continue
        for _, declarations in route.choices():
            for field in declarations:
                if field.kind == "property" and (name != "LastRevealSource" or field.name == name):
                    rules[field.name].add((field.group, field.handle, field.crc))
                elif field.kind == "function":
                    for part in declarations:
                        if part.kind == "parameter":
                            rules[field.name + "." + part.name].add((field.group, field.handle, part.crc))
    for name, group, handle in (
        ("MulticastBeep.BombTickState", "/Game/GameModes/Bomb/TimedBomb.TimedBomb_C_ClassNetCache", 1),
        ("MulticastStopContinuousEffect.StopEffectType", "/Script/ShooterGame.EffectManagerComponent_ClassNetCache", 2),
    ):
        rules[name].add((group, handle, _SCOPED[name]))
    rules["__vrfkit_unparsed_rep_layout_tail__"].add(("/Script/DynamicVolume.GroundVolumeComponent", 0, None))
    rules["KillData[].AssistingPlayers"].add(("/Script/ShooterGame.PlayerMatchStatsComponent", 6, None))
    return rules


def restore(batch, paths, indexes, labels, entries, values, missing, ambiguous, build):
    """Apply the v2 policy only to single-valued rows with a retained raw window."""
    import numpy as np

    if build not in BUILDS or "compatible_checksum" not in batch.schema.names:
        return
    rules = _bindings(build)
    if not rules:
        return
    companions = bundle_companions.bindings(build)
    keys = []
    for label in labels:
        key = label
        if label and _ASSISTS.fullmatch(label):
            key = "KillData[].AssistingPlayers"
        elif label and len(label) > 32 and label[:-32] + "*" in rules:
            key = label[:-32] + "*"
        keys.append(key)
    selected = np.asarray([key in rules or key in companions for key in keys], dtype=bool)[entries]
    raw = batch["raw_bits"].is_valid().to_numpy(zero_copy_only=False)
    for i in np.flatnonzero(selected & raw & ~missing & ~ambiguous):
        key = keys[entries[i]]
        group = paths[indexes[i]]
        handle, crc = batch["handle"][i].as_py(), batch["compatible_checksum"][i].as_py()
        if key.endswith("*") and not parameter_name(labels[entries[i]].partition(".")[2], key.partition(".")[2], crc):
            continue
        binding = group, handle, crc
        kind = companions.get(key, {}).get(binding)
        if kind is not None:
            bundle_companions.check(kind, _catalog(), crc, values[i], batch["raw_bits"][i].as_py(),
                                    batch["bit_count"][i].as_py())
        elif not (binding in rules.get(key, ()) or
                  ("@voice", handle, crc) in rules.get(key, ()) and receiver("voice", group)):
            continue
        values[i], missing[i] = None, True
