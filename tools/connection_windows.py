"""Strict opt-in reader for AllPlayersObfuscatedPlayerInformation parent windows."""
from __future__ import annotations

import check_unique_ids
from wire_bits import InputError, WireError, parse_array

_OWNER_ROUTES = frozenset({(1, 2, 3), (2,), (3,), (2, 3)})
_BASE_ROUTES = _OWNER_ROUTES | {(1,), (1, 3)}
_LAYOUTS = {
    26: (10, _BASE_ROUTES),
    29: (10, _BASE_ROUTES | {(1, 2)}),
    47: (5, _OWNER_ROUTES),
    50: (5, _OWNER_ROUTES),
}
_WIDTHS = {1: 408, 2: 1, 3: 3}


def decode(raw, bit_count, parent):
    """Return (capacity, changes) for a validated parent window.

    Subjects are sensitive. Resolve them within this replay and keep them
    out of diagnostics and reports. The caller checks the build, actor
    and declarations before selecting the parent handle.
    """
    return _read(raw, bit_count, parent, extended=False)


def is_account(value):
    """Check the measured account spelling without printing or returning the string."""
    return (type(value) is str and value.isascii()
            and check_unique_ids.SHAPE.fullmatch(value.encode("ascii")) is not None)


def decode_with_observer(raw, bit_count, parent, build, observer):
    """Permit an extra final slot only with a separate observer identity.

    Sparse edits can omit the final slot altogether. They never imply a
    new subject. The caller checks the observer's own Subject and UniqueId
    in the same stream and checkpoint before supplying this account.
    """
    if build != "++Ares-Core+release-13.04" or parent not in (29, 47) or not is_account(observer):
        raise WireError("observer_scope")
    capacity, changes = _read(raw, bit_count, parent, extended=True)
    for item in changes:
        if item["index"] == _LAYOUTS[parent][0]:
            if (item["subject"] != observer or item["afk"] is not False
                    or item["status"] not in ((3, 4) if parent == 47 else (4,))):
                raise WireError("observer_slot")
        elif item["subject"] == observer:
            raise WireError("observer_position")
    return capacity, changes


def decode_with_roster(raw, bit_count, parent, build, roster):
    """Accept an additional slot with eleven independently verified players."""
    if (build not in ("++Ares-Core+release-13.02", "++Ares-Core+release-13.05")
            or parent not in (29, 47)
            or not isinstance(roster, (list, tuple)) or len(roster) != 11
            or not all(map(is_account, roster)) or len(set(roster)) != 11):
        raise WireError("roster_scope")
    capacity, changes = _read(raw, bit_count, parent, extended=True)
    subjects = [entry["subject"] for entry in changes if entry["subject"] is not None]
    if len(subjects) != len(set(subjects)) or not set(subjects).issubset(roster):
        raise WireError("roster_subject")
    return capacity, changes


def _read(raw, bit_count, parent, *, extended):
    layout = _LAYOUTS.get(parent) if type(parent) is int else None
    if layout is None:
        raise WireError("parent")
    if not isinstance(raw, bytes):
        raise WireError("invalid_window")
    max_capacity, routes = layout
    try:
        capacity, count, leaves = parse_array(
            raw, bit_count, {parent + 1, parent + 2, parent + 3}, canonical=True)
    except WireError:
        raise
    except InputError as error:
        raise WireError("array") from error
    if not 1 <= capacity <= max_capacity + int(extended):
        raise WireError("capacity")
    changes = []
    route = None
    last_index = last_handle = -1
    for index, handle, width, payload in leaves:
        if index != last_index:
            if index <= last_index:
                raise WireError("order")
            if route is not None and tuple(route) not in routes:
                raise WireError("route")
            route = []
            changes.append({"index": index, "subject": None, "afk": None, "status": None})
            last_index = index
            last_handle = -1
        if handle <= last_handle:
            raise WireError("order")
        last_handle = handle
        offset = handle - parent
        if width != _WIDTHS[offset]:
            raise WireError("width")
        route.append(offset)
        entry = changes[-1]
        if offset == 1:
            entry["subject"] = check_unique_ids.decode(payload, width)
        elif offset == 2:
            entry["afk"] = bool(payload[0])
        else:
            if not 1 <= payload[0] <= 4:
                raise WireError("status")
            entry["status"] = payload[0]
    if route is not None and tuple(route) not in routes:
        raise WireError("route")
    if not changes or len(changes) != count:
        raise WireError("empty")
    return capacity, changes
