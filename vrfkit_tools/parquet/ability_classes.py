"""Exact review labels take precedence over the conservative leaf classifiers."""
from __future__ import annotations

from types import MappingProxyType
from typing import NamedTuple

from ._blueprints import BINDINGS
from .export_scan import character_asset


class AbilityClass(NamedTuple):
    ability_slot: str
    actor_category: str
    ability_name: str
    effect_type: str | None


def ability_segment(class_path: str) -> str | None:
    parts = class_path.split("/")
    if (parts[:3] != ["", "Game", "Characters"] or len(parts) < 6
            or parts[3].startswith("_") or "" in parts[3:]):
        return None
    for segment in parts[4:-1]:
        if segment.casefold() == "abilities" or segment.casefold().startswith("ability_"):
            return segment
    return None


def _labels():
    labels, bodies = {}, {}
    for (character, slot, name), assets in BINDINGS.items():
        bodies[character_asset(f"{character}/{character}_PC")] = character
        for package, category, family in assets:
            relative = f"{character}/{package}"
            path = "/Game/Characters/" + relative if "." in package else character_asset(relative)
            if path in labels:
                raise ValueError("duplicate blueprint binding")
            labels[path] = AbilityClass(slot, category, name, family)
    return MappingProxyType(labels), MappingProxyType(bodies)


ABILITY_CLASSES, CHARACTER_CLASSES = _labels()
