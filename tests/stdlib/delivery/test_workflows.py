"""Offline structural checks for both workflows, without importing a YAML wheel."""

from __future__ import annotations

import copy
import json
import os
import re
import subprocess
import sys
import tempfile
import unittest
from itertools import product
from pathlib import Path
from unittest.mock import patch

from dev.ci import bindings, bridge, build, gate
from vrfkit_tools.ops import audit, release

ROOT = Path(__file__).resolve().parents[3]


def workflow(source: str) -> dict:
    """Read the subset used here. Reject unknown structure and duplicate keys.

    The full GitHub expression and shell syntax check runs under actionlint.
    Keep this reader independent of site packages for the stdlib matrix.
    """
    lines = []
    anchors = {}
    for raw in source.splitlines():
        if not raw.strip() or raw.lstrip().startswith("#"):
            continue
        indent = len(raw) - len(raw.lstrip())
        if "\t" in raw or indent % 2:
            raise ValueError("ambiguous indentation")
        line = raw.strip().partition(" #")[0]
        if re.match(r"^- [\w-]+:", line):
            lines.append((indent, "-"))
            indent += 2
            line = line[2:]
        lines.append((indent, line))
    pos = 0

    def parse(depth):
        nonlocal pos
        sequence = lines[pos][1].startswith("-")
        result = [] if sequence else {}
        while pos < len(lines) and lines[pos][0] >= depth:
            indent, line = lines[pos]
            pos += 1
            if indent != depth or line.startswith("-") != sequence:
                raise ValueError("invalid nesting")
            if sequence:
                value = line[1:].strip()
            else:
                key, separator, value = line.partition(":")
                key, value = key.strip('"'), value.strip()
                if not separator or not re.fullmatch(r"[\w-]+", key) or key in result:
                    raise ValueError("invalid or duplicate key")
            anchor = None
            if value.startswith("&"):
                anchor = value[1:]
                if not re.fullmatch(r"[\w-]+", anchor) or anchor in anchors:
                    raise ValueError("bad anchor")
                value = ""
            if value in ("|", ">-"):
                parts = []
                while pos < len(lines) and lines[pos][0] > depth:
                    pad, text = lines[pos]
                    parts.append(" " * (pad - depth - 2) + text)
                    pos += 1
                if not parts:
                    raise ValueError("empty block")
                item = "\n".join(parts) + "\n" if value == "|" else " ".join(parts)
            elif value.startswith("*"):
                if value[1:] not in anchors:
                    raise ValueError("undefined anchor")
                item = anchors[value[1:]]
            elif not value:
                item = parse(depth + 2) if pos < len(lines) and lines[pos][0] > depth else None
            elif value.startswith(("[", '"')) or value in ("true", "false") or value.isdecimal():
                item = json.loads(value)
            else:
                if ": " in value:
                    raise ValueError("unquoted mapping in plain scalar")
                item = value
            if anchor:
                anchors[anchor] = item
            if sequence:
                result.append(item)
            else:
                result[key] = item
        return result

    if not lines:
        raise ValueError("empty workflow")
    parsed = parse(0)
    if pos != len(lines) or not isinstance(parsed, dict):
        raise ValueError("incomplete parse")
    return parsed


def commands(job):
    return "\n".join(step["run"] for step in job["steps"] if "run" in step)


class WorkflowPolicy(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        folder = ROOT / ".github/workflows"
        cls.ci = workflow((folder / "ci.yml").read_text(encoding="utf-8"))
        cls.release = workflow((folder / "release.yml").read_text(encoding="utf-8"))
        cls.jobs = cls.ci["jobs"]

    def test_reject_ambiguous_yaml(self):
        for bad in ("", "key: a\nkey: b", "x:\n child: 1", "x: *missing", "run: foo: text", "x: &one\nx2: &one"):
            with self.subTest(value=bad), self.assertRaises(ValueError):
                workflow(bad)

    def test_pins_checkouts_runners_and_job_structure(self):
        actions = {}
        for flow in (self.ci, self.release):
            self.assertEqual(flow["permissions"], {"contents": "read"})
            for name, job in flow["jobs"].items():
                if "uses" in job:
                    self.assertEqual((name, job["uses"]), ("verify", "./.github/workflows/ci.yml"))
                    continue
                runners = gate.OS if flow is self.ci else ("ubuntu-latest",)
                self.assertIn(job["runs-on"], (*runners, "$" + "{{ matrix.os }}"))
                self.assertGreater(job["timeout-minutes"], 0)
                self.assertTrue(job["steps"])
                self.assertNotIn("continue-on-error", job)
                for step in job["steps"]:
                    self.assertNotIn("continue-on-error", step)
                    self.assertNotEqual("uses" in step, "run" in step)
                    if "uses" not in step:
                        continue
                    action, version = step["uses"].split("@")
                    self.assertRegex(version, r"^[a-f0-9]{40}$")
                    self.assertEqual(actions.setdefault(action, version), version)
                    if action == "actions/checkout":
                        self.assertIs(step["with"]["persist-credentials"], False)
        self.assertEqual(set(actions), {
            "actions/checkout", "actions/setup-python", "dtolnay/rust-toolchain", "Swatinem/rust-cache",
            "actions/setup-node", "actions/setup-go", "actions/setup-dotnet",
            "softprops/action-gh-release", "actions/upload-artifact", "actions/download-artifact", "ilammy/msvc-dev-cmd",
        })

    def test_triggers_and_permissions(self):
        self.assertEqual(set(self.ci["on"]), {"pull_request", "push", "workflow_dispatch", "workflow_call"})
        self.assertEqual(set(self.ci["on"]["push"]), {"branches"})
        self.assertIn("main", self.ci["on"]["push"]["branches"])
        self.assertIsNone(self.ci["on"]["pull_request"])
        self.assertIn("github.run_id", self.ci["concurrency"]["group"])
        self.assertIn("github.ref_type == 'branch'", self.ci["concurrency"]["cancel-in-progress"])
        self.assertIn("github.ref != 'refs/heads/main'", self.ci["concurrency"]["cancel-in-progress"])
        self.assertEqual(set(self.release["on"]), {"push", "workflow_dispatch"})
        self.assertEqual(self.release["on"]["push"], {"tags": ["v*"]})
        dry = self.release["on"]["workflow_dispatch"]["inputs"]["dry_run"]
        self.assertEqual(dry["type"], "boolean")
        self.assertIs(dry["default"], True)
        self.assertIs(self.release["concurrency"]["cancel-in-progress"], False)
        for job in self.jobs.values():
            self.assertNotIn("permissions", job)
        jobs = self.release["jobs"]
        self.assertEqual({k: j["permissions"] for k, j in jobs.items() if "permissions" in j},
                         {"release": {"contents": "write"}})
        release = jobs["release"]
        self.assertIn("github.event_name == 'push' && 'release'", release["environment"])
        self.assertCountEqual(release["needs"], [
            "policy", "build-cli", "build-ffi", "build-python-wheels", "build-wasm-pkg",
        ])
        self.assertEqual(jobs["policy"]["needs"], "verify")
        for item in ("merge-base --is-ancestor", "origin/main", "git/ref/tags/", "^{commit}",
                     "validate_identity", "release verify", "--expected-sha256"):
            self.assertIn(item, commands(jobs["policy"]))
        for item in ("git/ref/tags/", "compare/", "sha256sum --strict --check", "REMOTE_OBJECT"):
            self.assertIn(item, commands(release))
        self.assertNotIn("cargo ", commands(release))
        self.assertFalse(any(s.get("uses", "").startswith("actions/checkout@") for s in release["steps"]))
        publish = release["steps"][-1]
        self.assertTrue(publish["uses"].startswith("softprops/action-gh-release@"))
        self.assertIn("needs.policy.outputs.prerelease", publish["with"]["prerelease"])
        self.assertIs(publish["with"]["overwrite_files"], False)
        self.assertIs(publish["with"]["fail_on_unmatched_files"], True)
        guard = ("github.event_name == 'push' && github.ref_type == 'tag' && "
                 "startsWith(github.ref, 'refs/tags/v') && !inputs.dry_run")
        self.assertEqual(publish["if"], guard)
        self.assertEqual(release["steps"][-2]["if"], guard)
        check = jobs["check-secrets"]
        self.assertEqual(check["needs"], "release")
        self.assertEqual(check["if"], guard)
        for registry, secret in (("crates", "CARGO_REGISTRY_TOKEN"), ("pypi", "PYPI_API_TOKEN"), ("npm", "NPM_TOKEN")):
            job = jobs["publish-" + registry]
            self.assertEqual(job["environment"], "release")
            self.assertTrue({"check-secrets", "release"}.issubset(job["needs"]))
            self.assertEqual(job["if"], f"needs.check-secrets.outputs.{registry} == 'true'")
            self.assertIn(f"secrets.{secret} != ''", check["steps"][0]["env"][registry.upper()])
            if registry != "crates":
                self.assertIn("sha256sum --strict --check SHA256SUMS.txt", commands(job))

    def test_release_targets_and_templates(self):
        jobs = self.release["jobs"]
        triples = {
            "linux-x64": ("ubuntu-latest", "x86_64-unknown-linux-gnu"),
            "linux-arm64": ("ubuntu-24.04-arm", "aarch64-unknown-linux-gnu"),
            "macos-arm64": ("macos-15", "aarch64-apple-darwin"),
            "macos-x64": ("macos-15-intel", "x86_64-apple-darwin"),
            "windows-x64": ("windows-latest", "x86_64-pc-windows-msvc"),
        }
        for name in ("build-cli", "build-ffi", "build-python-wheels"):
            rows = jobs[name]["strategy"]["matrix"]["include"]
            platforms = triples if name == "build-cli" else ("linux-x64", "macos-arm64", "windows-x64")
            self.assertCountEqual([r["platform"] for r in rows], platforms)
            for row in rows:
                self.assertEqual((row["os"], row["target"]), triples[row["platform"]])
        for name in ("build-cli", "build-ffi", "build-python-wheels", "build-wasm-pkg"):
            self.assertIn(".sha256", commands(jobs[name]))
            for step in jobs[name]["steps"]:
                if step.get("shell") == "python":
                    compile(step["run"], name, "exec")
        self.assertIn("--version", commands(jobs["build-cli"]))
        self.assertIn("verify_package", commands(jobs["build-cli"]))
        self.assertIn("manylinux_2_28", commands(jobs["build-python-wheels"]))
        # npm treats a bare dist/name as GitHub shorthand, even for tarballs.
        for name in ("build-wasm-pkg", "publish-npm"):
            command, = (line for line in commands(jobs[name]).splitlines() if line.startswith("npm publish "))
            self.assertIn('"./dist/vrfkit-browser-', command)
            self.assertEqual("--dry-run" in command, name == "build-wasm-pkg")
        root = ROOT / "packaging"
        scoop = json.loads((root / "scoop/vrfkit.json").read_text(encoding="ascii"))
        windows = scoop["architecture"]["64bit"]
        update = scoop["autoupdate"]["architecture"]["64bit"]
        self.assertEqual(windows["url"], update["url"].replace("$version", scoop["version"]))
        self.assertTrue(windows["url"].endswith(f'/v{scoop["version"]}/vrfkit-v{scoop["version"]}-windows-x64.zip'))
        self.assertEqual(update["hash"]["url"], "$url.sha256")
        winget = (root / "winget/yakisoba0728.vrfkit.yaml").read_text(encoding="ascii")
        self.assertIn("InstallerUrl: " + windows["url"], winget)
        self.assertIn("RelativeFilePath: " + scoop["bin"], winget)
        self.assertIn('InstallerSha256: "' + windows["hash"] + '"', winget)
        formula = (root / "homebrew/vrfkit.rb").read_text(encoding="ascii")
        for platform in triples.keys() - {"windows-x64"}:
            self.assertIn("vrfkit-v#{version}-" + platform + ".tar.gz", formula)
        self.assertEqual(len(re.findall(r'sha256 "[a-f0-9]{64}"', formula)), 4)

    def test_binding_versions_must_match_before_release(self):
        self.assertIn("check_binding_versions(version)", commands(self.release["jobs"]["policy"]))
        version = release.workspace_version()
        build.check_binding_versions(version)
        paths = ("crates/vrfkit-ffi/Cargo.toml", "crates/vrfkit-node/Cargo.toml",
                 "crates/vrfkit-node/package.json", "bindings/csharp/Vrfkit.Net/Vrfkit.Net.csproj")
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            for name in paths:
                (root / name).parent.mkdir(parents=True, exist_ok=True)
                (root / name).write_bytes((ROOT / name).read_bytes())
            # The independently versioned Python SDK is intentionally absent.
            build.check_binding_versions(version, root)
            for name in paths:
                path = root / name
                original = path.read_bytes()
                path.write_bytes(original.replace(version.encode(), b"0.0.0-mismatch", 1))
                with self.subTest(name=name), self.assertRaises(ValueError):
                    build.check_binding_versions(version, root)
                path.write_bytes(original)

    def test_release_checks_the_extracted_ffi_libraries_and_both_headers(self):
        job = self.release["jobs"]["build-ffi"]
        script = commands(job)
        self.assertIn('build_ffi(root, "--release", "--target", target)', script)
        self.assertTrue(any(step.get("uses", "").startswith("ilammy/msvc-dev-cmd@")
                            and step.get("if") == "runner.os == 'Windows'" for step in job["steps"]))
        for header in audit.HEADERS:
            self.assertIn(f'files["include/{header}"]', script)
        self.assertLess(script.index("_write(archive, files)"), script.index("shutil.unpack_archive(archive"))
        self.assertLess(script.index("shutil.unpack_archive(archive"),
                        script.index('check_ffi(extracted, extracted / "include", libraries)'))
        smoke = (ROOT / "crates/vrfkit-ffi/tests/c_smoke.c").read_text(encoding="ascii")
        self.assertEqual(set(re.findall(r"\b(vrfkit_\w+)\(", smoke)), audit.SYMBOLS)
        self.assertIn("vrfkit_abi_version() == VRFKIT_ABI_VERSION", smoke)
        self.assertEqual(len(audit.SYMBOLS), 12)

    def test_ffi_checks_require_the_staged_headers_and_all_twelve_names(self):
        with tempfile.TemporaryDirectory() as temp:
            folder = Path(temp)
            include = folder / "include"
            include.mkdir()
            for name in audit.HEADERS:
                with self.subTest(header=name), self.assertRaises(FileNotFoundError):
                    bindings.check_ffi(folder, include, [])
                (include / name).write_bytes((ROOT / "crates/vrfkit-ffi/include" / name).read_bytes())
            for missing in audit.SYMBOLS:
                listing = "\n".join(f"{name} T 0 10" for name in audit.SYMBOLS - {missing})
                with (
                    self.subTest(missing=missing),
                    patch.object(sys, "platform", "linux"),
                    patch.object(subprocess, "check_output", return_value=listing),
                    self.assertRaisesRegex(ValueError, "12 ABI"),
                ):
                    bindings.check_ffi(folder, include, [])
            for platform, library, archive, line in (
                ("linux", "libvrfkit_ffi.so", "libvrfkit_ffi.a", "{} T 0 10"),
                ("darwin", "libvrfkit_ffi.dylib", "libvrfkit_ffi.a", "_{}"),
                ("win32", "vrfkit_ffi.dll.lib", "vrfkit_ffi.lib", "1 0 00000001 {}"),
            ):
                listing = "\n".join(line.format(name) for name in audit.SYMBOLS)
                with (
                    self.subTest(platform=platform),
                    patch.object(sys, "platform", platform),
                    patch.object(subprocess, "check_output", return_value=listing),
                    patch.object(subprocess, "run") as run,
                    patch("builtins.print"),
                ):
                    bindings.check_ffi(folder, include, ["native-link-flag"])
                    self.assertEqual(run.call_count, 6)
                    for call, file in zip(run.call_args_list[::2], (library, archive, library), strict=True):
                        self.assertIn(include, call.args[0])
                        self.assertIn(folder / file, call.args[0])
                        self.assertEqual("native-link-flag" in call.args[0], file == archive)

    def test_job_dependencies_and_matrix_population(self):
        self.assertEqual(set(self.jobs), gate.REQUIRED | {"ci-complete"})
        final = self.jobs["ci-complete"]
        self.assertIn("always()", final["if"])
        self.assertCountEqual(final["needs"], set(self.jobs) - {"ci-complete"})
        self.assertIn("toJSON(needs)", final["steps"][-1]["env"]["JOB_RESULTS"])
        self.assertIn("dev/ci/gate.py", commands(final))
        matrices = {name for name, job in self.jobs.items() if "strategy" in job}
        self.assertEqual(matrices, gate.MATRICES.keys())
        for name, job in self.jobs.items():
            if name not in {"windows-smoke", "ci-complete"}:
                self.assertNotIn("needs", job)
            if name in matrices:
                self.assertIs(job["strategy"]["fail-fast"], False)
                matrix = job["strategy"]["matrix"]
                rows = [dict(zip(matrix, values, strict=True)) for values in product(*matrix.values())]
                self.assertCountEqual(rows, gate.MATRICES[name])
                self.assertEqual(set(job["outputs"]), {f"row{i}" for i in range(len(rows))})
                self.assertEqual(job["steps"][-1]["id"], "record")
                self.assertIn("gate.py record", job["steps"][-1]["run"])

    def test_install_rust_before_cache_and_configure_standalone_workspaces(self):
        variants = []
        for job in self.jobs.values():
            tools = [s.get("uses", "").partition("@")[0] for s in job["steps"]]
            if "Swatinem/rust-cache" not in tools:
                continue
            index = tools.index("Swatinem/rust-cache")
            self.assertLess(tools.index("dtolnay/rust-toolchain"), index)
            cache = job["steps"][index]["with"]
            for marker in ("runner.os", "runner.arch", "steps.rust.outputs.cachekey", "CACHE_VARIANT",
                           "Cargo.lock", ".cargo/config.toml"):
                self.assertIn(marker, cache["key"])
            self.assertIn("refs/heads/main", cache["save-if"])
            variants.append(job["env"]["CACHE_VARIANT"])
        self.assertEqual(len(set(variants)), len(variants))
        for job, path in (("ffi-c-abi", "vrfkit-ffi"), ("python-sdk", "vrfkit-py"), ("node-addon", "vrfkit-node"),
                          ("go-cgo", "vrfkit-ffi"), ("dotnet", "vrfkit-ffi"),
                          ("synth-suite", "vrf-synth-suite"), ("resilience-tests", "vrf-resilience-tests")):
            self.assertIn("crates/" + path, self.jobs[job]["env"]["CARGO_WORKSPACES"])
        self.assertNotRegex(commands(self.jobs["hygiene"]) + commands(self.jobs["docs"]),
                            r"cargo [^\n]*(?: build| doc | test | check )")
        self.assertIn("fmt --all --check", commands(self.jobs["hygiene"]))
        self.assertIn("audit shims --check", commands(self.jobs["hygiene"]))

    def test_required_host_bindings_build_and_run_on_their_native_runners(self):
        node = self.jobs["node-addon"]
        self.assertEqual(node["strategy"]["matrix"], {"os": list(gate.OS)})
        setup, = [step["with"] for step in node["steps"] if step.get("uses", "").startswith("actions/setup-node@")]
        self.assertEqual(setup["node-version"], "24")
        self.assertIs(setup["package-manager-cache"], False)
        runs = [s["run"] for s in node["steps"] if s.get("working-directory") == "crates/vrfkit-node"]
        self.assertIn("cargo +1.86.0 clippy --locked --all-targets -- -D warnings", runs)
        self.assertIn("cargo +1.86.0 test --locked", runs)
        self.assertLess(runs.index("npm run build"), runs.index("npm test"))
        for command in ("npm pack", "npm install --ignore-scripts", "tsc --strict", "node consumer.mjs"):
            self.assertIn(command, runs[-1])
        for name, folder, command in (("go-cgo", "go", "go test -count=1 ./..."),
                                      ("dotnet", "csharp", "dotnet test Vrfkit.Net.Tests -c Release")):
            job = self.jobs[name]
            self.assertEqual(job["runs-on"], "ubuntu-24.04")
            self.assertEqual(job["env"]["CARGO_TARGET_DIR"], "${{ github.workspace }}/target/ffi")
            script = commands(job)
            build_ffi = "cargo +1.86.0 build --manifest-path crates/vrfkit-ffi/Cargo.toml --release --locked"
            self.assertLess(script.index(build_ffi), script.index(command))
            step = job["steps"][-1]
            self.assertIn(command, step["run"])
            self.assertEqual(step["working-directory"], "bindings/" + folder)
            self.assertEqual(step["env"]["LD_LIBRARY_PATH"], "${{ env.CARGO_TARGET_DIR }}/release")
        go = self.jobs["go-cgo"]["steps"][-1]["env"]
        self.assertEqual(go["CGO_ENABLED"], "1")
        self.assertEqual(go["CGO_LDFLAGS"], "-L" + go["LD_LIBRARY_PATH"])
        dotnet = self.jobs["dotnet"]["steps"]
        sdk, = [s for s in dotnet if s.get("uses", "").startswith("actions/setup-dotnet@")]
        self.assertEqual(sdk["with"]["dotnet-version"], "8.0.x")
        self.assertEqual(dotnet[-1]["env"]["SDK_VERSION"], "${{ steps.dotnet.outputs.dotnet-version }}")
        self.assertIn('globaljson --sdk-version "$SDK_VERSION"', dotnet[-1]["run"])

    def test_sdk_optional_converters_and_types_follow_the_minimal_install(self):
        job = self.jobs["python-sdk"]
        step, = [step for step in job["steps"] if "typing_contract.py" in step.get("run", "")]
        self.assertEqual(step["if"], "runner.os == 'Linux'")
        self.assertEqual(step["shell"], "bash")
        self.assertLess(commands(job).index("dev.ci.bindings sdk"), commands(job).index("pandas=="))
        for package in ("pandas", "polars", "duckdb", "mypy"):
            self.assertRegex(step["run"], rf"\b{package}==\d+\.\d+\.\d+\b")
        self.assertIn("-r dev/ci/python-3.12.txt", step["run"])
        self.assertIn('cd "$RUNNER_TEMP"', step["run"])
        self.assertIn('python -I -B -W error -m unittest discover -s "$tests" 2>&1 |', step["run"])
        self.assertIn("dev/ci/suite.py", step["run"])
        self.assertIn('mypy --strict "$tests/typing_contract.py"', step["run"])

    def test_pinned_python_lanes_and_empty_discovery_guard(self):
        script = commands(self.jobs["python-bridge"])
        self.assertLess(script.index("-B -S -W error -m unittest discover -s tests/stdlib"), script.index("pip install"))
        self.assertLess(script.index("pip check"), script.index("-B -W error -m unittest discover -s tests/parquet"))
        self.assertIn("e1359b63d851858e70c50cac4d01bf58a23dbc8b", commands(self.jobs["bridge"]))
        self.assertIn("python -I -B -W error dev/ci/bridge.py --suite tests/bridge", commands(self.jobs["bridge"]))
        for name in ("python-bridge", "python-sdk", "bridge", "public-linux", "synth-suite"):
            setup, = [step["with"] for step in self.jobs[name]["steps"]
                      if step.get("uses", "").startswith("actions/setup-python@")]
            self.assertIn("PIP_CACHE", setup["cache"])
            self.assertIn("dev/ci/", setup["cache-dependency-path"])
        for version in gate.PYTHON:
            path = ROOT / "dev/ci" / f"python-{version}.txt"
            requirements = set(path.read_text().splitlines())
            self.assertEqual(len(requirements), 2)
            for spec in requirements:
                self.assertRegex(spec, r"^(pyarrow|numpy)==\d+\.\d+\.\d+$")
            if version == "3.11":
                self.assertEqual(requirements, {"pyarrow==15.0.2", "numpy==1.26.4"})
        for total in (0, 1, 231):
            proc = subprocess.run([sys.executable, "-B", "-S", ROOT / "dev/ci/suite.py"],
                                  capture_output=True, check=False, input=f"Ran {total} tests in 0s\n".encode())
            self.assertEqual(proc.returncode == 0, total > 0)

    def test_suite_guard_rejects_skipped_tests_even_if_unittest_reports_success(self):
        for summary, ok in (("OK", True), ("OK (skipped=1)", False),
                            ("OK (expected failures=1, skipped=2)", False)):
            output = f"Ran 3 tests in 0.1s\n\n{summary}\n".encode()
            process = subprocess.run([sys.executable, "-B", "-S", ROOT / "dev/ci/suite.py"],
                                     capture_output=True, input=output, check=False)
            self.assertEqual(process.stdout.splitlines(), output.splitlines())
            self.assertEqual(process.returncode == 0, ok)

    def test_install_tools_keeps_setuptools_metadata_out_of_adapter_tree(self):
        for job in ("bridge", "public-linux"):
            script = commands(self.jobs[job])
            self.assertIn("dev/ci/bridge.py --install-tools", script)
            self.assertNotIn("pip install --no-build-isolation --no-deps .", script)

        def install(args, *, cwd, check):
            self.assertTrue(check)
            self.assertEqual(args[-1], cwd)
            self.assertIn("--no-index", args)
            self.assertNotEqual(cwd, ROOT)
            for name in ("pyproject.toml", "LICENSE", "NOTICE.md", "vrfkit_tools/contracts/routes.v1.json"):
                self.assertEqual((cwd / name).read_bytes(), (ROOT / name).read_bytes())
            (cwd / "vrfkit_tools.egg-info").mkdir()

        with patch.object(bridge.subprocess, "run", side_effect=install) as pip:
            bridge.install_tools()
            pip.assert_called_once()
            self.assertFalse(pip.call_args.kwargs["cwd"].exists())

    def test_sdk_audits_the_new_wheel_before_replacing_any_installed_copy(self):
        with patch.object(build, "tree"), patch("vrfkit_tools.ops.smoke.public_fixture"), \
                patch("vrfkit_tools.ops.notices.verify_artifact") as notices, \
                patch.object(bindings.subprocess, "run") as run:
            def build_wheel(args, **kwargs):
                if "maturin" in args:
                    self.assertIn("--locked", args)
                    self.assertIn("--remap-path-prefix=", kwargs["env"]["CARGO_ENCODED_RUSTFLAGS"])
                    (args[-1] / "sdk.whl").touch()
                if "install" in args:
                    notices.assert_called_once_with(args[-1])
                    raise subprocess.CalledProcessError(1, args)

            run.side_effect = build_wheel
            with self.assertRaises(subprocess.CalledProcessError):
                bindings.sdk()
            _, audit, install = run.call_args_list
            self.assertEqual(audit.args[0][-2], ROOT / "crates/vrfkit-py/tests/audit_wheel.py")
            self.assertTrue(audit.kwargs["check"])
            self.assertEqual(audit.args[0][-1], install.args[0][-1])
            self.assertIn("--force-reinstall", install.args[0])
            self.assertIn("--no-index", install.args[0])

    def test_vendor_copy_has_its_own_workspace_and_reviewed_lock(self):
        def test_copy(args, *, cwd, check, env):
            self.assertTrue(check)
            self.assertIn("--locked", args)
            self.assertNotEqual(cwd, ROOT / "vendor/oozextract")
            self.assertEqual((cwd / "Cargo.toml").read_bytes(), (ROOT / "vendor/oozextract/Cargo.toml").read_bytes())
            self.assertIn(b'[workspace]', (cwd.parent / "Cargo.toml").read_bytes())
            self.assertEqual((cwd.parent / "Cargo.lock").read_bytes(), (ROOT / "dev/ci/oozextract.lock").read_bytes())
            self.assertTrue(env["CARGO_TARGET_DIR"])

        with patch.object(build.subprocess, "run", side_effect=test_copy) as cargo:
            build.vendor()
            cargo.assert_called_once()
            self.assertFalse(cargo.call_args.kwargs["cwd"].exists())

    def test_isolated_rust_lanes_and_portable_build_controls(self):
        for job in ("rust", "rust-core"):
            self.assertIn("cargo +", commands(self.jobs[job]))
            self.assertIn("--locked", commands(self.jobs[job]))
        self.assertIn("test --workspace --all-features", commands(self.jobs["rust"]))
        self.assertIn("test -p vrfkit --no-default-features", commands(self.jobs["rust-core"]))
        self.assertIn("--workspace --examples", commands(self.jobs["rust-default"]))
        self.assertEqual(self.ci["env"]["CARGO_PROFILE_TEST_DEBUG_ASSERTIONS"], "true")
        self.assertIn("vrf-container --no-default-features", commands(self.jobs["features"]))
        self.assertIn("build.py contract", commands(self.jobs["features"]))
        self.assertIn("--all-targets --all-features --locked -- -D warnings", commands(self.jobs["clippy"]))
        self.assertEqual(self.jobs["rustdoc"]["env"]["RUSTDOCFLAGS"], "-D warnings")
        self.assertIn("--all-features --doc --locked", commands(self.jobs["doctests"]))
        self.assertIn("/target/debug/vrfkit", self.jobs["synth-suite"]["env"]["VRFKIT_EXE"])
        bounds = self.jobs["resilience-tests"]["steps"][-1]["env"]["CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER"]
        self.assertIn("10s prlimit --as=536870912", bounds)
        browser = commands(self.jobs["wasm-browser"])
        self.assertEqual(browser.count("--target wasm32-unknown-unknown"), 3)
        self.assertIn("--no-default-features --features vrfview-browser", browser)
        self.assertIn("toolchain.py wasm-bindgen wasm-opt", browser)
        self.assertIn("build.py browser-env", browser)
        with tempfile.TemporaryDirectory() as temp:
            out = Path(temp) / "runner"
            with patch.dict(os.environ, {"GITHUB_ENV": str(out)}):
                build.browser_env()
            name, flags = out.read_text(encoding="utf-8").rstrip("\n").split("=", 1)
            self.assertEqual(name, "CARGO_ENCODED_RUSTFLAGS")
            self.assertEqual(flags.split("\x1f")[:2], ["-C", "link-arg=--max-memory=268435456"])
            self.assertIn("--remap-path-prefix=" + str(ROOT) + "=vrfkit", flags)

    def test_forbidden_crates_are_rejected_in_each_resolution(self):
        for forbidden in ("arrow-array", "flate2", "parquet", "wasi", "wasip2", "zstd-sys", "getrandom"):
            text = "vrfkit v1\n" + forbidden + " v1\n"
            with patch.object(build.subprocess, "check_output", return_value=text), self.assertRaises(ValueError):
                build.tree("vrfkit", forbidden=build.BROWSER_FORBIDDEN)
        for bad in ("", "other v1\n", "vrfkit-wasm v1\nwasm-bindgen v0.2.127\n"):
            with patch.object(build.subprocess, "check_output", return_value=bad), self.assertRaises(ValueError):
                build.tree("vrfkit-wasm")

    def test_shipping_artifact_is_built_once_then_checked_independently(self):
        build, smoke = self.jobs["windows-package"], self.jobs["windows-smoke"]
        self.assertEqual(smoke["needs"], "windows-package")
        self.assertEqual(commands(build).count("build --locked --release"), 1)
        self.assertNotIn(" test ", commands(build))
        self.assertNotIn("cargo", commands(smoke))
        self.assertIn("--expected-sha256", commands(smoke))
        self.assertIn("--smoke --public", commands(smoke))
        self.assertEqual(smoke["steps"][-1]["env"]["PYTHONIOENCODING"], "cp949:strict")
        self.assertIn("needs.windows-package.outputs.windows_zip_sha256",
                      smoke["steps"][-1]["env"]["EXPECTED_SHA256"])
        self.assertEqual(set(build["outputs"]), {"windows_zip_sha256", "package_tag"})
        self.assertEqual(set(build["outputs"]), set(self.ci["on"]["workflow_call"]["outputs"]))
        self.assertIn("-p vrfkit -p vrf-decode --lib", commands(self.jobs["windows-release-tests"]))
        self.assertIn("-p vrfkit -p vrf-decode --test contract", commands(self.jobs["windows-release-tests"]))


class CompletionGate(unittest.TestCase):
    def setUp(self):
        self.results = {name: {"result": "success", "outputs": {}} for name in gate.REQUIRED}
        for family, rows in gate.MATRICES.items():
            self.results[family]["outputs"] = {f"row{i}": json.dumps(row) for i, row in enumerate(rows)}
        self.results["windows-package"]["outputs"] = {"package_tag": "v1.0.0", "windows_zip_sha256": "e" * 64}
        for job in ("public-linux", "wasm-browser"):
            self.results[job]["outputs"]["viewer_sha256"] = "c" * 64

    def test_independent_browser_and_native_digest_receipts(self):
        workflow_ci = workflow((ROOT / ".github/workflows/ci.yml").read_text(encoding="utf-8"))
        for job in ("public-linux", "wasm-browser"):
            config = workflow_ci["jobs"][job]
            self.assertEqual(config["steps"][-1]["id"], "viewer")
            self.assertIn("steps.viewer.outputs.viewer_sha256", config["outputs"]["viewer_sha256"])
            for outputs in ({}, {"viewer_sha256": "b" * 64}, {"viewer_sha256": ""}):
                data = copy.deepcopy(self.results)
                data[job]["outputs"] = outputs
                with self.assertRaisesRegex(ValueError, "viewer hashes"):
                    gate.check(data)
        for job in ("public-linux", "wasm-browser"):
            self.results[job]["outputs"]["viewer_sha256"] = "invalid"
        with self.assertRaisesRegex(ValueError, "viewer hashes"):
            gate.check(self.results)

    def test_exact_success_required_even_on_cancellation(self):
        gate.check(self.results)
        with self.assertRaises(ValueError):
            gate.check({})
        for job in self.results:
            for outcome in ("failure", "cancelled", "skipped", None, ""):
                data = copy.deepcopy(self.results)
                data[job]["result"] = outcome
                with self.subTest(job=job, outcome=outcome), self.assertRaises(ValueError):
                    gate.check(data)
            data.pop(job)
            with self.assertRaises(ValueError):
                gate.check(data)

    def test_matrix_child_cannot_be_removed_or_substituted(self):
        for family in gate.MATRICES:
            data = copy.deepcopy(self.results)
            outputs = data[family]["outputs"]
            outputs["row0"] = outputs["row1"]
            with self.subTest(family=family), self.assertRaises(ValueError):
                gate.check(data)
            del outputs["row1"]
            with self.assertRaises(ValueError):
                gate.check(data)
        self.results["windows-package"]["outputs"]["windows_zip_sha256"] = ""
        with self.assertRaises(ValueError):
            gate.check(self.results)

    def test_matrix_records_are_one_line_and_handle_arbitrary_completion_order(self):
        with tempfile.TemporaryDirectory() as temp:
            output = Path(temp) / "outputs"
            for row, matrix in enumerate(reversed(gate.MATRICES["rust"])):
                gate.record({"GITHUB_JOB": "rust", "ROW_INDEX": str(row), "ROW": json.dumps(matrix, indent=2),
                             "GITHUB_OUTPUT": str(output)})
            self.results["rust"]["outputs"] = dict(line.split("=", 1) for line in output.read_text().splitlines())
            gate.check(self.results)
            with self.assertRaises(ValueError):
                gate.record({"GITHUB_JOB": "rust", "ROW_INDEX": "0", "ROW": "{}", "GITHUB_OUTPUT": str(output)})
