"""Exercise the owned command registrations without coupling to other packages."""
import argparse
from contextlib import redirect_stderr, redirect_stdout
from io import StringIO

from vrfkit_tools.cli import bridge, convert, extract


def dispatch(*args):
    parser = argparse.ArgumentParser(allow_abbrev=False)
    subs = parser.add_subparsers(required=True, dest="command")
    for plugin in (bridge, convert, extract):
        plugin.register(subs)
    out, err = StringIO(), StringIO()
    with redirect_stdout(out), redirect_stderr(err):
        try:
            parsed = parser.parse_args(list(map(str, args)))
            status = parsed.func(parsed)
        except SystemExit as exc:
            status = exc.code
    return status, out.getvalue(), err.getvalue()
