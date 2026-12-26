"""Group complete packets and order adapter events without buffering the match."""

from __future__ import annotations

import array
from typing import NamedTuple

import numpy

from wire_bits import uint32_column


class FieldColumns(NamedTuple):
    """fields.parquet as one sequence per column (row iteration is slow).

    Keep unsigned export columns at four bytes per row. Indexing the arrays
    returns Python ints. Object IDs use signed 64-bit storage for the null
    sentinel -1. Group IDs index the shared group_names list.
    `raw_bits` holds bytes only on the rows whose blob a consumer can build
    and None elsewhere. `typed` holds the first populated value. `multiple`
    and `has_bool` preserve the original diagnostics and boolean name rule.
    `class_net_cache` is 1 on a row whose group_path contains `_ClassNetCache`."""

    n_rows: int
    time_ms: object
    packet_id: object
    actor: object
    obj: object
    channel: object
    group_id: object
    group_names: list
    handle: object
    field_name: list
    rpc_keys: dict
    checksums: object
    bit_count: object
    raw_bits: list
    typed: list
    has_bool: bytearray
    multiple: bytearray
    class_net_cache: bytearray
    unresolved: bytearray
    named: bytearray
    flat_number: bytearray


def _split_rpc_rows(cols, rows, change, first_parameters):
    """Mark observable call boundaries within each packet/object/function.

    The export has no invocation number. Distinct declarations can share a
    name, but a repeated declaration begins a new call. A parameter's array
    children precede it, and a truncated call can end in a bare raw row.
    """
    starts = numpy.flatnonzero(change)
    ends = numpy.append(starts[1:], len(rows))
    multi = ends - starts > 1
    indices = memoryview(rows)
    names, checksums = cols.field_name, cols.checksums
    for begin, end in zip(starts[multi].tolist(), ends[multi].tolist()):
        seen = set()
        children = None
        for pos in range(begin, end):
            i = indices[pos]
            name = names[i]
            if not name:
                children = None
                continue
            if "[" in name:
                parent = name.split("[", 1)[0]
                if children is None or children[0] != parent:
                    children = (parent, pos)
                continue
            key = (name, checksums[i] if checksums else -1)
            if key in seen or (seen and key in first_parameters):
                change[children[1] if children and children[0] == name else pos] = True
                seen.clear()
            seen.add(key)
            children = None


class RowGroups:
    """Row indices grouped by key, numbered in the order of each group's first
    row (the order the dict this replaces iterated in), each group's rows
    ascending. Held as sorted index arrays, not a list per group (270 MB on
    the reference replay)."""

    __slots__ = ("rows", "starts", "order", "_ordered_starts", "_ordered_ends", "_view")

    def __init__(self, rows, keys, *, rpc=None, first_parameters=()):
        # lexsort is stable, so a group's rows stay ascending and its first
        # element is its first row; the last key is the primary one.
        sorted_at = numpy.lexsort(keys[::-1]) if len(rows) else numpy.empty(0, dtype=numpy.intp)
        self.rows = rows[sorted_at]
        change = numpy.zeros(len(rows), dtype=bool)
        if len(rows):
            change[0] = True
            for key in keys:
                key = key[sorted_at]
                change[1:] |= key[1:] != key[:-1]
        if rpc is not None and len(rows):
            _split_rpc_rows(rpc, self.rows, change, first_parameters)
        self.starts = numpy.flatnonzero(change)
        ends = numpy.append(self.starts[1:], len(rows)).astype(numpy.int64)
        self.order = numpy.argsort(self.rows[self.starts], kind="stable")
        # At write time the plan visits one group at a time. Index the
        # bounds as Python integers and slice the same row buffer directly.
        self._ordered_starts = memoryview(self.starts[self.order])
        self._ordered_ends = memoryview(ends[self.order])
        self._view = memoryview(self.rows)

    def __len__(self) -> int:
        return len(self.order)

    def rows_of(self, slot: int) -> list:
        """The ascending row indices of the `slot`'th group in iteration order."""
        return self._view[self._ordered_starts[slot]:self._ordered_ends[slot]].tolist()

    def first_rows(self) -> numpy.ndarray:
        """Each group's first row, in iteration order (so ascending)."""
        return self.rows[self._ordered_starts]

    def sizes(self) -> numpy.ndarray:
        return numpy.subtract(self._ordered_ends, self._ordered_starts)

    def any_row(self, mask) -> numpy.ndarray:
        """Per group in iteration order: does `mask` (per row) hold on any row."""
        if not len(self.starts):
            return numpy.zeros(0, dtype=bool)
        return numpy.logical_or.reduceat(mask[self.rows], self.starts)[self.order]


def packed_key(high, low) -> numpy.ndarray:
    """Pack two validated uint32 columns into a single sortable key."""
    return (high.astype(numpy.uint64) << numpy.uint64(32)) | low.astype(numpy.uint64)


def group_rows(cols: FieldColumns, first_parameters=()):
    """Group field rows into property and RPC (group_path contains
    '_ClassNetCache') groups of row indices, in one pass: the groups' first-row
    order decides how events tying on (packet_id, time_ms) are written."""
    # Counted, to compare with quality.net.unresolved_rpc_payloads_preserved.
    unresolved = numpy.frombuffer(cols.unresolved, dtype=bool)
    rpc = numpy.frombuffer(cols.class_net_cache, dtype=bool)
    packet = numpy.asarray(cols.packet_id)
    actor = numpy.asarray(cols.actor)
    obj = numpy.asarray(cols.obj)
    group = numpy.asarray(cols.group_id)
    handle = numpy.asarray(cols.handle)
    if len(group) and group.max() >= 1 << 24:
        raise ValueError("fields.parquet holds 2**24 distinct group paths")
    # Keyed by subobject too: a character's ItemSlot subobjects would
    # otherwise merge into one slot. A null object is -1, so +1 keeps it apart.
    groups = []
    for rows, with_handle in ((numpy.flatnonzero(~unresolved & ~rpc), False),
                              (numpy.flatnonzero(~unresolved & rpc), True)):
        keys = [packed_key(packet[rows], actor[rows]),
                ((obj[rows] + 1).astype(numpy.uint64) << numpy.uint64(24))
                | group[rows].astype(numpy.uint64)]
        if with_handle:
            keys.append(handle[rows].astype(numpy.uint64))
            keys.append(packed_key(numpy.asarray(cols.time_ms)[rows],
                                    numpy.asarray(cols.channel)[rows]))
        groups.append(RowGroups(rows, keys, rpc=cols if with_handle else None,
                                 first_parameters=first_parameters))
    return groups[0], groups[1], int(numpy.count_nonzero(unresolved))


class EventPlan:
    """One window of sort keys and sources, registered in phase order.

    A source is `build(slot) -> encoded text`. The two large sources
    (properties and RPCs) build events only as the sorted lines are written.
    """

    __slots__ = ("packets", "times", "kinds", "slots", "sources")

    def __init__(self):
        self.packets = array.array("q")
        self.times = array.array("q")
        self.kinds = bytearray()  # At most four sources per window.
        self.slots = array.array("q")
        self.sources = []

    def add_source(self, build, packets, times) -> None:
        """Register `build` and one event slot per (packet, time) pair, slot
        numbers 0.. in the given order."""
        kind = len(self.sources)
        self.sources.append(build)
        self.packets.frombytes(numpy.ascontiguousarray(packets, dtype=numpy.int64).view(numpy.uint8))
        self.times.frombytes(numpy.ascontiguousarray(times, dtype=numpy.int64).view(numpy.uint8))
        self.kinds += bytes([kind]) * len(packets)
        self.slots.frombytes(numpy.arange(len(packets), dtype=numpy.int64).view(numpy.uint8))

    def add_encoded(self, entries, through, counts=None) -> None:
        """Drain the packet-ordered actor or timeline entries through this window;
        with `counts`, each line written adds to `timeline_written`."""
        packets, times, lines = [], [], []
        while entries and (through is None or entries[0][0] <= through):
            packet, time_ms, line = entries.popleft()
            packets.append(packet)
            times.append(time_ms)
            lines.append(line)
        if not lines:
            return

        def build(slot):
            if counts is not None:
                counts.timeline_written += 1
            return lines[slot]

        self.add_source(build, packets, times)


def _packet_batches(source, columns, batch_size):
    """Both the ordering and data passes must read every declared row."""
    rows = 0
    for batch in source.iter_batches(batch_size=batch_size, columns=list(columns), use_threads=False):
        rows += batch.num_rows
        yield batch
    if rows != source.metadata.num_rows:
        table = "movement" if "character_net_guid" in source.schema_arrow.names else "fields"
        raise ValueError(f"{table}.parquet row count differs from the metadata")


def packet_windows(source, columns, batch_size, ordered):
    """Yield batches covering whole packets, preserving the input order.

    A packet can span any number of batches. Keep the last packet until we
    see a different one. For shuffled inputs a later row can still join any
    earlier group, so use a single window and the same grouping algorithm.
    """
    batches = _packet_batches(source, columns, batch_size)
    if not ordered:
        yield batches, None
        return
    pending = []
    for batch in batches:
        if not batch.num_rows:
            continue
        ids = batch.column("packet_id").to_numpy(zero_copy_only=False)
        split = int(numpy.searchsorted(ids, ids[-1]))
        if split:
            pending.append(batch.slice(0, split))
            yield pending, int(ids[split - 1])
            pending = []
            batch = batch.slice(split)
        elif pending and pending[-1].column("packet_id")[-1].as_py() != ids[-1]:
            yield pending, pending[-1].column("packet_id")[-1].as_py()
            pending = []
        pending.append(batch)
    # None drains remaining actor and timeline events, even with no fields.
    yield pending, None


def required_column(table, name, source):
    # A null would widen integers to float64 or drop a whole joined line.
    column = table.column(name)
    if source != "movement" or name in ("time_ms", "packet_id", "character_net_guid"):
        column = uint32_column(column, name, source)
    if column.null_count:
        raise ValueError(f"{source}.parquet column {name!r} carries "
                         f"{column.null_count:,} nulls; the export declares it non-null")
    return column


def packet_order(source, *, batch_size, times=None):
    """Check order before releasing any packet, visiting only the sort keys.

    For fields, also place each packet-less server event at the greatest
    packet id at or before its time. A late packet can have a regressing
    timestamp. File each row under the first query at or after it, then take
    a prefix maximum across queries. Only this small array survives a batch.
    """
    movement = times is None
    columns = ["packet_id"] if movement else ["packet_id", "time_ms"]
    times = [] if movement else times
    queries = numpy.asarray(times, dtype=numpy.int64)
    order = numpy.argsort(queries, kind="stable")
    ordered = queries[order]
    none = numpy.iinfo(numpy.int64).min
    best = numpy.full(len(ordered) + 1, none, dtype=numpy.int64)
    previous = None
    monotone = True
    for batch in _packet_batches(source, columns, batch_size):
        if not batch.num_rows:
            continue
        table = "movement" if movement else "fields"
        packets = required_column(batch, "packet_id", table).to_numpy()
        if ((previous is not None and previous > packets[0])
                or numpy.any(packets[1:] < packets[:-1])):
            monotone = False
        previous = packets[-1]
        if len(queries):
            row_times = required_column(batch, "time_ms", table).to_numpy()
            slots = numpy.searchsorted(ordered, row_times, side="left")
            numpy.maximum.at(best, slots, packets)
    running = numpy.maximum.accumulate(best[:len(ordered)])
    result = numpy.empty(len(ordered), dtype=numpy.int64)
    result[order] = numpy.where(running == none, 0, running)
    return monotone, result.tolist()


#: Events built and written per block of events.ndjson.
_EVENT_WRITE_BLOCK = 4096


def write_events(plan: EventPlan, handle, previous_time):
    """Write one packet window with stable ties and count time regressions.

    packet_id is the wire's only total order. Ties keep phase order. A bad
    frame can give time 0 even at a window boundary, so carry the previous
    written time across empty windows.
    """
    packets = numpy.frombuffer(plan.packets, dtype=numpy.int64)
    times = numpy.frombuffer(plan.times, dtype=numpy.int64)
    kinds = numpy.frombuffer(plan.kinds, dtype=numpy.uint8)
    slots = numpy.frombuffer(plan.slots, dtype=numpy.int64)
    # lexsort is stable and its last key is the primary one. A shot's two
    # events share their group's key and come out of one slot, shot first, as
    # they were appended. The RPC builder counts each extra shot line.
    order = numpy.lexsort((times, packets))
    ordered_times = times[order]
    regressions = int(numpy.count_nonzero(ordered_times[1:] < ordered_times[:-1]))
    if len(ordered_times):
        regressions += int(previous_time is not None and ordered_times[0] < previous_time)
        previous_time = ordered_times[-1]
    sources = plan.sources
    for start in range(0, len(order), _EVENT_WRITE_BLOCK):
        chosen = order[start:start + _EVENT_WRITE_BLOCK]
        lines = [sources[k](i) for k, i in zip(kinds[chosen].tolist(), slots[chosen].tolist())]
        handle.write("\n".join(lines))
        handle.write("\n")
    return len(order), regressions, previous_time
