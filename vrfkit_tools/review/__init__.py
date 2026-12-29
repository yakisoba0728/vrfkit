"""Public review checks. Importing the validator never loads Arrow or the bridge."""

from __future__ import annotations

from importlib import import_module
from typing import TYPE_CHECKING, Any

from .models import (
    AUTO,
    FAMILIES,
    SPATIAL,
    V1_16,
    V1_20_BRIDGE,
    Bundle,
    Coverage,
    Invalid,
    Mode,
    Observation,
    Profile,
    PublicText,
    ReviewResult,
)

if TYPE_CHECKING:
    from .codec import load_bundle, load_receipt, round_trip
    from .controls import check_exports, check_producer, main_control
    from .projection import observations, project_gameplay_text
    from .validation import read_review, validate_review

__all__ = [
    "AUTO",
    "FAMILIES",
    "SPATIAL",
    "V1_16",
    "V1_20_BRIDGE",
    "Bundle",
    "Coverage",
    "Invalid",
    "Mode",
    "Observation",
    "Profile",
    "PublicText",
    "ReviewResult",
    "check_exports",
    "check_producer",
    "load_bundle",
    "load_receipt",
    "main_control",
    "observations",
    "project_gameplay_text",
    "read_review",
    "round_trip",
    "validate_review",
]

_MODULES = {
    "load_bundle": "codec",
    "load_receipt": "codec",
    "round_trip": "codec",
    "check_exports": "controls",
    "check_producer": "controls",
    "main_control": "controls",
    "observations": "projection",
    "project_gameplay_text": "projection",
    "read_review": "validation",
    "validate_review": "validation",
}


def __getattr__(name: str) -> Any:
    if name not in _MODULES:
        raise AttributeError(name)
    obj = getattr(import_module("." + _MODULES[name], __name__), name)
    globals()[name] = obj
    return obj


def __dir__() -> list[str]:
    return sorted(set(globals()).union(__all__))
