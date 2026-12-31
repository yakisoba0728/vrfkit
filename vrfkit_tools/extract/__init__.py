"""Structured evidence views and the consolidated match report."""
from __future__ import annotations

from collections.abc import Callable
from threading import Event

from ..parquet._io import PathArg
from ._publish import Publication, write_view


def match_report(root: PathArg, *, out: PathArg, cancel: Event | Callable[[], bool] | None = None,
                 cancel_file: PathArg | None = None) -> Publication:
    """Publish the match report in a new directory unless cancellation is requested."""
    from ._match_report import publish
    return publish(root, out=out, cancel=cancel, cancel_file=cancel_file)


__all__ = ("Publication", "write_view", "match_report")
