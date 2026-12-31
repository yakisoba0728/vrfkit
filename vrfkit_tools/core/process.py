"""Own a child process until it exits, including interruption during launch."""

from __future__ import annotations

import os
import signal
import subprocess
import sys
import threading
from collections.abc import Callable, Iterator, Sequence
from contextlib import ExitStack, contextmanager, suppress
from contextvars import ContextVar
from typing import Any

_LAUNCH: ContextVar[list[BaseException] | None] = ContextVar("pending_interrupts", default=None)


@contextmanager
def signals(*, cleanup: bool = False) -> Iterator[None]:
    """Restore inherited signal policy after one interruption, even during cleanup."""
    if threading.current_thread() is not threading.main_thread():
        yield
        return
    raised = False

    def handle(number, _frame):
        nonlocal raised
        if raised:
            return
        raised = True
        interrupt = KeyboardInterrupt() if cleanup or number == signal.SIGINT else SystemExit(128 + number)
        pending = _LAUNCH.get()
        if pending is None:
            raise interrupt
        pending.append(interrupt)

    def restore(number, previous):
        if signal.getsignal(number) is handle:
            signal.signal(number, previous)

    if sys.platform == "win32":
        targets: tuple[int, ...] = (signal.SIGBREAK,)
    else:
        targets = (signal.SIGTERM, signal.SIGHUP)
    with ExitStack() as listeners:
        for number in (signal.SIGINT, *targets):
            prior = signal.getsignal(number)
            default = signal.default_int_handler if number == signal.SIGINT else signal.SIG_DFL
            replace_handler = callable(prior) if cleanup else prior == default
            if replace_handler:
                listeners.callback(restore, number, prior)
                signal.signal(number, handle)
        yield


def kill_tree(child: subprocess.Popen) -> None:
    """Terminate only the managed process group and reap the direct child."""
    if child.returncode is not None:
        return
    with suppress(OSError, subprocess.SubprocessError):
        if sys.platform == "win32":
            subprocess.run(
                ["taskkill", "/T", "/F", "/PID", str(child.pid)],
                timeout=10,
                check=False,
                stdin=subprocess.DEVNULL,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            )
        else:
            os.killpg(child.pid, signal.SIGKILL)
    with suppress(OSError):
        child.kill()
    with suppress(OSError, subprocess.SubprocessError):
        child.wait(timeout=5)


@contextmanager
def managed_process(
    command: Sequence[str], *, stop: Callable[[subprocess.Popen], None] = kill_tree, **streams: Any
) -> Iterator[subprocess.Popen]:
    """Defer a launch-time signal until there is a process handle to clean up."""
    options: dict[str, Any]
    if sys.platform == "win32":
        options = {"creationflags": subprocess.CREATE_NEW_PROCESS_GROUP}
    else:
        options = {"start_new_session": True}
    with ExitStack() as stack:
        child = None
        try:
            pending: list[BaseException] = []
            guard = _LAUNCH.set(pending)
            try:
                child = stack.enter_context(subprocess.Popen(command, **options, **streams))
            finally:
                _LAUNCH.reset(guard)
                if pending:
                    raise pending[0]
            yield child
        except BaseException:
            if child is not None:
                stop(child)
            raise
