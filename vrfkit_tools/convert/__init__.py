"""Reversible table export and valplay bundle conversion."""
from typing import TYPE_CHECKING

from .jsonl import export_jsonl

if TYPE_CHECKING:
    from .valplay import valplay_bundle

__all__ = ("export_jsonl", "valplay_bundle")


def __getattr__(name: str):
    if name != "valplay_bundle":
        raise AttributeError(name)
    from .valplay import valplay_bundle

    globals()[name] = valplay_bundle
    return valplay_bundle


def __dir__():
    return sorted(set(globals()).union(__all__))
