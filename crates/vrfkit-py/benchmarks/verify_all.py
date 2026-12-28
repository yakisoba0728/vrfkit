# SPDX-License-Identifier: Apache-2.0
"""Optional exhaustive comparison in a private Linux environment.

Use the same environment as corpus.py. The process retains no decoded
documents between samples. Only aggregate pass counts and public build
labels are emitted. Output differences never enter exception messages.
"""

import collections
import concurrent.futures
import json
import sys

from corpus import cli, groups, normalize, require, sdk


def compare(path):
    data = path.read_bytes()
    checks = {}
    for operation in ("validate", "gameplay", "viewer"):
        try:
            left = normalize(operation, cli(path, operation), "cli")
            right = normalize(operation, sdk(data, operation), "bytes")
            checks[operation] = int(left == right)
            del left, right
        except Exception:  # noqa: BLE001
            checks[operation] = 0
    return checks


def main():
    grouped = groups()
    totals = collections.Counter()
    count = 0
    with concurrent.futures.ThreadPoolExecutor(max_workers=3) as pool:
        for build, paths in sorted(grouped.items()):
            matches = collections.Counter()
            for result in pool.map(compare, paths):
                matches.update(result)
                totals.update(result)
                count += 1
                if count % 50 == 0:
                    print(
                        json.dumps({"verified": count, "passing": totals}), flush=True
                    )
            print(
                json.dumps({"build": build, "count": len(paths), "passing": matches}),
                flush=True,
            )
    print(json.dumps({"total": count, "passing": totals}), flush=True)
    require(len(totals) == 3 and all(n == count for n in totals.values()))


if __name__ == "__main__":
    try:
        main()
    except Exception:  # noqa: BLE001
        sys.exit("Replay verification failed. No input details retained.")
