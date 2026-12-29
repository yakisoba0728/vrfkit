"""Exceptions with fixed public messages for the command boundary."""

from __future__ import annotations

from collections.abc import Callable
from functools import wraps
from typing import ParamSpec, TypeVar

_P = ParamSpec("_P")
_R = TypeVar("_R")


class ToolError(ValueError):
    """A service refused a request. Details are for the caller, never for stdout."""

    exit_code = 2
    public_message = "invalid input or arguments"


class UsageError(ToolError):
    public_message = "Invalid arguments or incompatible scope"


class InvalidInput(ToolError):
    public_message = "invalid or inconsistent input"


class InvalidOutputError(ToolError):
    public_message = "unsafe output destination"


class ConflictError(InvalidInput):
    exit_code = 3
    public_message = "invalid, changed or conflicting evidence"


class LimitError(ToolError):
    exit_code = 4
    public_message = "resource limit exceeded"


class InputOutputError(ToolError):
    exit_code = 4
    public_message = "local I/O failure"


class MissingDependency(ToolError):
    public_message = "this operation requires the parquet extra"


def require(condition: object, message: str = "invalid evidence") -> None:
    if not condition:
        raise InvalidInput(message)


def check_limit(condition: object) -> None:
    if not condition:
        raise LimitError("resource limit exceeded")


def service(function: Callable[_P, _R]) -> Callable[_P, _R]:
    """Keep implementation exceptions and local file names inside the service boundary."""

    @wraps(function)
    def call(*args: _P.args, **kwargs: _P.kwargs) -> _R:
        try:
            return function(*args, **kwargs)
        except ToolError:
            raise
        except (OSError, EOFError):
            raise InputOutputError from None
        except (MemoryError, RecursionError):
            raise LimitError from None
        except (ValueError, LookupError, AttributeError, TypeError, ArithmeticError):
            raise InvalidInput from None

    return call
