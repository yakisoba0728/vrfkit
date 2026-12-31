"""Echo unittest output and reject empty discovery or skipped tests."""

import re
import sys

if __name__ == "__main__":
    count = skipped = 0
    for line in sys.stdin:
        print(line, end="", flush=True)
        match = re.fullmatch(r"Ran ([0-9]+) tests? in .*", line.strip())
        if match:
            count = int(match[1])
        summary = re.fullmatch(r"(?:OK|FAILED) \(.*\bskipped=([0-9]+)\b.*\)", line.strip())
        if summary:
            skipped += int(summary[1])
    if count == 0:
        raise SystemExit("No tests ran")
    if skipped:
        raise SystemExit(f"Skipped {skipped} tests")
