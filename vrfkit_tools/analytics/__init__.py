"""Anonymous match, spatial and session projections."""

from __future__ import annotations

from importlib import import_module
from typing import TYPE_CHECKING, Any

from .models import (
    AggregateOptions,
    AggregateReport,
    Artifact,
    Card,
    CardFormat,
    DiffReport,
    InputKind,
    Language,
    MapOptions,
    MapReport,
    SessionManifest,
    SessionOptions,
    TableDestination,
    TableFormat,
    TableManifest,
    TacticalMatch,
    TacticalReport,
)

if TYPE_CHECKING:
    from . import tactics
    from .aggregate import aggregate_matches
    from .card import render_card, summary_card
    from .diff import replay_diff
    from .inputs import Match, load_match
    from .mechanics import analyze_match
    from .sensitivity import estimate_sensitivity
    from .session import SessionInput, publish_session
    from .spatial import Spatial, load_spatial, map_analytics, render_svg
    from .tables import export_tables
    from .tactical import tactical_metrics

__all__ = [
    "AggregateOptions",
    "AggregateReport",
    "Artifact",
    "Card",
    "CardFormat",
    "DiffReport",
    "InputKind",
    "Language",
    "MapOptions",
    "MapReport",
    "Match",
    "SessionInput",
    "SessionManifest",
    "SessionOptions",
    "Spatial",
    "TableDestination",
    "TableFormat",
    "TableManifest",
    "TacticalMatch",
    "TacticalReport",
    "aggregate_matches",
    "analyze_match",
    "estimate_sensitivity",
    "export_tables",
    "load_match",
    "load_spatial",
    "map_analytics",
    "publish_session",
    "render_card",
    "render_svg",
    "replay_diff",
    "summary_card",
    "tactical_metrics",
    "tactics",
]

_MODULES = {
    "aggregate_matches": "aggregate",
    "analyze_match": "mechanics",
    "estimate_sensitivity": "sensitivity",
    "render_card": "card",
    "summary_card": "card",
    "replay_diff": "diff",
    "Match": "inputs",
    "load_match": "inputs",
    "SessionInput": "session",
    "publish_session": "session",
    "Spatial": "spatial",
    "load_spatial": "spatial",
    "map_analytics": "spatial",
    "render_svg": "spatial",
    "export_tables": "tables",
    "tactical_metrics": "tactical",
}


def __getattr__(name: str) -> Any:
    if name == "tactics":
        return import_module(".tactics", __name__)
    if name not in _MODULES:
        raise AttributeError(name)
    obj = getattr(import_module("." + _MODULES[name], __name__), name)
    globals()[name] = obj
    return obj


def __dir__() -> list[str]:
    return sorted(set(globals()).union(__all__))
