"""Declaration-checked scalar properties and individual RPC arguments.

Use declarations from the same stream or checkpoint. References are local
numeric observations. Subject-shaped data is validated and discarded.
"""
from __future__ import annotations

from typing import NamedTuple

from reflection_enums import status
from reflection_schema import Binding, bindings, resolve
from reflection_values import decode
from validate_type_evidence import exported_matches
from wire_bits import WireError, check_typed_column, same_number, vector_text_matches


class ScalarUpdate(NamedTuple):
    binding: Binding
    value: object


def scalar_bindings(build, checksum, *, saved):
    """Measured candidates. Always verify the live row before consuming a value."""
    return bindings("properties", build, checksum, saved=saved)


def _projection(row, kind, value):
    reason = "scalar_projection"
    if kind in ("ref", "packed", "i32", "u32", "i64") or kind.startswith("code"):
        check_typed_column(row, "value_i64", reason, expected=value)
    elif kind == "flag":
        check_typed_column(row, "value_bool", reason, expected=value)
    elif kind in ("f32", "f64"):
        check_typed_column(row, "value_f64", reason)
        if row["value_f64"] is not None and not same_number(row["value_f64"], value):
            raise WireError(reason)
    elif kind in ("string", "tagged"):
        check_typed_column(row, "value_str", reason, expected=value)
    elif kind == "name":
        name = str(value.index) if value.index is not None else value.text
        if value.number:
            name += f"_{value.number - 1}"
        check_typed_column(row, "value_str", reason, expected=name)
    elif kind == "rotation":
        check_typed_column(row, "value_str", reason)
        if row["value_str"] is not None and not exported_matches("RotationShort", row["value_str"], value):
            raise WireError(reason)
    elif kind in ("vector", "text") or kind.startswith("quant"):
        check_typed_column(row, "value_str", reason)
        shown = row["value_str"]
        if shown is not None:
            matches = (exported_matches("FTextTree", shown, value) if kind == "text"
                       else vector_text_matches(shown, value))
            if not matches:
                raise WireError(reason)
    else:
        check_typed_column(row, None, reason)


def scalar(row, build, declarations, *, saved):
    """Return a ScalarUpdate, None for unrelated rows, or raise WireError on drift."""
    binding = resolve("properties", row, build, declarations, saved=saved)
    if binding is None:
        return None
    enum = status(row, build, declarations, saved=saved)
    if enum is not None:
        return ScalarUpdate(binding, enum[1])
    value = decode(binding.kind, row["raw_bits"], row["bit_count"])
    _projection(row, binding.kind, value)
    return ScalarUpdate(binding, value)


def scalars(records, build, declarations, *, saved):
    """Yield physical ordinals and writes. A selected refusal raises WireError."""
    for ordinal, row in enumerate(records):
        update = scalar(row, build, declarations, saved=saved)
        if update is not None:
            yield ordinal, update
