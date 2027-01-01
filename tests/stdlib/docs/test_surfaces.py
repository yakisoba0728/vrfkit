"""Compare the public manual to the checkout without loading optional native modules."""

from __future__ import annotations

import argparse
import ast
import json
import re
import runpy
import shlex
import tomllib
import unittest

from tests.stdlib.docs.support import run
from vrfkit_tools.cli import bridge, build_parser
from vrfkit_tools.core.builds import SAMPLED_29, SUPPORTED_BRANCHES
from vrfkit_tools.core.mode_evidence import OBSERVED
from vrfkit_tools.extract import _views
from vrfkit_tools.ops import audit, docs


def read(path: str) -> str:
    return (docs.ROOT / path).read_text(encoding="utf-8")


def flags(text: str) -> set[str]:
    return set(re.findall(r"(?<![\w-])--?[a-zA-Z][\w-]*", text))


def routes(parser, path=()):
    yield path, parser
    for action in parser._actions:
        if isinstance(action, argparse._SubParsersAction):
            for name, child in action.choices.items():
                yield from routes(child, (*path, name))


class CommandGuide(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        guide = read("docs/USAGE.md")
        native, python = guide.split("## Python commands\n")
        cls.native = native.split("## Native CLI\n")[1]
        cls.python = python.split("## Exit codes\n")[0]

    def test_python_help_and_documented_options_for_each_route(self):
        rows = re.findall(r"(?m)^\| `([^`]+)` \| (.*) \|$", self.python)
        self.assertCountEqual((name for name, _ in rows), docs._PYTHON)
        documented = {name: flags(body) for name, body in rows}
        shared = self.python.split("### Extraction, conversion and batch work\n")[1].split("```sh")[0]
        for name in ("extract", "match-report", "jsonl", "valplay"):
            self.assertIn(f"`{name}`", shared)
            documented[name].update(flags(shared))
        actual = {}
        for path, parser in routes(build_parser()):
            name = " ".join(path)
            with self.subTest(route=name):
                status, output, errors = run(*path, "--help")
                self.assertEqual((status, errors), (0, ""))
                self.assertIn(parser.prog, output)
                options = {flag for action in parser._actions for flag in action.option_strings}
                self.assertLessEqual(options, flags(output))
                if not any(isinstance(a, argparse._SubParsersAction) for a in parser._actions):
                    actual[name] = options - {"-h", "--help"}
        self.assertEqual(actual.keys(), documented.keys())
        for name, options in actual.items():
            with self.subTest(route=name):
                self.assertEqual(documented[name], options)

    def test_extraction_names_destinations_and_checkpoint_options(self):
        inventory = self.python.split("| Output | View names |\n")[1].split("\n\n")[0]
        rows = {
            label: set(re.findall(r"`(\w+)`", names))
            for label, names in re.findall(r"(?m)^\| ([^|]+) \| (.*) \|$", inventory)
        }
        self.assertEqual(rows["Parquet"], _views.PARQUET | {"round_rewards"})
        self.assertEqual(rows["JSON"], _views.ALL_VIEWS - _views.ALL_DIRECTORIES - rows["Parquet"])
        self.assertEqual(rows["Directory requiring checkpoint fields"], _views.CHECKPOINT_REQUIRED)
        self.assertEqual(rows["Directory"], _views.ALL_DIRECTORIES - _views.CHECKPOINT_REQUIRED)
        scope = self.python.split("`--with-checkpoints` opts in for ")[1].split(".")[0]
        self.assertCountEqual(re.findall(r"`(\w+)`", scope), _views.OPTIONS["with_checkpoints"])

    def test_checkout_operations_use_the_repository_module(self):
        source_only = {"release", "audit", "notices", "docs", "smoke"}
        for page in docs.INVENTORY:
            for block in docs._parse(read(page)).blocks:
                if block.language in ("sh", "bash", "shell"):
                    for line in block.body.splitlines():
                        args = shlex.split(line, comments=True)
                        if args[:1] == ["vrfkit-tools"]:
                            self.assertNotIn(args[1], source_only, (page, block.line))

    def test_version_bump_rebuilds_the_browser_contract_before_pinning_adapters(self):
        release = docs._parse(read("docs/RELEASE.md"))
        commands = [shlex.split(line) for block in release.blocks if block.language == "sh"
                    for line in block.body.splitlines()]
        tools = ["python3", "-B", "-S", "-m", "vrfkit_tools"]
        sequence = [
            [*tools, "notices", "generate"],
            ["cargo", "+1.86.0", "run", "--locked", "-q", "-p", "vrf-decode", "--example",
             "export_contract", "--", "--out", "vrfkit_tools/contracts/routes.v1.json"],
            ["python3", "-B", "-S", "dev/ci/build.py", "contract"],
            [*tools, "audit", "shims", "--write"],
            [*tools, "audit", "shims", "--check"],
        ]
        self.assertEqual([cmd for cmd in commands if cmd in sequence], sequence)
        packages = self.python.split("### Release packages\n")[1]
        for phrase in ("local producer archives", "release create", "SHA256SUMS.txt",
                       "RELEASE.md#verify-the-github-release"):
            self.assertIn(phrase, packages)

    def test_native_sections_and_examples_follow_compiled_help_source(self):
        source = read("crates/vrfkit/src/cli/help.rs").split("SUBCOMMANDS:")[0]
        usage = re.sub(r"\n +(?=\[--)", " ", source)
        expected = {name: flags(body) for name, body in
                    re.findall(r"vrfkit (\w+)\s+(?:<file\.vrf>|\[DIR\])(.*)", usage)}
        intro, *sections = re.split(r"(?m)^### (\w+)\n", self.native)
        self.assertCountEqual(sections[::2], docs._NATIVE)
        documented = {name: flags(body) for name, body in zip(sections[::2], sections[1::2], strict=True)}
        self.assertEqual(documented["timeline"], {"--categories", "--json", "--partial"})
        self.assertEqual(documented["validate"], {"--diagnostics", "--json", "--redact-identifiers"})
        # The guide covers both CLI generations. Use the command parser,
        # independently of the help text, to select the applicable surface.
        available = documented.copy()
        if not re.search(r'(?m)^\s*"timeline"\s*=>', read("crates/vrfkit/src/cli/args.rs")):
            del available["timeline"]
            available["validate"] = documented["validate"] - {"--json"}
        self.assertEqual(available, expected)
        common = flags(usage) - set.union(*expected.values())
        self.assertLessEqual(common, flags(intro))

        for page in docs.INVENTORY:
            for block in docs._parse(read(page)).blocks:
                if block.language not in ("sh", "bash", "shell"):
                    continue
                for line in block.body.replace("\\\n", " ").splitlines():
                    args = shlex.split(line, comments=True)
                    if args[:1] != ["vrfkit"]:
                        continue
                    with self.subTest(page=page, line=block.line, command=args[1]):
                        if args[1] in common:
                            self.assertEqual(len(args), 2)
                            continue
                        options = args[2:args.index("--") if "--" in args else None]
                        self.assertLessEqual(flags(" ".join(options)), documented[args[1]] | common)


class EvidenceGuides(unittest.TestCase):
    def test_adapter_output_shapes_flags_and_build_keywords(self):
        text = read("docs/REVIEW_V1.md").split("## Bridge adapters\n")[1]
        rows = re.findall(r"(?m)^\| `(\w+)\.py` \| ([^|]+) \| ([^|]+) \|$", text)
        self.assertCountEqual([stem for stem, _, _ in rows], bridge.MODULES)
        for stem, shape, detail in rows:
            with self.subTest(adapter=stem):
                if stem in bridge._PRODUCERS:
                    self.assertCountEqual(re.findall(r"`(\w+)=False`", shape), bridge._PRODUCERS[stem])
                    continue
                name = stem.removeprefix("extract_")
                expected = {f"--{key.replace('_', '-')}" for key, views in _views.OPTIONS.items() if name in views}
                if name == "active_effects":
                    expected.add("--tracks")
                self.assertEqual(flags(detail), expected)
                expected_shape = "Parquet" if name in _views.PARQUET else "JSON"
                self.assertEqual(shape, "Directory" if name in _views.DIRECTORIES else expected_shape)
                self.assertEqual("Requires checkpoint fields" in detail, name in _views.CHECKPOINT_REQUIRED)

    def test_measured_mode_builds(self):
        text = read("docs/PATCH_ONBOARDING.md").split("## Inspect and verify modes\n")[1]
        profiles = dict(re.findall(r"(?ms)^- `(\w+)` covers (.*?)(?=\n- |\n\n)", text))
        self.assertEqual(profiles.keys(), OBSERVED.keys())
        for name, builds in OBSERVED.items():
            with self.subTest(mode=name):
                listed = re.findall(r"(?:china-)?\d+\.\d+", profiles[name])
                expected = SAMPLED_29 - builds if "all except" in profiles[name] else builds
                self.assertCountEqual(listed, [b.removeprefix("++Ares-Core+release-") for b in expected])


def exports(tree):
    names = next(node.value for node in tree.body if isinstance(node, ast.Assign)
                 and any(isinstance(t, ast.Name) and t.id == "__all__" for t in node.targets))
    return ast.literal_eval(names)


class BindingReference(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.guide = read("docs/BINDINGS.md")
        cls.declarations = [b.body for b in docs._parse(cls.guide).blocks if b.language == "text"]

    def test_facade_features_match_the_manifest(self):
        features = tomllib.loads(read("crates/vrfkit/Cargo.toml"))["features"]
        rust = read("docs/RUST_API.md")
        section = rust.split("## Install and select features\n")[1].split("## Read a match\n")[0]
        rows = re.findall(r"(?m)^\| `([\w-]+)`( \(default\))? \|", section)
        self.assertCountEqual([name for name, _ in rows], features.keys() - {"default"})
        self.assertCountEqual([name for name, default in rows if default], features["default"])
        self.assertIn("default-features = false", section)

    def test_c_prototypes_match_the_shipping_header(self):
        headers = [read("crates/vrfkit-ffi/include/" + name) for name in audit.HEADERS]
        audit.check_header(*headers)
        header = re.sub(r"/\*.*?\*/", "", "\n".join(headers), flags=re.DOTALL)
        prototypes = re.findall(r"(?m)^[\w *]+\bvrfkit_\w+\([^;]*\);", header)
        example, = (text for text in self.declarations if "vrfkit_abi_version" in text)
        self.assertCountEqual(re.findall(r"\b(vrfkit_\w+)\(", example), audit.SYMBOLS)
        self.assertCountEqual([" ".join(proto.split()) for proto in prototypes], example.splitlines())
        codes = re.findall(r"(?m)^#define (VRFKIT_STATUS_\w+)\s+(\d+)u$", header)
        table = re.findall(r"(?m)^\| (\d+) \| `(VRFKIT_STATUS_\w+)` \|", self.guide)
        self.assertCountEqual(table, [(number, macro) for macro, number in codes])

    def test_browser_callbacks_and_optional_redaction_match_generated_types(self):
        rust = read("crates/vrfkit-wasm/src/web.rs")
        types = rust.split('const TYPES: &str = r#"')[1].split('"#;')[0]
        self.assertRegex(rust, r"#\[wasm_bindgen\]\s+pub fn abi_version\(\) -> u32 \{\s+1\s+\}")
        example, = (text for text in self.declarations if "export type ReadAt" in text)

        def signatures(text):
            return [" ".join(item.split()) for item in text.split(";") if item.strip()]

        self.assertCountEqual(signatures(example), signatures(types) + ["export function abi_version(): number"])

    def test_browser_policy_matches_the_portable_contract(self):
        version = tomllib.loads(read("Cargo.toml"))["workspace"]["package"]["version"]
        make_policy = runpy.run_path(str(docs.ROOT / "crates/vrfkit-wasm/policy.py"))["browser_policy"]
        contract = json.loads(read("vrfkit_tools/contracts/routes.v1.json"))
        policy = make_policy(version)
        self.assertEqual(policy, contract["browser_policy"])
        self.assertEqual(len(contract["builds"]), 29)
        self.assertEqual(len(policy["builds"]), 35)
        self.assertEqual(set(policy["builds"]), SUPPORTED_BRANCHES)

    def test_sdk_exports_defaults_and_stub_returns(self):
        base = "crates/vrfkit-py/python/vrfkit/__init__."
        runtime, stub = (ast.parse(read(base + suffix)) for suffix in ("py", "pyi"))
        public = exports(runtime)
        self.assertCountEqual(public, exports(stub))
        sdk = self.guide.split("## Python SDK\n")[1].split("## Browser worker\n")[0]
        for name in public:
            self.assertRegex(sdk, rf"\b{re.escape(name)}\b")
        for suffix in ("py", "pyi"):
            docs._sdk_api(read(base + suffix).encode())

        calls = {n.name: n for n in runtime.body if isinstance(n, ast.FunctionDef) and n.name in public}
        declared = {n.name: n for n in stub.body if isinstance(n, ast.FunctionDef)}
        # The registry functions are imported directly from the compiled extension.
        self.assertEqual(declared.keys() - calls.keys(), {"supported_routes", "supported_builds"})
        native = read("crates/vrfkit-py/src/lib.rs")
        for name in ("supported_routes", "supported_builds"):
            self.assertRegex(native, rf"wrap_pyfunction!\(\s*{name}\s*,")
        self.assertCountEqual(public, [*declared, "MAX_INPUT_BYTES",
                                      *(n.name for n in stub.body if isinstance(n, ast.ClassDef))])
        signatures = []
        for name, node in declared.items():
            with self.subTest(method=name):
                self.assertIn(name, public)
                args = calls.get(name, node).args
                self.assertEqual([arg.arg for arg in args.args], [arg.arg for arg in node.args.args])
                self.assertEqual([arg.arg for arg in args.kwonlyargs], [arg.arg for arg in node.args.kwonlyargs])
                signatures.append((f"{name}({ast.unparse(args)})", ast.unparse(node.returns)))
        documented = re.findall(r"(?m)^\| `([^`]+)` \| `([^`]+)` \|$", sdk)
        self.assertCountEqual(documented, signatures)
        callback = declared["stream_gameplay"].args.args[1]
        self.assertIn(f"`{ast.unparse(callback.annotation)}`", sdk)
