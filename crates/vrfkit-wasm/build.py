#!/usr/bin/env python3
"""Build, audit and package a locked local browser producer. Python 3.11+."""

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
import sys
import tarfile
import tempfile
import tomllib

sys.dont_write_bytecode = True
from policy import browser_policy

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
RUST = "1.86.0"
TARGET = "wasm32-unknown-unknown"
BINDGEN = "0.2.126"
BINARYEN = "123"
CARGO = ["cargo", "+" + RUST]
WASM = "vrfkit_wasm_bg.wasm"
FILES = {
    "package.json", "browser-policy.json", "build.json", "vrfkit_wasm.js", WASM,
    "vrfkit_wasm.d.ts", WASM + ".d.ts", "LICENSE", "NOTICE.md",
    "vendor/oozextract/LICENSE", "THIRD-PARTY-NOTICES.md",
}


def capture(*args):
    return subprocess.check_output(args, text=True, cwd=ROOT).strip()


def run(*args, env=None):
    subprocess.run(args, cwd=ROOT, check=True, env=env)


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def write_json(path, obj):
    path.write_text(json.dumps(obj, sort_keys=True, indent=2) + "\n", encoding="utf-8", newline="\n")


def dependencies():
    """Use the wrapper's own target graph. The workspace also has native writers."""
    tree = capture(*CARGO, "tree", "--locked", "-p", "vrfkit-wasm", "--target", TARGET,
                   "-e", "normal,build", "--prefix", "none", "--format", "{p}")
    selected = {tuple(line.split()[:2]) for line in tree.splitlines()}
    banned = ("arrow", "parquet", "zstd", "wasi", "flate2", "miniz_oxide", "libz", "cc", "pkg-config")
    if any(name.startswith(banned) for name, _ in selected):
        raise ValueError("Unexpected native dependency on browser route")
    if ("wasm-bindgen", "v" + BINDGEN) not in selected:
        raise ValueError("Wrong wasm-bindgen library version")
    metadata = json.loads(capture(*CARGO, "metadata", "--locked", "--format-version", "1",
                                  "--filter-platform", TARGET))
    packages = {(p["name"], "v" + p["version"]): p for p in metadata["packages"]}
    # A newly selected package must supply its license and pass the graph audit.
    return [packages[key] for key in sorted(selected)], Path(metadata["target_directory"])


def notices(packages):
    text = ["# Third-party notices", "",
            "The browser dependency graph includes build tools and transitive crates.",
            "Workspace notices and the vendored decoder license are supplied separately.", ""]
    for p in packages:
        if p["source"] is None:
            continue
        directory = Path(p["manifest_path"]).parent
        text += [f"## {p['name']} {p['version']}", "", p["license"], ""]
        licenses = sorted(f for f in directory.iterdir()
                          if f.name.upper().startswith(("LICENSE", "UNLICENSE", "COPYING", "NOTICE")))
        if not licenses or any(not f.is_file() for f in licenses):
            raise ValueError("Review required for third-party notices in " + p["name"])
        for f in licenses:
            text += ["### " + f.name, "", "~~~~text", f.read_text(encoding="utf-8").rstrip(), "~~~~", ""]
    sysroot = Path(capture("rustc", "+" + RUST, "--print", "sysroot"))
    library = (sysroot / "share/doc/rust/COPYRIGHT-library.html").read_text(encoding="utf-8")
    body = library.split("<body>", 1)[1].split("</body>", 1)[0]
    # Keep even target-specific notices from rustc's standard library inventory.
    text += ["## Rust " + RUST + " standard library", "", "~~~~text",
             html.unescape(re.sub(r"<[^>]*>", "", body)).strip(), "~~~~", ""]
    return "\n".join(text)


def compile_module(pkg, target):
    flags = [
        "--remap-path-prefix=" + str(Path.home()) + "=local",
        "--remap-path-prefix=" + str(ROOT) + "=vrfkit",
        "--remap-path-prefix=" + str(Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo"))
                                     / "registry/src") + "=registry",
        "-C", "link-arg=--max-memory=268435456",
    ]
    env = dict(os.environ, CARGO_ENCODED_RUSTFLAGS="\x1f".join(flags),
               CARGO_PROFILE_RELEASE_OPT_LEVEL="3", CARGO_PROFILE_RELEASE_LTO="fat",
               CARGO_PROFILE_RELEASE_CODEGEN_UNITS="1", CARGO_PROFILE_RELEASE_PANIC="abort",
               CARGO_PROFILE_RELEASE_INCREMENTAL="false", CARGO_PROFILE_RELEASE_DEBUG="0",
               CARGO_PROFILE_RELEASE_STRIP="debuginfo")
    run(*CARGO, "build", "--locked", "--release", "--lib", "-p", "vrfkit-wasm",
        "--target", TARGET, env=env)
    raw = target / TARGET / "release/vrfkit_wasm.wasm"
    run("wasm-bindgen", "--target", "web", "--out-dir", pkg, raw)
    post = pkg.parent / "post.wasm"
    (pkg / WASM).rename(post)
    run("wasm-opt", post, "-O3", "--strip-debug", "--strip-producers", "-o", pkg / WASM)
    print("Wasm bytes (linked, bound, optimized)", *(p.stat().st_size for p in [raw, post, pkg / WASM]))


def archive(pkg, dest):
    with dest.open("wb") as f, gzip.GzipFile(filename="", mode="wb", fileobj=f, mtime=0) as gz:
        with tarfile.open(mode="w", fileobj=gz, format=tarfile.USTAR_FORMAT) as tar:
            for name in sorted(FILES):
                body = (pkg / name).read_bytes()
                info = tarfile.TarInfo("package/" + name)
                info.mode, info.size = 0o644, len(body)
                tar.addfile(info, io.BytesIO(body))
    with tarfile.open(dest, "r:gz") as tar:
        if tar.getnames() != ["package/" + s for s in sorted(FILES)]:
            raise ValueError("Unexpected package members")
        for entry in tar:
            if not entry.isfile() or tar.extractfile(entry).read() != (pkg / entry.name[8:]).read_bytes():
                raise ValueError("Package verification failed")


def build(out):
    if capture("git", "status", "--porcelain", "--untracked-files=normal"):
        raise ValueError("Build from a clean tree to bind the manifest to a single revision")
    if out.resolve().is_relative_to(ROOT):
        raise ValueError("Choose a package destination outside the source tree")
    if capture("wasm-bindgen", "--version") != "wasm-bindgen " + BINDGEN:
        raise ValueError("Use wasm-bindgen-cli " + BINDGEN)
    if capture("wasm-opt", "--version").split()[:3] != ["wasm-opt", "version", BINARYEN]:
        raise ValueError("Use Binaryen " + BINARYEN)
    commit = capture("git", "rev-parse", "HEAD")
    version = tomllib.loads((ROOT / "Cargo.toml").read_text())["workspace"]["package"]["version"]
    tag = capture("git", "tag", "--points-at", "HEAD", "--list", "v" + version) or None
    packages, target = dependencies()
    out.parent.mkdir(parents=True, exist_ok=True)
    tarname = "vrfkit-browser-" + version + ".tgz"
    digest = tarname + ".sha256"
    for path in [out, out.parent / tarname, out.parent / digest]:
        if path.exists() or path.is_symlink():
            raise FileExistsError("Choose a new package destination")
    with tempfile.TemporaryDirectory(dir=out.parent) as tmp:
        stage = Path(tmp)
        pkg = stage / "pkg"
        pkg.mkdir()
        compile_module(pkg, target)
        for name in ["LICENSE", "NOTICE.md", "vendor/oozextract/LICENSE"]:
            (pkg / name).parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(ROOT / name, pkg / name)
        (pkg / "THIRD-PARTY-NOTICES.md").write_text(notices(packages), encoding="utf-8", newline="\n")
        write_json(pkg / "browser-policy.json", browser_policy(version))
        write_json(pkg / "package.json", {
            "name": "@vrfkit/browser", "version": version, "type": "module", "private": True,
            "license": "Apache-2.0", "main": "./vrfkit_wasm.js", "types": "./vrfkit_wasm.d.ts",
        })
        manifest = {
            "schema": 1, "abi": 1, "bundleVersion": 1, "sampleHz": 12, "redaction": "strict",
            "tag": tag, "commit": commit, "version": version, "cargoLockSha256": sha(ROOT / "Cargo.lock"),
            "toolchain": RUST, "target": TARGET, "wasmBindgen": BINDGEN, "wasmBindgenCli": BINDGEN,
            "binaryen": BINARYEN, "profile": "release", "optLevel": 3, "wasmOpt": "-O3",
            "lto": "fat", "panic": "abort", "policyVersion": 1, "memoryMaxPages": 4096,
            "files": {name: {"sha256": sha(pkg / name), "bytes": (pkg / name).stat().st_size}
                      for name in sorted(FILES - {"build.json"})},
        }
        write_json(pkg / "build.json", manifest)
        if {p.relative_to(pkg).as_posix() for p in pkg.rglob("*") if p.is_file()} != FILES:
            raise ValueError("Unexpected binding output")
        run("node", HERE / "tests/module.mjs", pkg)
        # Compare the shipping binding against freshly generated native bytes.
        # No test input or golden belongs in the package or the checkout.
        fixtures = stage / "fixtures"
        fixtures.mkdir(mode=0o700)
        run(*CARGO, "test", "--locked", "-p", "vrfkit-wasm", "--test", "fixture",
            env=dict(os.environ, VRFKIT_SYNTH_DIR=str(fixtures)))
        run("node", HERE / "tests/abi.mjs", pkg, fixtures)
        archive(pkg, stage / tarname)
        if capture("git", "rev-parse", "HEAD") != commit or capture("git", "status", "--porcelain"):
            raise ValueError("Source changed during the build")
        lines = [sha(stage / tarname) + "  " + tarname]
        lines += [sha(pkg / name) + "  " + out.name + "/" + name for name in sorted(FILES)]
        (stage / digest).write_text("\n".join(lines) + "\n", encoding="ascii", newline="\n")
        pkg.rename(out)
        for name in [tarname, digest]:
            (stage / name).rename(out.parent / name)
        print(lines[0])


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out-dir", type=Path, required=True, help="New package directory outside Git")
    args = parser.parse_args()
    build(args.out_dir.absolute())
