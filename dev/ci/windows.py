"""Package one already built Windows binary and record producer-side outputs."""

from __future__ import annotations

import hashlib
import os
import subprocess
import sys
from pathlib import Path

from vrfkit_tools.ops.release import archive_name, validate_identity, workspace_version


def package() -> None:
    cmd = [sys.executable, "-B", "-S", "-W", "error", "-m", "vrfkit_tools", "release"]
    version = subprocess.check_output([*cmd, "version"], text=True).strip()
    if version != workspace_version():
        raise ValueError("release command returned the wrong version")
    commit = os.environ["GITHUB_SHA"]
    tag = (os.environ["GITHUB_REF_NAME"] if os.environ["GITHUB_REF_TYPE"] == "tag"
           else f"v{version.partition('+')[0]}+ci.{commit}")
    validate_identity(tag, commit)
    directory = Path(os.environ["RUNNER_TEMP"]) / "release-dist"
    identity = ["--directory", str(directory), "--tag", tag, "--commit", commit]
    binary = Path("target/x86_64-pc-windows-msvc/release/vrfkit.exe")
    subprocess.run([*cmd, "create", "--exe", binary, *identity], check=True)
    with (directory / archive_name(tag)).open("rb") as archive:
        digest = hashlib.file_digest(archive, "sha256").hexdigest()
    subprocess.run([*cmd, "verify", *identity, "--expected-sha256", digest], check=True)
    with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8", newline="\n") as outputs:
        print(f"windows_zip_sha256={digest}", f"package_tag={tag}", sep="\n", file=outputs)


if __name__ == "__main__":
    package()
