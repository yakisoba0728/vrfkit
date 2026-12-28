"""Run one child in a fresh, Arrow-free worker with separate binary outputs.

Use the repository's process management and RSS units. Unlike the text-only
export benchmark, the parser may be streaming gzip to stdout here.
"""

from __future__ import annotations

import json
import platform
import sys
import threading
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools"))
import benchmark_resources as resources


def child(command, directory, timeout):
    try:
        import resource
    except ImportError:
        resource = None
    usage = None
    peak = 0
    expired = threading.Event()
    with (directory / "stdout").open("xb") as output, (directory / "stderr").open("xb") as errors:
        start = time.perf_counter()
        with resources.sc.managed_process(command, stdout=output, stderr=errors) as process:

            def stop():
                if process.poll() is None:
                    expired.set()
                    resources.sc.kill_tree(process)

            # A blocking wait avoids the POSIX polling backoff on short runs.
            timer = threading.Timer(timeout, stop)
            timer.daemon = True
            timer.start()
            try:
                code, peak = resources._wait(process)
                elapsed = time.perf_counter() - start
            finally:
                timer.cancel()
                timer.join()
            if sys.platform == "win32":
                usage = resources._windows_sample(process)
    if sys.platform != "win32" and resource is not None:
        usage = resource.getrusage(resource.RUSAGE_CHILDREN)
    metrics = resources.resource_metrics(usage, elapsed, platform.system())
    if peak > (metrics["peak_rss_bytes"] or 0):
        metrics["peak_rss_bytes"] = peak
    metrics["wall_seconds"] = elapsed
    return {
        "exit_code": code,
        "status": "timeout" if expired.is_set() else "completed",
        "measurements": metrics,
    }


def measured(command, directory, timeout):
    # The worker imports no Arrow and starts just one process. Child high-water
    # counts therefore cannot include an earlier parser or the verifier.
    args = [
        sys.executable,
        "-B",
        str(Path(__file__).resolve()),
        str(directory),
        str(timeout),
        *command,
    ]
    with (
        (directory / "worker.log").open("xb") as log,
        resources.sc.managed_process(
            args, stop=resources._stop_worker, stdout=log, stderr=log
        ) as worker,
    ):
        code = worker.wait()
    if code != 0:
        raise ValueError("measurement worker failed")
    return resources.strict_json((directory / "measurement.json").read_text(encoding="utf8"))


if __name__ == "__main__":
    with resources.sc.termination_signals():
        folder = Path(sys.argv[1])
        result = child(sys.argv[3:], folder, float(sys.argv[2]))
        with (folder / "measurement.json").open("x", encoding="utf8") as target:
            json.dump(result, target, allow_nan=False)
