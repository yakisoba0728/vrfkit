"""Select columns and convert them lazily to an optional DataFrame format."""
from __future__ import annotations

from importlib import import_module
from typing import Literal

Format = Literal["columns", "pyarrow", "polars", "pandas"]
_FORMATS = ("columns", "pyarrow", "polars", "pandas")


def _select(names, available) -> tuple[str, ...]:
    if names is None:
        return tuple(available)
    if isinstance(names, str):
        names = (names,)
    result = []
    for name in names:
        if not isinstance(name, str) or name not in available:
            raise ValueError("unknown tick field or event table")
        if name in result:
            raise ValueError("duplicate tick field or event table")
        result.append(name)
    return tuple(result)


def _rate(hz: int) -> int:
    if type(hz) is not int or not 0 <= hz <= 1000:
        raise ValueError("sample_hz must be an integer from 0 through 1000")
    return hz


def _optional(name):
    try:
        return import_module(name)
    except ModuleNotFoundError as exc:
        if exc.name != name:
            raise
    raise ImportError(f"Install {name} to use this DataFrame backend")


# Explicit types also keep an empty table or a completely unknown column
# joinable with the same table from another replay.
_FLOATS = frozenset("x y z yaw pitch hp armor amount taken vector_x vector_y vector_z seconds".split())
_BOOLS = frozenset("alive has_spike lethal headshot wallbang zoomed active".split())
_TEXT = frozenset("team agent weapon attack winner result kind hit_region site primary sidearm "
                  "armor_type reward_name effect_agent".split())


def _schema(data, integer, number, flag, text):
    return {key: number if key in _FLOATS else flag if key in _BOOLS else text if key in _TEXT else integer
            for key in data}


def _converter(as_format: Format):
    if as_format == "columns":
        return lambda data: data
    if as_format not in _FORMATS:
        raise ValueError("as_format must be columns, pyarrow, polars or pandas")
    lib = _optional(as_format)

    if as_format == "pyarrow":
        def arrow(data):
            types = _schema(data, lib.int64(), lib.float64(), lib.bool_(), lib.string())
            return lib.table(data, schema=lib.schema(types))
        return arrow
    if as_format == "polars":
        def polars(data):
            types = _schema(data, lib.Int64, lib.Float64, lib.Boolean, lib.String)
            return lib.DataFrame(data, schema=types)
        return polars

    def pandas(data):
        types = _schema(data, "Int64", "Float64", "boolean", "string")
        return lib.DataFrame({name: lib.array(values, dtype=types[name]) for name, values in data.items()})
    return pandas


def _columns(table) -> dict[str, list]:
    if isinstance(table, dict):
        return table
    if hasattr(table, "to_pydict"):
        return table.to_pydict()
    if hasattr(table, "get_column"):
        return table.to_dict(as_series=False)
    return table.to_dict(orient="list")
