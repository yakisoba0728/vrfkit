"""Publish each observed round membership update with its original file ordinal."""
from __future__ import annotations

from ..parquet.events import event_rows, round_starts
from ..parquet.movement_evidence import Actors, checkpoint_registries
from ..parquet.player_identity import GAME
from ..parquet.reader import Export
from ..parquet.replication_schema import main_declarations, read_declarations, snapshot_index
from ..parquet.round_participants import Participants, selection
from ._model import Report


def build(source: Export, *, with_checkpoints=False) -> Report:
    starts = round_starts(event_rows(source))
    actors = {None: Actors.read(source)}
    labels = {}
    if with_checkpoints:
        scopes = read_declarations(source.root, source.info, GAME, labels=labels)
        declared = {k: index.members for k, index in scopes.items()}
        actors.update(checkpoint_registries(source.root, scopes.keys() - {None}, labels=labels)[1])
    else:
        declared = {None: main_declarations(source.info, paths=GAME)}
    history = Participants(source.info, starts, declared, actors)
    updates = []
    for saved in range(1 + with_checkpoints):
        for i, row in source.fields(checkpoint=bool(saved), mask=selection(source.build)):
            if saved:
                snapshot_index(row, labels)
            updates.append(history.observe(i, row, snapshot=bool(saved)))
    metadata = dict(rejection_reasons=history.reasons, with_checkpoints=with_checkpoints)
    return Report(dict(updates=updates), history.finish(), metadata, problems=tuple(sorted(history.reasons)))
