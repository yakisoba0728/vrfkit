"""Packet windows, ordered row groups, and stable interleaving of event sources."""
from __future__ import annotations

from collections.abc import Callable
from dataclasses import dataclass
from typing import Any

from ..core.columnar import column_values
from ..core.economy_projection import companions
from ..wire import InputError, is_u32
from ._io import check_cancel
from .reader import plain, u32_column
from .replication_schema import declaration_groups

UNRESOLVED_CLASS_NET_CACHE_PAYLOAD_FIELD_NAME = "__vrfkit_unresolved_class_net_cache_payload__"
CLASS_NET_CACHE_SUFFIX = "_ClassNetCache"
FIELD_COLUMNS = ("time_ms", "packet_id", "channel_index", "actor_net_guid", "object_net_guid", "group_path",
                 "handle", "field_name", "bit_count", "raw_bits", "value_i64", "value_f64", "value_bool", "value_str")


def required_column(batch, name, source):
    if source != "movement" or name in ("time_ms", "packet_id", "character_net_guid"):
        return u32_column(batch, name, source=source)
    data = plain(batch[name])
    if data.null_count:
        raise InputError("null value in required movement column " + name)
    return data


def packed_key(high, low):
    import numpy as np

    return np.left_shift(high.astype(np.uint64), np.uint64(32)) | low.astype(np.uint64)


def _batches(source, columns, batch_size):
    n = 0
    for item in source.iter_batches(columns=list(columns), batch_size=batch_size, use_threads=False):
        check_cancel()
        n += len(item)
        if len(item):
            yield item
    if n != source.metadata.num_rows:
        raise InputError("packet scan row count differs from the metadata")


def packet_order(source, *, batch_size, times=None):
    """Assign packetless events by the largest eligible packet, even on clock regressions."""
    import numpy as np

    queries = np.asarray(times if times is not None else [], dtype=np.int64)
    order = np.argsort(queries, kind="stable")
    boundaries = queries[order]
    maxima = np.zeros(len(order) + 1, dtype=np.uint32)
    previous, monotone = -1, True
    label = "movement" if times is None else "fields"
    columns = ("packet_id",) if times is None else ("packet_id", "time_ms")
    for group in _batches(source, columns, batch_size):
        packets = required_column(group, "packet_id", label).to_numpy()
        if int(packets[0]) < previous or (packets[:-1] > packets[1:]).any():
            monotone = False
        previous = int(packets[-1])
        if len(boundaries):
            clock = required_column(group, "time_ms", label).to_numpy()
            np.maximum.at(maxima, np.searchsorted(boundaries, clock), packets)
    answers = np.empty_like(order)
    answers[order] = np.maximum.accumulate(maxima[:-1])
    return monotone, answers.tolist()


def packet_windows(source, columns, batch_size, ordered):
    """Hold only the open suffix when ordered. A shuffled file forms one window."""
    import numpy as np

    batches = _batches(source, columns, batch_size)
    if not ordered:
        yield batches, None
        return
    pending, previous = [], None
    for group in batches:
        ids = u32_column(group, "packet_id", source="packet").to_numpy()
        last = int(ids[-1])
        split = int(np.searchsorted(ids, last))
        if split:
            pending.append(group.slice(0, split))
            previous = int(ids[split - 1])
        if pending and previous != last:
            yield pending, previous
            pending = []
        pending.append(group.slice(split))
        previous = last
    yield pending, None


def first_parameters(info):
    initial, repeated = set(), set()
    if info.get("net_field_export_groups") is not None:
        for path, fields in declaration_groups(info, allow_missing_fields=True):
            _, colon, function = path.rpartition(":")
            if not colon or not function:
                continue
            for entry in fields:
                label, crc = entry.get("name"), entry.get("compatible_checksum")
                if isinstance(label, str) and is_u32(crc):
                    slot = entry.get("handle")
                    pool = initial if is_u32(slot) and slot == 0 else repeated
                    pool.add((function + "." + label, crc))
    return initial - repeated


@dataclass(frozen=True, slots=True)
class FieldColumns:
    n_rows: int
    time_ms: Any
    packet_id: Any
    actor: Any
    obj: Any
    channel: Any
    group_id: Any
    group_names: list
    handle: Any
    field_name: list
    checksums: Any
    bit_count: list
    raw_bits: list
    typed: list
    has_bool: bytearray
    multiple: bytearray
    class_net_cache: bytearray
    unresolved: bytearray
    named: bytearray
    flat_number: bytearray
    ordinary_calls: dict[str, tuple[str, str, bool]]


def _dictionary(data):
    import pyarrow as pa

    if pa.types.is_dictionary(data.type) and not data.dictionary.null_count:
        return data
    data = plain(data)
    if pa.types.is_null(data.type):
        data = data.cast(pa.string())
    return data.dictionary_encode()


def _typed(batch):
    import numpy as np
    import pyarrow as pa

    records = np.full(len(batch), None, dtype=object)
    counts = np.zeros(len(batch), dtype=np.uint8)
    for key in ("value_str", "value_bool", "value_f64", "value_i64"):
        data = batch[key]
        # Keep dictionary strings compressed until after the null selection.
        # A null word reached through a valid index must still count as absent.
        words = key == "value_str" and isinstance(data, pa.DictionaryArray) and not data.dictionary.null_count
        flat = data if words else plain(data)
        valid = flat.is_valid().to_numpy(zero_copy_only=False)
        if key == "value_bool":
            boolean = valid
        if key == "value_f64":
            numeric = valid
        if key == "value_i64":
            numeric = numeric | valid
        if valid.any():
            dense = flat.drop_null()
            records[valid] = (column_values(dense) if key == "value_str"
                              else dense.to_numpy(zero_copy_only=False).tolist())
            counts += valid
    # Valplay v2 publishes the original BitCount and Data for these rows.
    for i, _ in companions(batch, pa.array(counts != 0)):
        records[i], counts[i], numeric[i] = None, 0, False
    return records.tolist(), counts > 1, boolean & (counts != 0), numeric & (counts == 1), counts == 0


# Valplay v2 predates the optional table companions. Keep its original
# BitCount/Data objects, including for a sparse array with no child rows.
_ARES = "/Script/ShooterGame.AresAbilitySystemComponent"
_CASTS = "/Game/Characters/_Core/Comp_AbilityStatisticsReplicator.Comp_AbilityStatisticsReplicator_C"
_WIRE = {
    "ClientReplayReceiveInputEventProcessingCapture.InputEventData":
        ("/Game/Characters/_Core/BaseReplayController.BaseReplayController_C_ClassNetCache",),
    "ActiveGameplayEffects": (_ARES + CLASS_NET_CACHE_SUFFIX,),
    "_cnc_h1": ("AbilitiesAndBuffsComponent",),
    "__vrfkit_chained_cnc_h1__": (_ARES,),
    "__vrfkit_unparsed_rep_layout_tail__": (_ARES, "PatchVolume", "AbilitySystemComp"),
    "ServerActiveEffects": ("/Script/ShooterGame.EffectManagerComponent",),
    "AllPlayersObfuscatedPlayerInformation": ("/Script/ShooterGame.OwnerExclusivePlayerInfo",),
    "Rounds": ("/Game/GameModes/Bomb/Bomb_CombatReportComponent.Bomb_CombatReportComponent_C",),
    "AbilityCastsThisRound": (_CASTS,),
}
_WORDS = {
    "A": (2532819111, 2011439597, 1821125254, 1549545052, 3254042276),
    "B": (2485766016, 1966745290, 1850879393, 1585588603, 3274357123),
    "C": (2510043805, 1955584983, 1877463228, 1597494374, 3265217694),
    "D": (2442512846, 1887840388, 1810768879, 1530799925, 3331766221),
}


def _wire_receivers(label):
    if label and label.startswith("SelectedV2[") and label.endswith("].EquippableAttachments"):
        return ("/Script/ShooterGame.PersonalizationComponent",)
    if label and label.startswith("AbilityCastsThisRound[") and "].EffectLocations_43_" in label and label[-1] != "]":
        return (_CASTS,)
    return _WIRE.get(label)


def _restore_blobs(batch, paths, indexes, labels, entries, values, numbers, missing, ambiguous):
    import numpy as np

    receivers = [_wire_receivers(name) for name in labels]
    eligible = np.asarray([bool(groups) or name in _WORDS for name, groups in zip(labels, receivers)])[entries]
    valid = batch["raw_bits"].is_valid().to_numpy(zero_copy_only=False)
    checksums = batch["compatible_checksum"] if "compatible_checksum" in batch.schema.names else None
    for i in np.flatnonzero(eligible & valid & ~missing & ~ambiguous):
        key, path = entries[i], paths[indexes[i]]
        if receivers[key]:
            if path not in receivers[key] or not isinstance(values[i], str):
                continue
        elif (not path.startswith("/Game/Equippables/") or type(values[i]) is not int
              or checksums is None or checksums[i].as_py() not in _WORDS[labels[key]]):
            continue
        values[i], numbers[i], missing[i] = None, False, True


def load_fields(batches, group_index, *, build=None):
    from array import array
    import numpy as np
    import pyarrow as pa

    from .bundle_payloads import RAW_BLOB_PREFERRED, RAW_SOURCED_RPC_PARAMS
    from .bundle_wire import restore as restore_wire
    from .combat_abilities import restore_blobs as restore_combat_blobs
    from .final_tail import restore as restore_tail

    ids = {k: array("I") for k in ("time_ms", "packet_id", "channel_index", "actor_net_guid", "handle")}
    obj, groups, crc = array("q"), array("I"), array("q")
    names, sizes, raw, values = [], [], [], []
    multiple, has_bool, rpc, unresolved, present, flat = (bytearray() for _ in range(6))
    words, calls = {}, {}

    def classify(label):
        if not label:
            return False, False, False, False
        function, dot, param = label.partition(".")
        sourced = RAW_SOURCED_RPC_PARAMS.get(function)
        if sourced is None and "[" not in param:
            calls[label] = function, param if dot else function, bool(dot)
        wire = label in RAW_BLOB_PREFERRED or (sourced is not None and param in sourced)
        bare = not wire and not dot and "[" not in label and "]" not in label
        return label == UNRESOLVED_CLASS_NET_CACHE_PAYLOAD_FIELD_NAME, True, wire, bare

    for batch in batches:
        for name, dest in ids.items():
            dest.frombytes(memoryview(required_column(batch, name, "fields").to_numpy()).cast("B"))
        for name, dest in (("object_net_guid", obj), ("compatible_checksum", crc)):
            if name in batch.schema.names:
                column = u32_column(batch, name, source="fields", nullable=True).cast(pa.int64()).fill_null(-1)
                dest.frombytes(memoryview(column.to_numpy()).cast("B"))
        sizes.extend(column_values(u32_column(batch, "bit_count", source="fields", nullable=True)))

        table = _dictionary(batch["group_path"])
        if table.null_count:
            raise InputError("null bundle group path")
        paths = table.dictionary.to_pylist()
        indexes = table.indices.to_numpy()
        keys = np.array([group_index.setdefault(p, len(group_index)) for p in paths], dtype=np.uint32)
        groups.frombytes(keys[indexes].tobytes())
        rpc.extend(np.asarray([CLASS_NET_CACHE_SUFFIX in p for p in paths], dtype=bool)[indexes].tobytes())

        collapsed, ambiguous, boolean, numbers, missing = _typed(batch)
        multiple.extend(ambiguous.tobytes())
        labels = _dictionary(batch["field_name"])
        dictionary = [words.setdefault(x, x) for x in labels.dictionary.to_pylist()] + [None]
        entries = labels.indices.cast(pa.int64()).fill_null(-1).to_numpy()
        _restore_blobs(batch, paths, indexes, dictionary, entries, collapsed, numbers, missing, ambiguous)
        restore_combat_blobs(batch, paths, indexes, dictionary, entries, collapsed, numbers, missing, ambiguous)
        restore_tail(batch, paths, indexes, dictionary, entries, collapsed, missing, build)
        restore_wire(batch, paths, indexes, dictionary, entries, collapsed, missing, ambiguous, build)
        values.extend(collapsed)
        has_bool.extend((boolean & ~missing).tobytes())
        names.extend(np.asarray(dictionary, dtype=object)[entries].tolist())
        hidden, named, blobs, bare = np.asarray([classify(x) for x in dictionary], dtype=bool)[entries].T
        unresolved.extend(hidden.tobytes())
        present.extend(named.tobytes())
        flat.extend((numbers & bare & ~missing).tobytes())
        wanted = missing | blobs
        if wanted.all():
            raw.extend(batch["raw_bits"].to_pylist())
        elif wanted.any():
            selected = np.full(len(batch), None, dtype=object)
            selected[wanted] = batch["raw_bits"].filter(pa.array(wanted)).to_pylist()
            raw.extend(selected.tolist())
        else:
            raw.extend([None] * len(batch))
    return FieldColumns(len(names), ids["time_ms"], ids["packet_id"], ids["actor_net_guid"], obj,
                        ids["channel_index"], groups, list(group_index), ids["handle"], names, crc,
                        sizes, raw, values, has_bool, multiple, rpc, unresolved, present, flat, calls)


def _call_breaks(fields, indices, start, stop, first):
    """A repeated top-level field opens a call, including its preceding array children."""
    seen = set()
    parent = None
    for at in range(start, stop):
        row = indices[at]
        name = fields.field_name[row]
        if not name:
            parent = None
        elif "[" in name:
            owner = name.partition("[")[0]
            if owner != parent:
                parent, children = owner, at
        else:
            identity = name, fields.checksums[row] if fields.checksums else -1
            if identity in seen or (seen and identity in first):
                yield children if name == parent else at
                seen.clear()
            seen.add(identity)
            parent = None


class RowGroups:
    """Sorted indices and interval endpoints, ordered by each group's first physical row."""

    def __init__(self, rows, keys, *, rpc=None, first_parameters=()):
        import numpy as np

        perm = np.lexsort(tuple(reversed(keys)))
        self.rows = rows[perm]
        boundaries = np.zeros(len(rows), dtype=bool)
        if len(rows):
            boundaries[0] = True
            for key in keys:
                values = key[perm]
                boundaries[1:] |= values[1:] != values[:-1]
        starts = np.flatnonzero(boundaries)
        if rpc is not None and len(starts):
            ends = np.r_[starts[1:], len(rows)]
            lookup = memoryview(self.rows)
            multi = ends - starts > 1
            for start, stop in zip(starts[multi].tolist(), ends[multi].tolist(), strict=True):
                for split in _call_breaks(rpc, lookup, start, stop, first_parameters):
                    boundaries[split] = True
            starts = np.flatnonzero(boundaries)
        self.starts = starts
        self.order = np.argsort(self.rows[starts], kind="stable")
        self.begin = starts[self.order]
        self.end = np.r_[starts[1:], len(rows)][self.order]
        self.view = memoryview(self.rows)
        self._begin, self._end = memoryview(self.begin), memoryview(self.end)

    def __len__(self):
        return len(self.starts)

    def rows_of(self, slot):
        return self.view[self._begin[slot]:self._end[slot]].tolist()

    def first_rows(self):
        return self.rows[self.begin]

    def sizes(self):
        return self.end - self.begin

    def any_row(self, mask):
        import numpy as np

        return np.logical_or.reduceat(mask[self.rows], self.starts)[self.order]


def group_rows(cols: FieldColumns, first_parameters=()):
    import numpy as np

    hidden = np.frombuffer(cols.unresolved, bool)
    calls = np.frombuffer(cols.class_net_cache, bool)
    if len(cols.group_names) > 1 << 24:
        raise InputError("too many bundle groups")
    keys = [packed_key(np.asarray(cols.packet_id), np.asarray(cols.actor)),
            (np.asarray(cols.obj) + 1).astype(np.uint64) << np.uint64(24) | np.asarray(cols.group_id)]
    props, rpc = np.flatnonzero(~hidden & ~calls), np.flatnonzero(~hidden & calls)
    fields = RowGroups(props, [k[props] for k in keys])
    keys.extend((np.asarray(cols.handle), packed_key(np.asarray(cols.time_ms), np.asarray(cols.channel))))
    functions = RowGroups(rpc, [k[rpc] for k in keys], rpc=cols, first_parameters=first_parameters)
    return fields, functions, int(hidden.sum())


class EventPlan:
    """Callbacks in tie-break order. Large payloads are built only at write time."""

    def __init__(self):
        self.parts = []

    def add_source(self, build: Callable[[int], str], packets, times):
        import numpy as np

        if len(times) != len(packets):
            raise InputError("inconsistent event sort keys")
        if len(times):
            self.parts.append((build, np.asarray(packets, dtype=np.int64), np.asarray(times, dtype=np.int64)))

    def add_encoded(self, entries, through, counts=None):
        items, packets, times = [], [], []
        while entries and (through is None or entries[0][0] <= through):
            packet, time, body = entries.popleft()
            packets.append(packet)
            times.append(time)
            items.append(body)
        if counts is not None:
            counts.timeline_written += len(items)
        self.add_source(items.__getitem__, packets, times)


def write_events(plan, handle, previous_time):
    import numpy as np

    if not plan.parts:
        return 0, 0, previous_time
    functions, packets, times = zip(*plan.parts)
    marks = np.concatenate(times)
    order = np.lexsort((marks, np.concatenate(packets)))
    chronological = marks[order]
    regressions = int((chronological[1:] < chronological[:-1]).sum())
    regressions += int(previous_time is not None and chronological[0] < previous_time)
    lengths = np.asarray([len(group) for group in times])
    ids = np.repeat(np.arange(len(functions), dtype=np.uint8), lengths)
    offset = np.cumsum(lengths) - lengths
    for start in range(0, len(order), 4096):
        check_cancel()
        index = order[start:start + 4096]
        source = ids[index]
        slots = index - offset[source]
        lines = [functions[k](slot) for k, slot in zip(source.tolist(), slots.tolist(), strict=True)]
        handle.write("\n".join(lines) + "\n")
    return len(order), regressions, int(chronological[-1])
