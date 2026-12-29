"""Declaration-checked scalar properties and individual RPC arguments.

Use declarations from the same stream or checkpoint. References are local
numeric observations. Subject-shaped data is validated and discarded.
"""
from __future__ import annotations

from typing import NamedTuple

from checksum_model import compatible_checksum
from reflection_enums import status
from reflection_schema import Binding, bindings, resolve
from reflection_values import decode
from validate_type_evidence import exported_matches
from wire_bits import WireError, check_typed_column, same_number, vector_text_matches

_FLOAT_CONFIG = compatible_checksum("GameFeatureFloatConfigValues", "float", 30)
_PROJECTILES = {
    "/Game/Characters/Paprika/S0/Ability_E/Ability_Paprika_E_RedirectPull.Ability_Paprika_E_RedirectPull_C":
        "redirect_pull_projectile",
    "/Game/Characters/Paprika/S0/Ability_Q/Ability_Paprika_Q_RedirectFlash.Ability_Paprika_Q_RedirectFlash_C":
        "redirect_flash_projectile",
}
_LINKS = {3530381729: "pulled_equippable", 1702104533: "spawned_blast",
          570240597: "proxy_manager", 1902105441: "trail_manager"}
_BGRA = (
    "/Game/GameModes/Bomb/BombPlayerState.BombPlayerState_C",
    "/Game/GameModes/_Development/Swiftplay_EndOfRoundCredits/"
    "Swiftplay_EoRCredits_PlayerState.Swiftplay_EoRCredits_PlayerState_C",
)
_RGBA = (
    "/Game/Environment/Breakables/Rockman/BP_Breakable_Simple_Rockman.BP_Breakable_Simple_Rockman_C",
    "/Game/Environment/Rook/VFX/Breakables/"
    "BP_Breakable_Simple_Saltman_Helmet.BP_Breakable_Simple_Saltman_Helmet_C",
)
_CHANNELS = {"B": "blue", "G": "green", "R": "red", "A": "alpha"}


class ColorWrite(NamedTuple):
    first_handle: int
    channel: str
    value: int | float


class TeamScoreWrite(NamedTuple):
    member: str
    value: int


class LossStreakWrite(NamedTuple):
    member: str
    value: int


class AbilityReference(NamedTuple):
    kind: str
    net_guid: int


class ScalarUpdate(NamedTuple):
    binding: Binding
    value: object

    def feature_float(self):
        """Static configuration index and raw float. The live handle is separate."""
        return (30, self.value) if self.binding.checksum == _FLOAT_CONFIG else None

    def team_score(self):
        """One counter on this team-state actor. No companion value is implied."""
        name = {1645329855: "wins", 438473869: "points"}.get(self.binding.checksum)
        return TeamScoreWrite(name, self.value) if name else None

    def loss_streak(self):
        name = {1863385026: "count", 22256526: "team"}.get(self.binding.checksum)
        return LossStreakWrite(name, self.value) if name else None

    def ability_reference(self):
        """A raw link, including explicit clears. No target lifetime is inferred."""
        crc = self.binding.checksum
        name = _PROJECTILES.get(self.binding.receiver) if crc == 1148466504 else _LINKS.get(crc)
        return AbilityReference(name, self.value) if name else None

    def color_channel(self):
        """Group handle and explicit channel. Byte and float values retain their types."""
        b = self.binding
        if b.name not in _CHANNELS:
            return None
        if b.kind == "code8" and b.receiver in _BGRA:
            order = "BGRA"
        elif b.kind == "f32" and b.receiver in _RGBA:
            order = "RGBA"
        else:
            return None
        return ColorWrite(b.handle - order.index(b.name), _CHANNELS[b.name], self.value)


def scalar_bindings(build, checksum, *, saved):
    """Measured candidates. Always verify the live row before consuming a value."""
    return bindings("properties", build, checksum, saved=saved)


def _projection(row, kind, value):
    reason = "scalar_projection"
    if kind in ("ref", "packed", "i32", "u32", "i64") or kind.startswith("code"):
        check_typed_column(row, "value_i64", reason, expected=value)
    elif kind == "flag":
        check_typed_column(row, "value_bool", reason, expected=value)
    elif kind in ("f32", "f64"):
        check_typed_column(row, "value_f64", reason)
        if row["value_f64"] is not None and not same_number(row["value_f64"], value):
            raise WireError(reason)
    elif kind in ("string", "tagged"):
        check_typed_column(row, "value_str", reason, expected=value)
    elif kind == "name":
        name = str(value.index) if value.index is not None else value.text
        if value.number:
            name += f"_{value.number - 1}"
        check_typed_column(row, "value_str", reason, expected=name)
    elif kind == "rotation":
        check_typed_column(row, "value_str", reason)
        if row["value_str"] is not None and not exported_matches("RotationShort", row["value_str"], value):
            raise WireError(reason)
    elif kind in ("vector", "text") or kind.startswith("quant"):
        check_typed_column(row, "value_str", reason)
        shown = row["value_str"]
        if shown is not None:
            matches = (exported_matches("FTextTree", shown, value) if kind == "text"
                       else vector_text_matches(shown, value))
            if not matches:
                raise WireError(reason)
    else:
        check_typed_column(row, None, reason)


def scalar(row, build, declarations, *, saved):
    """Return a ScalarUpdate, None for unrelated rows, or raise WireError on drift."""
    binding = resolve("properties", row, build, declarations, saved=saved)
    if binding is None:
        return None
    enum = status(row, build, declarations, saved=saved)
    if enum is not None:
        return ScalarUpdate(binding, enum[1])
    value = decode(binding.kind, row["raw_bits"], row["bit_count"])
    _projection(row, binding.kind, value)
    return ScalarUpdate(binding, value)


def scalars(records, build, declarations, *, saved):
    """Yield physical ordinals and writes. A selected refusal raises WireError."""
    for ordinal, row in enumerate(records):
        update = scalar(row, build, declarations, saved=saved)
        if update is not None:
            yield ordinal, update
