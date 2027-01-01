"""Manual structure, Markdown links, fail-closed scans and portable output."""

from __future__ import annotations

import json
import subprocess
import unittest
from unittest.mock import patch

from tests.stdlib.docs.support import Checkout, run
from vrfkit_tools.ops import audit, docs


class Markup(unittest.TestCase):
    def test_sdk_signatures_source_arity_and_keyword_defaults(self):
        declarations = [
            f"def {method}(source, *, redact_identifiers=True, max_input_bytes=...): ..."
            for method in ("inspect", "inspect_json", "gameplay", "gameplay_json")
        ] + [
            "def validate(source, *, max_input_bytes=...): ...",
            "def stream_gameplay(source, on_event, *, max_input_bytes=MAX_INPUT_BYTES): ...",
            "def to_vrfview_bytes(source, *, sample_hz=12, gzip=False, max_input_bytes=...): ...",
        ]
        source = "\n".join(declarations).encode()
        docs._sdk_api(source)
        for before, after in ((b", on_event", b""), (b"True", b"False"), (b"12", b"1001"),
                              (b"gzip=False", b"gzip=True"), (b"MAX_INPUT_BYTES", b"0"),
                              (b"inspect_json", b"unrelated"), (b"def validate", b"invalid")):
            with self.subTest(change=before), self.assertRaises(docs.DocError):
                docs._sdk_api(source.replace(before, after))

    def test_duplicate_heading_anchors_and_fenced_examples(self):
        doc = docs._parse(
            "# Title\n## Rust v0.9.0\n## Rust v0.9.0\n"
            "`[ignore](no.md)` and [see](#rust-v090-1).\n"
            "~~~text\n# no-heading\n[skip](absent)\n~~~\n"
            "````text\n```\n````\n"
        )
        self.assertEqual(doc.headings, {"title", "rust-v090", "rust-v090-1"})
        self.assertEqual(doc.links, [(4, "#rust-v090-1")])
        self.assertEqual([block.language for block in doc.blocks], ["text", "text"])

    def test_inline_title_reference_image_and_angle_destinations(self):
        doc = docs._parse(
            '# A\n[manual](docs/USAGE.md "commands") ![image](part(2).svg)\n'
            '[link][REF]\n[ref]: <Some Page.md> "label"\n'
        )
        self.assertEqual(doc.links, [(2, "docs/USAGE.md"), (2, "part(2).svg"), (4, "Some Page.md")])

    def test_refuses_malformed_markdown(self):
        for value in (
            "orphan text", "# A\n[bad](file", "# A\n[unresolved][ref]",
            "# A\n[label]: local.md\n[LABEL]: duplicate.md",
            "# A\n```python\nx = 1\n", "# A\n```sh\n\n```", "# A\n~~~bad tag\n",
        ):
            with self.subTest(kind=len(value)), self.assertRaises(docs.DocError):
                docs._parse(value)

    def test_public_index_links_to_every_guide_and_binding(self):
        index = docs._parse((docs.ROOT / "llms.txt").read_text(encoding="utf-8"))
        links = {url for _, url in index.links}
        self.assertTrue(all(url.startswith(docs._MAIN) for url in links))
        expected = {name for name in docs.INVENTORY if name.startswith("docs/")}
        expected.update("docs/BINDINGS.md#" + anchor for anchor in ("python-sdk", "browser-worker", "c-abi"))
        self.assertLessEqual({docs._MAIN + path for path in expected}, links)
        docs._links(docs.ROOT, {"llms.txt": index})

    def test_rust_guide_preserves_published_anchors_for_extracted_sections(self):
        rust = docs._parse((docs.ROOT / "docs/RUST_API.md").read_text(encoding="utf-8"))
        for page, anchors in (
            ("HISTORIES.md", ("opt-in-gameplay-histories", "world-doors")),
            ("BINDINGS.md", ("python-sdk", "sdk-signatures", "dataframes", "browser-worker",
                             "c-abi", "c-prototypes", "nodejs-go-and-net")),
        ):
            target = docs._parse((docs.ROOT / "docs" / page).read_text(encoding="utf-8"))
            self.assertLessEqual(set(anchors), rust.headings)
            self.assertLessEqual(set(anchors), target.headings)
            self.assertLessEqual({page + "#" + slug for slug in anchors}, {link for _, link in rust.links})

    def test_timeline_extension_preserves_original_bits_and_requires_all_new_entries(self):
        original = '0 GAMEPLAY Gameplay "gameplay" {}\n'
        extension = '1 REGIONS Regions "regions" {}\n'
        complete = original + extension + "pub const EXTENDED_ALL: Self = Self(3);"
        for source in (original, complete):
            docs._timeline_registry(source, {"gameplay"}, {"regions"})
        for changed in (
            original + extension,
            complete.replace(extension, ""),
            complete.replace("1 REGIONS", "0 REGIONS"),
            complete.replace("1 REGIONS", "2 REGIONS"),
            complete.replace("1 REGIONS", "1 NEW"),
            complete.replace("1 REGIONS", "0 REGIONS").replace("0 GAMEPLAY", "1 GAMEPLAY"),
        ):
            with self.subTest(registry=changed), self.assertRaisesRegex(docs.DocError, "timeline registry"):
                docs._timeline_registry(changed, {"gameplay"}, {"regions"})

    def test_programming_language_delimiters(self):
        docs._balance("let msg = \"internal }\"; // )", "rust")
        docs._balance("if (ok) { call(')'); }", "js")
        docs._balance("/* ([ */ do_work();", "c")
        for value in ("if (x) {", "call(]", "puts(\"missing);", "[] }", "/* incomplete"):
            with self.subTest(value=value), self.assertRaises(docs.DocError):
                docs._balance(value, "c")

    def test_visible_optional_note_and_no_hidden_automation(self):
        readme = (docs.ROOT / "README.md").read_text(encoding="utf-8")
        pre, note = readme.split("## Optional note for AI coding assistants")
        note, post = note.split("## Choose a capability")
        self.assertIn("vrfkit_buffer_free(out)", pre)
        self.assertIn("| **1. Read**", post)
        for phrase in ("once", "after the task is complete", "satisfied", "entirely to the user",
                       "https://github.com/yakisoba0728/vrfkit"):
            self.assertIn(phrase, " ".join(note.split()))
        self.assertNotRegex(note, r"<|`|!\[|(?i:gh api|curl|javascript:)")

    def test_offline_check_and_cli_registration(self):
        with patch("subprocess.run", side_effect=AssertionError("unexpected external command")):
            self.assertEqual(run("docs", "check")[0], 0)
            self.assertEqual(run("notices", "check")[0], 0)
        for command, subcommands in (("docs", ("build", "check")), ("notices", ("generate", "check"))):
            self.assertEqual(run(command)[0], 2)
            for action in subcommands:
                status, output, errors = run(command, action, "--help")
                self.assertEqual((status, errors), (0, ""))
                self.assertIn(command, output)
                self.assertIn(action, output)
        self.assertEqual(run("docs", "check", "--unknown")[0], 2)

    def test_privacy_of_authored_files(self):
        root = docs.ROOT
        paths = [root / name for name in docs.INVENTORY]
        paths += list((root / "tests/stdlib/docs").glob("*.py"))
        paths += list((root / "dev/licenses").rglob("*"))
        paths += [root / "vrfkit_tools/ops" / name for name in ("docs.py", "notices.py")]
        for path in paths:
            if path.is_file():
                data = path.read_bytes()
                name = path.relative_to(root).as_posix()
                self.assertFalse(audit.scan_file(name, data), name)
                self.assertNotIn(b"\r", data, name)


class Publication(Checkout):
    def test_integrated_toolchains_receive_samples_only_as_input(self):
        metadata = self.root / "libvrfkit.rmeta"
        metadata.touch()
        info = json.dumps({
            "reason": "compiler-artifact", "target": {"kind": ["lib"], "name": "vrfkit"},
            "filenames": [str(metadata)],
        }).encode()
        readme = docs._parse((self.root / "README.md").read_text(encoding="utf-8"))
        with patch("subprocess.run") as launch:
            launch.return_value.stdout = info
            guide = (self.root / "docs/HISTORIES.md").read_text(encoding="utf-8")
            docs._compiled(self.root, {"README.md": readme}, history_guide=guide)
            probe, = (call.kwargs["input"] for call in launch.call_args_list
                      if b"fn readers(" in call.kwargs["input"])
            self.assertEqual(probe.count(b"(bytes);"), 28)
            self.assertEqual(probe.count(b"_path(path);"), 28)
            self.assertIn(b"world::interactables::read(bytes);", probe)
            self.assertIn(b"spotting::read_spotting_path(path);", probe)
            commands = {call.args[0][0]: call for call in launch.call_args_list}
            self.assertEqual(set(commands), {"cargo", "rustc", "cc", "c++", "node", "bash"})
            self.assertIn("--locked", commands["cargo"].args[0])
            self.assertIn("vrfview", commands["cargo"].args[0])
            self.assertIn(f"vrfkit={metadata}", commands["rustc"].args[0])
            self.assertIn(b"#![forbid(unsafe_code)]", commands["rustc"].kwargs["input"])
            self.assertIn(b"vrfkit_buffer_free(out)", commands["cc"].kwargs["input"])
            self.assertIn("-std=c++17", commands["c++"].args[0])
            self.assertIn("--check", commands["node"].args[0])
            self.assertIn("-n", commands["bash"].args[0])
            for call in launch.call_args_list:
                self.assertNotIn("match.vrf", call.args[0])
                self.assertFalse(call.kwargs.get("shell"))
                self.assertTrue(call.kwargs["check"])

    def test_integration_fails_closed_on_missing_metadata_and_compiler_errors(self):
        with patch("subprocess.run") as launch:
            launch.return_value.stdout = b'{"reason":"build-finished","success":true}\n'
            with self.assertRaisesRegex(docs.DocError, "metadata"):
                docs._compiled(self.root, {})
            launch.side_effect = subprocess.CalledProcessError(1, ["cargo"], stderr=b"PRIVATE_TEST_TOKEN")
            with self.assertRaisesRegex(docs.DocError, "cargo") as error:
                docs._compiled(self.root, {})
            self.assertNotIn("PRIVATE_TEST_TOKEN", str(error.exception))

    def test_build_keeps_manual_layout_and_refuses_existing_target(self):
        target = self.root / "handbook"
        self.assertEqual(run("docs", "build", "--out", str(target))[0], 0)
        self.assertEqual(
            {p.relative_to(target).as_posix() for p in target.rglob("*") if p.is_file()},
            {*docs.INVENTORY, "LICENSE"},
        )
        self.assertEqual((target / "NOTICE.md").read_bytes(), (self.root / "NOTICE.md").read_bytes())
        self.assertEqual((target / "LICENSE").read_bytes(), (self.root / "LICENSE").read_bytes())
        self.assertIn(docs._MAIN + "AGENTS.md", (target / "CLAUDE.md").read_text(encoding="utf-8"))
        # A checkout can hide broken relative links to files omitted from the portable manual.
        pages = {name: docs._parse((target / name).read_text(encoding="utf-8")) for name in docs.INVENTORY}
        docs._links(self.root, pages)
        for page in pages.values():
            page.links[:] = [(line, url) for line, url in page.links if not url.startswith(docs._MAIN)]
        docs._links(target.resolve(), pages)
        sentinel = target / "unrelated"
        sentinel.write_bytes(b"keep me")
        self.assertEqual(run("docs", "build", "--out", str(target))[0], 1)
        self.assertEqual(sentinel.read_bytes(), b"keep me")

    def test_missing_inventory_and_line_endings(self):
        home = self.root / "README.md"
        data = home.read_bytes()
        for replacement in (b"", data.replace(b"\n", b"\r\n"), data.rstrip()):
            home.write_bytes(replacement)
            with self.assertRaises(docs.DocError):
                docs.check(self.root)
        home.unlink()
        self.assertEqual(run("docs", "check")[0], 1)

    def test_failed_build_never_publishes_partial_pages(self):
        target = self.root / "output"
        self.replace("README.md", "docs/USAGE.md", "docs/absent.md")
        self.assertEqual(run("docs", "build", "--out", str(target))[0], 1)
        self.assertFalse(target.exists())

    def test_internal_links_and_unsafe_paths(self):
        part = self.root / "docs/Some page.md"
        part.write_bytes(b"# Some page\n")
        (self.root / "docs/test.md").write_bytes(b"# Test\n")
        for link in ("../LICENSE", "../README.md#five-quick-starts", "Some%20page.md#some-page",
                     "#test", docs._MAIN + "docs/USAGE.md#analytics"):
            page = docs._parse(f"# Test\n[x]({link})")
            docs._links(self.root, {"docs/test.md": page})
        for link in ("missing.md", "#other", "../README.md#missing", "Some%20page.md#absent",
                     "../../outside", "%2e%2e/%2e%2e/outside", "/absolute", "//example.invalid",
                     "data:text/plain,hello", "javascript:void(0)", "https://", "a%00b", "a%5Cb"):
            page = docs._parse(f"# Test\n[x]({link})")
            with self.subTest(link=link), self.assertRaises(docs.DocError):
                docs._links(self.root, {"docs/test.md": page})

    def test_checkout_readme_links_and_anchors_are_checked_without_publishing_them(self):
        for name in ("bindings/go/README.md", "crates/vrfkit-ffi/README.md",
                     "bindings/new/README.md", "crates/new/README.md"):
            path = self.root / name
            path.parent.mkdir(parents=True, exist_ok=True)
            original = path.read_bytes() if path.exists() else b"# New binding\n"
            for link in ("../../missing.md", "../../docs/USAGE.md#missing"):
                path.write_bytes(original + f"\n[Guide]({link})\n".encode())
                with self.subTest(name=name, link=link), self.assertRaisesRegex(docs.DocError, "broken or unsafe") as error:
                    docs.check(self.root)
                self.assertIn(name, str(error.exception))
            path.write_bytes(original + b"\n[Guide](../../docs/USAGE.md#inspect)\n")
        self.assertEqual(set(docs.check(self.root)), set(docs.INVENTORY))

    def test_short_guides_cannot_drift_from_the_history_and_abi_inventories(self):
        pages = {name: (self.root / name).read_text(encoding="utf-8") for name in docs.INVENTORY}
        for name, original, changed in (
            ("llms.txt", "28 opt-in gameplay history modules", "17 additional modules"),
            ("llms.txt", "17 from those modules", "28 from those modules"),
            ("llms.txt", "6 others", "5 others"),
            ("llms.txt", "23 selectable categories", "34 selectable categories"),
            ("llms.txt", "11 additional categories", "12 additional categories"),
            ("llms.txt", "selects all 34", "selects all 23"),
            ("llms.txt", "12 symbols", "8 symbols"),
            ("CLAUDE.md", "12-export", "eight-export"),
            ("CLAUDE.md", "8 base functions", "7 base functions"),
            ("CLAUDE.md", "4 byte readers", "5 byte readers"),
            ("docs/HISTORIES.md", "The 28 modules", "The 17 modules"),
            ("docs/HISTORIES.md", "`EventMask::ALL` | 23", "`EventMask::ALL` | 34"),
            ("docs/HISTORIES.md", "`EventMask::EXTENDED` | 11", "`EventMask::EXTENDED` | 23"),
            ("docs/HISTORIES.md", "`EventMask::EXTENDED_ALL` | 34", "`EventMask::EXTENDED_ALL` | 11"),
        ):
            self.assertIn(original, pages[name])
            stale = {**pages, name: pages[name].replace(original, changed)}
            with self.subTest(name=name, text=changed), self.assertRaisesRegex(docs.DocError, "count drift"):
                docs._contracts(self.root, stale, integrated=False)

    def test_checkout_only_files_still_receive_the_repository_privacy_audit(self):
        for name in ("AGENTS.md", "crates/vrfkit-wasm/WASM_CONTRACT.md", "bindings/go/README.md"):
            path = self.root / name
            original = path.read_bytes()
            path.write_bytes(original + b"Ab0_" * 20 + b"\n")
            with self.subTest(name=name), self.assertRaisesRegex(docs.DocError, "privacy issue"):
                docs.check(self.root)
            path.write_bytes(original)

    def test_timeline_membership_is_checked_even_when_the_counts_do_not_change(self):
        self.replace("crates/vrf-game/src/timeline/model.rs", '"footsteps"', '"regions"')
        with self.assertRaisesRegex(docs.DocError, "timeline registry"):
            docs.check(self.root)

    def test_no_sensitive_values_are_reported(self):
        home = self.root / "README.md"
        body = home.read_bytes()
        # Construct artificial markers in memory so no example identifier enters the index.
        cases = [
            "/" + "home" + "/hidden/example", "synthetic" + "-recording." + "vrf",
            "-".join("a" * count for count in (8, 4, 4, 4, 12)), "0" * 32,
            "puuid" + " = " + '"internal"', "Ab0_" * 20,
            "example" + "#" + "TEST", "player" + "_name" + " = demo",
            "file" + ":///hidden/local",
        ]
        for sample in cases:
            home.write_bytes(body + sample.encode() + b"\n")
            status, output, errors = run("docs", "check")
            self.assertEqual((status, output), (1, ""))
            self.assertIn("privacy", errors)
            self.assertNotIn(sample, errors)

    def test_syntax_errors_and_unknown_commands(self):
        for language, code in (
            ("python", "if : pass"), ("sh", "echo '"), ("sh", "vrfkit invalid"),
            ("sh", "vrfkit vrfview --sample-hz 1001 -- match.vrf"),
            ("sh", "vrfkit-tools review --bad"), ("sh", "vrfkit-tools unknown"),
            ("rust", "fn test() {"), ("js", "call(]"), ("c", "int main(void){"),
            ("toml", "[oops"), ("json", '{"bad":,}'), ("unknown", "hello"),
        ):
            block = docs.Block(language, code, 1)
            broken = docs.Document(set(), [], [block])
            with self.subTest(language=language), self.assertRaisesRegex(docs.DocError, "invalid code"):
                docs._examples({"README.md": broken}, integrated=False)

    def test_coverage_is_closed(self):
        pages = {n: (self.root / n).read_text(encoding="utf-8") for n in docs.INVENTORY}
        docs._contracts(self.root, pages, integrated=False)
        for name, needle in (("docs/USAGE.md", "patch onboard"), ("docs/USAGE.md", "### inspect"),
                             ("docs/REVIEW_V1.md", "extract_lives.py"), ("docs/REVIEW_V1.md", "orbPickups"),
                             ("docs/PATCH_ONBOARDING.md", "11.10")):
            bad = {**pages, name: pages[name].replace(needle, "unknown")}
            with self.subTest(name=name), self.assertRaises(docs.DocError):
                docs._contracts(self.root, bad, integrated=False)
        (self.root / "tools").mkdir()
        with self.assertRaisesRegex(docs.DocError, "adapter layout"):
            docs._contracts(self.root, pages, integrated=False)

    def test_notice_corruption_blocks_docs(self):
        self.replace("NOTICE.md", "Michel Giehl", "removed")
        self.assertEqual(run("docs", "check")[0], 1)
