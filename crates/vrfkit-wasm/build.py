"""Verify a temporary boundary build or produce a verified private npm archive."""

import argparse
import gzip
import hashlib
import html
import io
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tarfile
import tempfile
import tomllib

from policy import browser_policy

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
TARGET = "wasm32-unknown-unknown"
RUST = "1.86.0"
CARGO = ("cargo", "+" + RUST)
BINDGEN = "0.2.126"
OPT = "123"
MODULE = "vrfkit_wasm_bg.wasm"
LEGAL = ("LICENSE", "NOTICE.md", "vendor/oozextract/LICENSE")
CONTENTS = sorted((*LEGAL, "package.json", "browser-policy.json", "build.json",
                   "THIRD-PARTY-NOTICES.md", MODULE, MODULE + ".d.ts",
                   "vrfkit_wasm.js", "vrfkit_wasm.d.ts"))


def capture(*args):
    return subprocess.check_output(args, cwd=ROOT, encoding="utf-8").strip()


def run(*args, **environment):
    subprocess.run(args, check=True, cwd=ROOT, env={**os.environ, **environment})


def digest(path):
    with path.open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def document(path, data):
    path.write_text(json.dumps(data, indent=2, sort_keys=True) + "\n", encoding="ascii", newline="\n")


def graph():
    tree = capture(*CARGO, "tree", "--locked", "-p", "vrfkit-wasm", "--target", TARGET,
                   "-e", "normal,build", "--prefix", "none", "--format", "{p}")
    selected = {tuple(line.split()[:2]) for line in tree.splitlines()}
    forbidden = ("vrf-export", "zstd", "parquet", "arrow", "wasi", "flate2", "miniz_oxide",
                 "libz", "cc", "pkg-config", "getrandom")
    if any(name.startswith(forbidden) for name, _ in selected):
        raise ValueError("Unexpected browser dependency")
    if not {("js-sys", "v0.3.103"), ("wasm-bindgen", "v" + BINDGEN)} <= selected:
        raise ValueError("Review browser binding versions")
    meta = json.loads(capture(*CARGO, "metadata", "--format-version", "1", "--locked",
                              "--filter-platform", TARGET))
    packages = {(item["name"], "v" + item["version"]): item for item in meta["packages"]}
    return Path(meta["target_directory"]), [packages[key] for key in sorted(selected)]


def notices(packages):
    lines = ["# Browser dependencies", "", "Includes build dependencies. See also NOTICE.md.", ""]
    for item in packages:
        if item["source"] is None:
            continue
        folder = Path(item["manifest_path"]).parent
        licenses = sorted(path for path in folder.iterdir()
                          if path.name.upper().startswith(("LICENSE", "NOTICE", "COPYING", "UNLICENSE")))
        if not licenses or not item["license"]:
            raise ValueError("Missing license for " + item["name"])
        lines.extend([f"## {item['name']} {item['version']}", "", item["license"], ""])
        for path in licenses:
            lines.extend(["### " + path.name, "", "~~~~text", path.read_text(encoding="utf-8").rstrip(),
                          "~~~~", ""])
    sysroot = Path(capture("rustc", "+" + RUST, "--print", "sysroot"))
    rust = (sysroot / "share/doc/rust/COPYRIGHT-library.html").read_text(encoding="utf-8")
    body = rust.split("<body>", 1)[1].split("</body>", 1)[0]
    lines.extend(["## Rust standard library " + RUST, "", "~~~~text",
                  html.unescape(re.sub("<[^>]*>", "", body)).strip(), "~~~~", ""])
    return "\n".join(lines)


def compile_web(folder, target):
    if capture("wasm-bindgen", "--version") != "wasm-bindgen " + BINDGEN:
        raise ValueError("Expected wasm-bindgen-cli " + BINDGEN)
    if capture("wasm-opt", "--version").split()[:3] != ["wasm-opt", "version", OPT]:
        raise ValueError("Expected Binaryen " + OPT)
    config = tomllib.loads((ROOT / ".cargo/config.toml").read_text(encoding="utf-8"))
    flags = config["target"][TARGET]["rustflags"]
    if flags != ["-C", "link-arg=--max-memory=268435456"]:
        raise ValueError("Unexpected linear memory configuration")
    cargo_home = Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo"))
    for path, token in [(Path.home(), "home"), (cargo_home, "cargo"),
                        (tempfile.gettempdir(), "temp"), (ROOT, "vrfkit")]:
        flags.append(f"--remap-path-prefix={path}={token}")
    run(*CARGO, "build", "--release", "--locked", "--target", TARGET, "-p", "vrfkit-wasm",
        CARGO_ENCODED_RUSTFLAGS="\x1f".join(flags), CARGO_PROFILE_RELEASE_PANIC="abort",
        CARGO_PROFILE_RELEASE_STRIP="debuginfo", CARGO_PROFILE_RELEASE_DEBUG="0",
        CARGO_PROFILE_RELEASE_LTO="fat", CARGO_PROFILE_RELEASE_CODEGEN_UNITS="1",
        CARGO_PROFILE_RELEASE_OPT_LEVEL="3", CARGO_PROFILE_RELEASE_INCREMENTAL="false")
    linked = target / TARGET / "release/vrfkit_wasm.wasm"
    run("wasm-bindgen", "--target", "web", "--out-dir", folder, linked)
    intermediate = (folder / MODULE).rename(folder.parent / "intermediate.wasm")
    run("wasm-opt", intermediate, "-O3", "--strip-debug", "--strip-producers", "-o", folder / MODULE)


def describe(folder, packages, version, revision):
    for name in LEGAL:
        path = folder / name
        path.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(ROOT / name, path)
    (folder / "THIRD-PARTY-NOTICES.md").write_text(notices(packages), encoding="utf-8", newline="\n")
    document(folder / "browser-policy.json", browser_policy(version))
    document(folder / "package.json", dict(
        name="@vrfkit/browser", type="module", version=version, private=True,
        main="./vrfkit_wasm.js", types="./vrfkit_wasm.d.ts", license="Apache-2.0",
    ))
    files = {name: dict(sha256=digest(folder / name), bytes=(folder / name).stat().st_size)
             for name in CONTENTS if name != "build.json"}
    tag = capture("git", "tag", "--points-at", revision, "--list", "v" + version)
    document(folder / "build.json", dict(
        commit=revision, tag=tag or None, version=version, files=files, schema=1, policyVersion=1,
        abi=1, sampleHz=12, redaction="strict", bundleVersion=1, memoryMaxPages=4096,
        toolchain=RUST, target=TARGET, profile="release", lto="fat", optLevel=3, panic="abort",
        cargoLockSha256=digest(ROOT / "Cargo.lock"), wasmBindgen=BINDGEN, wasmBindgenCli=BINDGEN,
        binaryen=OPT, wasmOpt="-O3",
    ))


def verify(folder, boundary):
    args = ["--boundary"] if boundary else []
    run("node", HERE / "tests/module.mjs", folder, *args)
    fixtures = folder.parent / "fixtures"
    fixtures.mkdir(mode=0o700)
    run(*CARGO, "test", "--locked", "-p", "vrfkit-wasm", "--test", "contract",
        VRFKIT_SYNTH_DIR=str(fixtures))
    if not boundary:
        # Build the native comparison producer separately. Its export features
        # never enter the wasm32 graph. Only strip the CLI's one final LF.
        for label in ("plain", "stored", "at-limit"):
            cli = subprocess.check_output(
                [*CARGO, "run", "--locked", "-p", "vrfkit", "--bin", "vrfkit", "--",
                 "vrfview", "--sample-hz", "12", "--", fixtures / (label + ".bin")],
                cwd=ROOT,
            )
            if not cli.endswith(b"\n") or cli[:-1].endswith((b"\n", b"\r")):
                raise ValueError("Invalid native document terminator")
            (fixtures / (label + ".json")).write_bytes(cli[:-1])
    run("node", HERE / "tests/abi.mjs", folder, fixtures, *args)


def archive(folder, dest):
    with dest.open("xb") as raw, gzip.GzipFile(filename="", fileobj=raw, mode="wb", mtime=0) as stream:
        with tarfile.open(fileobj=stream, mode="w|", format=tarfile.USTAR_FORMAT) as bundle:
            for name in CONTENTS:
                entry = tarfile.TarInfo("package/" + name)
                data = (folder / name).read_bytes()
                entry.size = len(data)
                entry.mode = 0o644
                bundle.addfile(entry, io.BytesIO(data))
    with tarfile.open(dest, "r:gz") as bundle:
        for member, name in zip(bundle, CONTENTS, strict=True):
            if not member.isfile() or member.name != "package/" + name:
                raise ValueError("Unexpected archive member")
            if bundle.extractfile(member).read() != (folder / name).read_bytes():
                raise ValueError("Archived bytes differ from tested bytes")


def clean():
    if capture("git", "status", "--porcelain", "--untracked-files=normal"):
        raise ValueError("A distribution requires a clean checkout")
    return capture("git", "rev-parse", "HEAD")


def build(out):
    boundary = out is None
    revision = capture("git", "rev-parse", "HEAD") if boundary else clean()
    version = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))["workspace"]["package"]["version"]
    tarname = f"vrfkit-browser-{version}.tgz"
    checksum = tarname + ".sha256"
    if out:
        if out.resolve().is_relative_to(ROOT) or not re.fullmatch(r"[a-zA-Z0-9._-]+", out.name):
            raise ValueError("Choose a simple package directory name outside the checkout")
        out.parent.mkdir(parents=True, exist_ok=True)
        for destination in [out, out.parent / tarname, out.parent / checksum]:
            if destination.exists() or destination.is_symlink():
                raise FileExistsError("The package and both sidecars must be new")
    target, packages = graph()
    with tempfile.TemporaryDirectory(dir=out.parent if out else None) as workspace:
        stage = Path(workspace)
        folder = stage / "package"
        folder.mkdir()
        compile_web(folder, target)
        describe(folder, packages, version, revision)
        verify(folder, boundary)
        archive(folder, stage / tarname)
        if boundary:
            archive(folder, stage / "repeat.tgz")
            if digest(stage / tarname) != digest(stage / "repeat.tgz"):
                raise ValueError("Inconsistent archive bytes")
            print("Boundary verification complete. No distribution created.")
            return
        lines = [digest(stage / tarname) + "  " + tarname]
        lines.extend(f"{digest(folder / name)}  {out.name}/{name}" for name in CONTENTS)
        (stage / checksum).write_text("\n".join(lines) + "\n", encoding="ascii", newline="\n")
        if clean() != revision:
            raise ValueError("Source revision changed during verification")
        folder.rename(out)
        for name in [tarname, checksum]:
            (stage / name).rename(out.parent / name)
        print(lines[0])


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    group = parser.add_mutually_exclusive_group(required=True)
    group.add_argument("--out-dir", type=Path, help="new directory outside the checkout")
    group.add_argument("--boundary-only", action="store_true", help="temporary checks without publication")
    options = parser.parse_args()
    build(None if options.boundary_only else options.out_dir.absolute())
