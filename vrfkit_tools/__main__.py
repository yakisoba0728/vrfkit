"""Command entry point shared with the installed vrfkit-tools script."""

from .cli import main

if __name__ == "__main__":
    raise SystemExit(main())
