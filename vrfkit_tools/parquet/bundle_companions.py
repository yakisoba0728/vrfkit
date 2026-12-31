"""Valplay v2 wire windows for the additional measured main-stream declarations."""
from __future__ import annotations

import math
import struct
from collections import defaultdict
from functools import cache

from ..core.builds import CNC, GAME_STATES, SHOOTER
from ..core.privacy import RELEASE_PREFIX
from ..wire import WireError, exact_ref, valid_window
from ..wire.decode import decode_exact
from .table_delta import check_json


@cache
def bindings(build):
    """Restrict each extension to its receiver, slot, checksum and release."""
    version = build.removeprefix(RELEASE_PREFIX)
    rules = defaultdict(dict)

    def add(name, group, handle, crc, versions, kind="enum"):
        if version in versions.split():
            rules[name][group, handle, crc] = kind

    add("EquipSpeedOverride", SHOOTER + "ReadyingStateComponent", 4, 2657460252, "12.09 13.01 13.05 13.10 13.11")
    add("AuthCurrentState", SHOOTER + "TrapComponent", 2, 419838340,
        "11.07 11.09 12.01 12.04 13.01 13.02 13.04 13.05 13.10 13.11")
    add("SpeedUnit", SHOOTER + "SplineMovementComponent", 6, 1264531017, "11.06 12.07 13.01 13.02 13.04 13.05 13.06 13.11")
    add("NewGamePhase", "/Game/Blueprint/SoundBarrier.SoundBarrier_C", 15, 3610393292, "12.05")
    equip = "/Game/Characters/States/Contexts/EquipRequestTransitionContext.EquipRequestTransitionContext_C"
    first = 0 if version == "11.06" else 1
    releases = "11.06 12.00 12.02 12.09 13.02 13.04 13.05 13.10 13.11 china-13.11"
    add("EquipSpeed", equip, first, 3720275287, releases)
    add("TargetSlot", equip, first + 1, 1595458491, releases + " 13.06")
    window = "/Game/Interactable/WindowShield.WindowShield_C" + CNC
    for name, crc in (("NewState", 3444119641), ("OldState", 3282858577)):
        add("UpdateNavLinks." + name, window, 4, crc, "11.06 13.01 13.02 13.05 13.06 13.11")
    rift = "/Game/Characters/Rift/Global/Comp_Rift_X_RiftTracker.Comp_Rift_X_RiftTracker_C" + CNC
    for name, crc in (("NewRefeshTime", 3019889415), ("TotalRefreshTime", 4007466311)):
        add("MultiCastStartTimer." + name, rift, 1, crc, "11.10 12.07 12.09 13.01 13.04 13.05 13.10 13.11", "f64")

    # Downed events use the same two enum signatures on a different receiver.
    # Their RegionalDamage parameters are published as integers.
    for state, base, point in (
        (GAME_STATES[0], "11.10 12.00 12.08 13.06 13.10", "11.10 12.00 12.01 12.08 13.06 13.10"),
        (GAME_STATES[1], "13.01 13.02 13.04 13.05 13.10 13.11 china-13.11", "13.01 13.02 13.04 13.05 13.10 13.11"),
    ):
        add("MulticastReceivePlayerTemporaryDeathEvent_Base.RegionalDamage", state + CNC, 21, 1114084337, base)
        add("MulticastReceivePlayerTemporaryDeathEvent_Point.RegionalDamage", state + CNC, 22, 603356211, point)

    add("DownedTimerState", SHOOTER + "DownedComponent", 2, 3603434984, "13.02 13.04 13.05 13.06 13.10 13.11")
    add("MatchTimeoutState", GAME_STATES[0], 73, 1899373293, "13.02")
    add("MatchTimeoutState", GAME_STATES[0], 74, 1899373293, "13.04 13.05")
    for group, versions in (
        ("Surrender/SurrenderVote.SurrenderVote_C", "11.08 11.11 12.01 12.02 12.04 12.07 12.08 13.02 13.04 13.05 china-13.11"),
        ("Remake/RemakeVoteNew.RemakeVoteNew_C", "13.01 13.02 13.04 13.05"),
        ("DrawVote/Vote_Draw_Round1.Vote_Draw_Round1_C", "12.04 13.01 13.02 13.04 13.05 13.11"),
        ("DrawVote/Vote_Draw_Round2.Vote_Draw_Round2_C", "12.04 13.01 13.02 13.05 13.11"),
        ("DrawVote/Vote_Draw_Round3.Vote_Draw_Round3_C", "12.04 13.01 13.02 13.05"),
        ("TimeoutVote.TimeoutVote_C", "13.02 13.04 13.05"),
    ):
        add("CurrentState", "/Game/Voting/" + group, 15, 299573704, versions)
    for component, kind in (("GhostInputModifier", "bool"), ("CharacterChangeModifier", "text")):
        path = f"/Game/GameModes/Modifiers/{component}.{component}_C" + CNC
        add("ClientNotifyValueChanged._h0", path, 0, None, "13.01", "caller")
        add("ClientNotifyValueChanged._h1", path, 0, None, "13.01", kind)
    return dict(rules)


def check(kind, catalog, crc, value, raw, width):
    """Reject a contradictory companion before selecting the original blob."""
    if kind == "enum":
        spec = catalog.enums[crc]
        valid = (type(value) is int and value in spec.observed and valid_window(raw, width, spec.width)
                 and raw[0] == value)
    elif kind == "f64":
        valid = (type(value) is float and math.isfinite(value) and valid_window(raw, width, 64)
                 and struct.pack("<d", value) == raw)
    elif kind == "caller":
        valid = (type(value) is int and value > 0 and not value & 1 and valid_window(raw, width, 8)
                 and exact_ref(raw, width) == value)
    elif kind == "bool":
        valid = type(value) is bool and valid_window(raw, width, 1) and raw[0] == value
    elif kind == "text" and width in (689, 713) and valid_window(raw, width):
        tree = decode_exact(raw, width, "FTextTree")
        check_json({"value_str": value}, lambda: tree, "modifier_text")
        valid = tree["history"] == 11 and tree["flags"] == 0
    else:
        valid = False
    if not valid:
        raise WireError("bundle_companion")
