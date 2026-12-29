"""Local export and evidence-intake services."""

from __future__ import annotations

from importlib import import_module
from typing import TYPE_CHECKING, Any

from .export_replays import BatchOptions, BatchResult, Scope, export_replays

if TYPE_CHECKING:
    from .mode import (
        GameMode,
        ModeReport,
        ModeVerdict,
        Refusal,
        inspect_mode,
        verify_mode,
    )
    from .patch import (
        DriftMatrix,
        PatchReport,
        compare_patch,
        patch_drift,
        patch_drift_matrix,
        patch_onboard,
    )

__all__ = [
    "BatchOptions",
    "BatchResult",
    "DriftMatrix",
    "GameMode",
    "ModeReport",
    "ModeVerdict",
    "PatchReport",
    "Refusal",
    "Scope",
    "compare_patch",
    "export_replays",
    "inspect_mode",
    "patch_drift",
    "patch_drift_matrix",
    "patch_onboard",
    "verify_mode",
]

_MODULES = {
    "GameMode": "mode",
    "ModeReport": "mode",
    "ModeVerdict": "mode",
    "Refusal": "mode",
    "inspect_mode": "mode",
    "verify_mode": "mode",
    "DriftMatrix": "patch",
    "PatchReport": "patch",
    "compare_patch": "patch",
    "patch_drift": "patch",
    "patch_drift_matrix": "patch",
    "patch_onboard": "patch",
}


def __getattr__(name: str) -> Any:
    if name not in _MODULES:
        raise AttributeError(name)
    obj = getattr(import_module("." + _MODULES[name], __name__), name)
    globals()[name] = obj
    return obj


def __dir__() -> list[str]:
    return sorted(set(globals()).union(__all__))
