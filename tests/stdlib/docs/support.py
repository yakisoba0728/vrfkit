"""Make a disposable copy of just the public inputs to the offline checks."""

from __future__ import annotations

import io
import shutil
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest import TestCase
from unittest.mock import patch

from vrfkit_tools.cli import main
from vrfkit_tools.ops import docs, notices


def run(*args: str) -> tuple[int, str, str]:
    output, errors = io.StringIO(), io.StringIO()
    with redirect_stdout(output), redirect_stderr(errors):
        status = main(args)
    return status, output.getvalue(), errors.getvalue()


class Checkout(TestCase):
    root: Path

    def setUp(self) -> None:
        tmp = TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name).resolve()
        origin = docs.ROOT
        inputs = set(docs.INVENTORY) | {
            "LICENSE", "Cargo.toml", "Cargo.lock", "dev/ci/oozextract.lock",
            "crates/vrfkit-ffi/include/vrfkit.h", "crates/vrfkit-ffi/include/vrfkit_bytes.h",
            "crates/vrfkit-ffi/tests/c_smoke.c", "crates/vrfkit-ffi/tests/viewer.txt",
            "crates/vrfkit-node/NOTICE.node.md", "crates/vrf-game/src/timeline/model.rs",
            "crates/vrf-game/src/lib.rs",
            ".github/workflows/release.yml", "packaging/homebrew/vrfkit.rb",
            "packaging/scoop/vrfkit.json", "packaging/winget/yakisoba0728.vrfkit.yaml",
            "vendor/oozextract/LICENSE", "vendor/oozextract/Cargo.toml",
            "vendor/oozextract/README.md",
        }
        for pattern in ("crates/*/Cargo.toml", "crates/*/Cargo.lock", "dev/*/Cargo.toml", *docs._CHECKOUT_LINKS):
            inputs.update(p.relative_to(origin).as_posix() for p in origin.glob(pattern))
        inputs.discard("AGENTS.md")
        for name in sorted(inputs):
            destination = self.root / name
            destination.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(origin / name, destination)
        shutil.copytree(origin / notices.LEDGER, self.root / notices.LEDGER, dirs_exist_ok=True)
        (self.root / "AGENTS.md").write_bytes(b"# Local contributor policy\n")
        for module in (docs, notices):
            self.enterContext(patch.object(module, "ROOT", self.root))

    def replace(self, name: str, old: str, new: str) -> None:
        source = self.root / name
        body = source.read_bytes()
        self.assertIn(old.encode(), body)
        source.write_bytes(body.replace(old.encode(), new.encode(), 1))
