"""Echo unittest output and reject empty discovery, including on Python 3.11."""

import re
import sys

if __name__ == "__main__":
    count = 0
    for line in sys.stdin:
        print(line, end="", flush=True)
        match = re.fullmatch(r"Ran ([0-9]+) tests? in .*", line.strip())
        if match:
            count = int(match[1])
    if count == 0:
        raise SystemExit("No tests ran")
