"""Small Cargo CI operations which require iteration or disposable inputs."""

from __future__ import annotations

import argparse
import json
import os
import shutil
import subprocess
import tempfile
import tomllib
from pathlib import Path
from xml.etree import ElementTree

ROOT = Path(__file__).resolve().parents[2]
CARGO = ("cargo", "+1.86.0")
WASM = "wasm32-unknown-unknown"
WRITERS = ("arrow", "parquet", "zstd", "vrf-export")
GZIP = ("flate2", "miniz_oxide", "libz")
BROWSER_FORBIDDEN = (*WRITERS, *GZIP, "wasi", "wasip", "cc", "pkg-config", "getrandom")


def check_binding_versions(version: str, root: Path = ROOT) -> None:
    """Check the native bindings that share the engine version. The Python SDK has its own version."""
    for name in ("crates/vrfkit-ffi/Cargo.toml", "crates/vrfkit-node/Cargo.toml"):
        with (root / name).open("rb") as manifest:
            if tomllib.load(manifest)["package"]["version"] != version:
                raise ValueError(f"Update the version in {name}")
    package = root / "crates/vrfkit-node/package.json"
    if json.loads(package.read_bytes())["version"] != version:
        raise ValueError("Update the Node package version")
    project = ElementTree.parse(root / "bindings/csharp/Vrfkit.Net/Vrfkit.Net.csproj")
    if [node.text for node in project.findall("./PropertyGroup/Version")] != [version]:
        raise ValueError("Update the Vrfkit.Net project version")


def tree(package: str, *flags: str, forbidden: tuple[str, ...] = WRITERS, cwd: Path = ROOT) -> None:
    output = subprocess.check_output(
        [*CARGO, "tree", "--locked", "-p", package, *flags, "-e", "normal,build",
         "--prefix", "none", "--format", "{p}"], cwd=cwd, text=True, encoding="utf-8",
    )
    selected = {tuple(line.split()[:2]) for line in output.splitlines() if line.strip()}
    if not selected or not any(name == package for name, _ in selected):
        raise ValueError("could not resolve isolated package graph")
    unexpected = sorted({name for name, _ in selected if name.startswith(forbidden)})
    if unexpected:
        raise ValueError(f"unexpected dependencies in {package} graph: {unexpected}")
    if package == "vrfkit-wasm" and ("wasm-bindgen", "v0.2.126") not in selected:
        raise ValueError("wasm-bindgen resolution differs from the binding CLI")
    print(f"{package} passed isolated dependency check ({len(selected)} packages)")


def features() -> None:
    metadata = json.loads(subprocess.check_output(
        [*CARGO, "metadata", "--no-deps", "--format-version", "1", "--locked"], cwd=ROOT,
    ))
    cases = 0
    for package in metadata["packages"]:
        for feature in [None, *sorted(set(package["features"]) - {"default"})]:
            flags = ["--features", feature] if feature else []
            subprocess.run([*CARGO, "check", "--locked", "-p", package["name"],
                            "--no-default-features", *flags], cwd=ROOT, check=True)
            cases += 1
    if cases <= len(metadata["packages"]):
        raise ValueError("empty singleton feature matrix")
    print(f"Checked {cases} isolated package configurations")
    tree("vrfkit", "--no-default-features", forbidden=(*WRITERS, *GZIP, "vrf-view"))
    tree("vrfkit", "--no-default-features", "--features", "vrfview", forbidden=(*WRITERS, *GZIP))
    tree("vrfkit", "--no-default-features", "--features", "vrfview-gzip")
    tree("vrf-container", "--no-default-features", forbidden=("oozextract",))


def contract() -> None:
    with tempfile.TemporaryDirectory() as temp:
        path = Path(temp) / "routes.v1.json"
        subprocess.run([*CARGO, "run", "--locked", "-q", "-p", "vrf-decode", "--example",
                        "export_contract", "--", "--out", path], cwd=ROOT, check=True)
        raw = path.read_bytes()
        if (raw != (ROOT / "vrfkit_tools/contracts/routes.v1.json").read_bytes()
                or json.loads(raw)["schema_version"] != 1 or not raw.endswith(b"\n") or b"\r" in raw):
            raise ValueError("regenerate the versioned route snapshot from Rust")


def vendor() -> None:
    with tempfile.TemporaryDirectory() as temp:
        folder = Path(temp) / "oozextract"
        shutil.copytree(ROOT / "vendor/oozextract", folder, ignore=shutil.ignore_patterns("target", "Cargo.lock"))
        # TMPDIR can sit below the checkout. Give the untouched copy its own
        # workspace so Cargo never tries to join the enclosing project.
        (folder.parent / "Cargo.toml").write_bytes(b'[workspace]\nmembers = ["oozextract"]\nresolver = "3"\n')
        shutil.copyfile(ROOT / "dev/ci/oozextract.lock", folder.parent / "Cargo.lock")
        env = dict(os.environ, CARGO_TARGET_DIR=os.environ.get("CARGO_TARGET_DIR", str(ROOT / "target/vendor-test")))
        subprocess.run([*CARGO, "test", "--locked", "--lib"], cwd=folder, check=True, env=env)


def browser() -> None:
    tree("vrfkit", "--target", WASM, "--no-default-features", forbidden=(*BROWSER_FORBIDDEN, "vrf-view"))
    tree("vrfkit", "--target", WASM, "--no-default-features", "--features", "vrfview-browser",
         forbidden=BROWSER_FORBIDDEN)
    tree("vrfkit-wasm", "--target", WASM, forbidden=BROWSER_FORBIDDEN)


def remap_flags() -> list[str]:
    """Keep absolute builder paths out of generated bindings."""
    paths = [(Path.home(), "home"), (Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo")), "cargo"),
             (Path(tempfile.gettempdir()), "temp"), (ROOT, "vrfkit")]
    return [f"--remap-path-prefix={path}={label}" for path, label in paths]


def browser_env() -> None:
    # Environment rustflags replace target flags. Preserve the reviewed memory
    # limit when removing absolute builder paths from the browser output.
    with (ROOT / ".cargo/config.toml").open("rb") as source:
        flags = tomllib.load(source)["target"][WASM]["rustflags"]
    if flags != ["-C", "link-arg=--max-memory=268435456"]:
        raise ValueError("unexpected browser linker configuration")
    flags.extend(remap_flags())
    with open(os.environ["GITHUB_ENV"], "a", encoding="utf-8", newline="\n") as env:
        print("CARGO_ENCODED_RUSTFLAGS=" + "\x1f".join(flags), file=env)


if __name__ == "__main__":
    commands = {"features": features, "contract": contract, "browser": browser, "vendor": vendor,
                "browser-env": browser_env}
    parser = argparse.ArgumentParser()
    parser.add_argument("check", choices=commands)
    commands[parser.parse_args().check]()
