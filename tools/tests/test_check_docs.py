"""Guards for the doc guard: nothing else catches a wrong number in prose, so
its detection logic must not rot into something that passes everything."""
import json
import os
import re
import select
import signal
import sys
import unittest
from contextlib import ExitStack, suppress
from unittest.mock import MagicMock, Mock, patch
from subprocess import TimeoutExpired

from support import TempDirTestCase, denied_listing, run_cli
import check_docs as guard


USAGE_MENTIONING_EVERYTHING = " ".join(
    p.name for p in (guard.REPO / "tools").glob("*.py")
)


class ToolCoverageTests(unittest.TestCase):
    def test_tool_and_module_checks_refuse_listing_errors(self):
        tools = guard.REPO / "tools"
        with denied_listing(tools), self.assertRaises(PermissionError):
            guard.check_tools("")
        with (denied_listing(tools / "tests"), patch.object(guard, "_run", return_value=(1, "")),
              self.assertRaises(PermissionError)):
            guard.measure_tests()

    def test_an_undocumented_tool_is_reported(self):
        problems = guard.check_tools("only_one.py is documented")
        self.assertTrue(problems)
        self.assertTrue(any("never mentions it" in p for p in problems))

    def test_documenting_a_tool_that_does_not_exist_is_reported(self):
        text = USAGE_MENTIONING_EVERYTHING + " imaginary_tool.py"
        problems = guard.check_tools(text)
        self.assertEqual(
            [p for p in problems if "imaginary_tool" in p and "does not exist" in p],
            [p for p in problems if "imaginary_tool" in p],
        )
        self.assertTrue(any("imaginary_tool.py" in p for p in problems))

    def test_documenting_every_tool_is_clean(self):
        self.assertEqual(guard.check_tools(USAGE_MENTIONING_EVERYTHING), [])

    def test_the_external_script_is_not_demanded_to_exist(self):
        """compute_metrics.py lives in valplay, which is never modified here."""
        text = USAGE_MENTIONING_EVERYTHING + " compute_metrics.py"
        self.assertEqual(
            [p for p in guard.check_tools(text) if "compute_metrics" in p], []
        )

    def test_test_files_are_not_demanded_in_the_reference(self):
        problems = guard.check_tools(USAGE_MENTIONING_EVERYTHING + " test_thing.py")
        self.assertFalse(any("test_thing" in p for p in problems))


class CrateCoverageTests(TempDirTestCase):
    def test_only_files_define_shipped_tools_and_crates(self):
        root = self.tmp()
        (root / "tools" / "package.py").mkdir(parents=True)
        (root / "tools" / "tool.py").touch()
        (root / "crates" / "folder" / "Cargo.toml").mkdir(parents=True)
        (root / "crates" / "crate").mkdir()
        (root / "crates" / "crate" / "Cargo.toml").touch()
        with patch.object(guard, "REPO", root):
            with self.subTest("tools"):
                self.assertEqual(guard._tools(), {"tool.py"})
            with self.subTest("crates"):
                self.assertEqual(guard._crates(), {"crate"})

    def test_non_module_directories_do_not_get_discovered_as_suites(self):
        root = self.tmp()
        tests = root / "tools" / "tests"
        (tests / "test_fake.py").mkdir(parents=True)
        (tests / "test_module.py").touch()
        with (patch.object(guard, "REPO", root),
              patch.object(guard, "_measure_rust", return_value=(2, [])),
              patch.object(guard, "_measure_module", return_value=(3, []))):
            self.assertEqual(guard.measure_tests(), (2, 3, []))


    def test_a_missing_crate_row_is_reported(self):
        problems = guard.check_crates("`vrf-bitio` only")
        self.assertTrue(problems)
        self.assertTrue(any("vrfkit" in p for p in problems))

    def test_an_unlistable_crates_directory_is_not_reported_as_clean(self):
        root = self.tmp()
        (root / "crates" / "foo").mkdir(parents=True)
        (root / "crates" / "foo" / "Cargo.toml").write_text("", encoding="utf-8")
        with patch.object(guard, "REPO", root):
            self.assertTrue(guard.check_crates(""))
            with denied_listing(root / "crates"), self.assertRaises(PermissionError):
                guard.check_crates("")


class LinkTests(TempDirTestCase):
    def test_a_dead_relative_link_is_reported(self):
        problems = guard.check_links(guard.USAGE, "[x](no_such_file.md)")
        self.assertTrue(any("no_such_file.md" in p for p in problems))

    def test_external_and_anchor_links_are_skipped(self):
        text = "[a](https://example.com) [b](#section)"
        self.assertEqual(guard.check_links(guard.USAGE, text), [])

    def test_a_link_with_an_anchor_checks_only_the_file(self):
        text = "[a](../README.md#어쩌고)"
        self.assertEqual(guard.check_links(guard.USAGE, text), [])

    def test_a_link_inside_a_fenced_block_is_sample_text_not_a_link(self):
        for fence in ("```", "~~~", "````"):
            with self.subTest(fence=fence):
                text = f"{fence}md\n[x](no_such_file.md)\n{fence}\n"
                self.assertEqual(guard.check_links(guard.USAGE, text), [])

    def test_a_link_after_the_fence_is_still_checked(self):
        text = "```\n[x](inside.md)\n```\n[y](after_the_fence.md)\n"
        problems = guard.check_links(guard.USAGE, text)
        self.assertEqual(len(problems), 1)
        self.assertIn("after_the_fence.md", problems[0])

    def test_an_unclosed_fence_hides_the_rest_like_the_anchor_check(self):
        text = "[a](before.md)\n```\n[b](hidden.md)\n"
        problems = guard.check_links(guard.USAGE, text)
        self.assertEqual([("before.md" in p, "hidden.md" in p) for p in problems], [(True, False)])

    def test_blanking_keeps_the_text_outside_a_fence_and_its_line_numbers(self):
        text = "a\n```\nb\n```\nc\n"
        self.assertEqual(guard.blank_fenced_lines(text).split("\n"), ["a", "", "", "", "c"])

    def test_links_in_single_and_multi_backtick_code_spans_are_ignored(self):
        for sample in ("`[x](no_such_file.md)`",
                       "``[x](no_such_file.md)``",
                       "`` `[x](no_such_file.md)` ``"):
            with self.subTest(sample=sample):
                self.assertEqual(guard.check_links(guard.USAGE, sample), [])
        text = "`a``b` [x](no_such_file.md)"
        problems = guard.check_links(guard.USAGE, text)
        self.assertEqual(len(problems), 1)
        self.assertIn("no_such_file.md", problems[0])

    def test_link_titles_angle_brackets_and_percent_encoded_paths_resolve(self):
        for link in ('[a](../README.md "title")',
                     "[a](../README.md 'title')",
                     "[a](<../README.md>)",
                     '[a](<../README.md> "title")',
                     "[a](../README%2Emd)"):
            with self.subTest(link=link):
                self.assertEqual(guard.check_links(guard.USAGE, link), [])
        broken = '[a](no_such_file.md "title") [b](<no_such file.md>)'
        problems = guard.check_links(guard.USAGE, broken)
        self.assertEqual(len(problems), 2, problems)
        self.assertTrue(any("no_such_file.md" in p for p in problems))
        self.assertTrue(any("no_such file.md" in p for p in problems))

    def test_the_changelog_and_the_pr_template_are_link_checked_but_not_count_checked(self):
        checked = {path.relative_to(guard.REPO).as_posix() for path in guard.link_checked_docs()}
        self.assertLessEqual({"CHANGELOG.md", ".github/PULL_REQUEST_TEMPLATE.md"}, checked)
        self.assertTrue(set(guard.LINK_ONLY_DOCS).isdisjoint(guard.ALL_DOCS))
        for name in guard.LINK_ONLY_DOCS:
            self.assertTrue((guard.REPO / name).is_file(), name)
            self.assertEqual(guard.check_links(guard.REPO / name, guard.read(guard.REPO / name)), [])

    def test_link_boundaries_report_host_paths_overlong_and_directory_md(self):
        root = self.tmp()
        doc, existing = root / "doc.md", root / "exists.md"
        existing.write_text("## T\n", encoding="utf-8")
        for name in ("dir.md", "dir"):
            (root / name).mkdir()
        for target in ("a" * 5000 + ".md", "dir.md", str(existing),
                       existing.as_posix().replace("/", "%2F")):
            with self.subTest(target=target[:20]):
                self.assertTrue(guard.check_links(doc, f"[x](<{target}>)"))
        self.assertEqual(guard.check_links(doc, "[x](dir/)"), [])

    def test_anchor_lookup_reflects_changes_between_scans(self):
        doc = self.tmp() / "doc.md"
        doc.write_text("## Here\n", encoding="utf-8")
        link = "[x](#here)"
        self.assertFalse(guard.broken_markdown_anchors(doc, link))
        doc.write_text("## Gone\n", encoding="utf-8")
        self.assertTrue(guard.broken_markdown_anchors(doc, link))


class WrappedLinkTests(unittest.TestCase):
    def test_an_empty_angle_destination_cannot_hide_the_next_link(self):
        self.assertEqual(guard.local_links("[empty](<>) and [later](later.md)"), [(1, "later.md")])

    def test_a_link_whose_text_wraps_over_a_line_end_is_checked(self):
        text = "see [the movement\nevidence](no_such_file.md) and [ok](USAGE.md)\n\nand [x\ny\nz](gone.md)"
        self.assertEqual([(n, target) for n, target in guard.local_links(text)],
                         [(1, "no_such_file.md"), (2, "USAGE.md"), (4, "gone.md")])
        self.assertEqual(len(guard.check_links(guard.USAGE, text)), 2)

    def test_an_unclosed_bracket_hides_no_later_link(self):
        text = "range [0,1) here\n| [a](a.md) |\n\n```\n[s](sample.md)\n```\n[b](b.md)"
        self.assertEqual([target for _, target in guard.local_links(text)], ["a.md", "b.md"])


class CrateRowTests(unittest.TestCase):
    def test_a_mention_outside_a_table_row_is_not_a_row(self):
        usage = "`vrf-bitio` is used by `vrfkit`.\n\n| Layer | Crate |\n|---|---|\n| CLI | `vrfkit` |"
        self.assertEqual(guard.check_crates(usage, {"vrf-bitio", "vrfkit"}),
                         ["crate vrf-bitio has no row in the docs/USAGE.md layer table"])

    def test_only_the_unfenced_crate_column_counts(self):
        title = "| Layer | Crate | Flags |\n| :--- | ---: | --- |\n"
        good = "| CLI | `vrfkit` | none |"
        for text in ("| Tool | Description |\n|---|---|\n| main | `vrfkit` |",
                     title + "| `vrfkit` | `vrf-bitio` | `vrfkit` |",
                     title + "| CLI | `vrfkit-tools` | none |",
                     title + "Outside the table\n" + good,
                     title + "\n" + good,
                     title + "```md\n" + good + "\n```\n" + good,
                     "~~~\n" + title + good + "\n~~~",
                     "| Layer | Crate | Flags |\n" + good):
            with self.subTest(text=text):
                self.assertEqual(len(guard.check_crates(text, ["vrfkit"])), 1)
        self.assertEqual(guard.check_crates(title + good, ["vrfkit"]), [])

    def test_the_header_identifies_the_column_including_when_the_order_changes(self):
        usage = "Crate | Layer\n:---: | ---\n`vrfkit` | CLI"
        self.assertEqual(guard.check_crates(usage, ["vrfkit"]), [])
        escaped = "| Layer | Crate |\n|---|---|\n| CLI \\| Reader | `vrfkit` |"
        self.assertEqual(guard.check_crates(escaped, ["vrfkit"]), [])


class RouteCountTests(unittest.TestCase):
    def test_each_doc_states_the_live_route_count(self):
        live = len(guard.summary_counters.ROUTES)
        good = {name: f"There are {live} measured\nroutes." for name in ("README.md", "USAGE.md", "DATA.md")}
        self.assertEqual(guard.check_route_count(good), [])
        for bad in (f"{live - 2} measured routes", "no figure", f"{live} measured routes, or 16 measured routes"):
            with self.subTest(bad=bad):
                problems = guard.check_route_count({**good, "DATA.md": bad})
                self.assertEqual(len(problems), 1, problems)
                self.assertTrue(problems[0].startswith("DATA.md:"), problems)


class AnchorTests(TempDirTestCase):
    """`check_links` checks only that a linked file exists; these check that a
    linked or cited heading exists by GitHub's slug rules."""

    TARGET = guard.REPO / "docs" / "TARGET.md"
    SOURCE = guard.REPO / "docs" / "SOURCE.md"

    def lookup(self, text):
        anchors = frozenset(guard.heading_anchors(text))
        return lambda path: anchors if path == self.TARGET.resolve() else None

    def test_slugs_follow_githubs_rules(self):
        for heading, slug in (
                ("Regression guards -- after non-trivial changes",
                 "regression-guards----after-non-trivial-changes"),
                ("`fields.parquet`", "fieldsparquet"),
                ("Notes on F# and C++ readers",
                 "notes-on-f-and-c-readers"),
                ("`raw_bits`: SmallVec, and the rejected arena",
                 "raw_bits-smallvec-and-the-rejected-arena"),
                ("Generated files — never hand-edit", "generated-files--never-hand-edit"),
                ("5. `tools/` reference", "5-tools-reference"),
                ("See [the table](other.md#x) here", "see-the-table-here"),
                ("참조 저장소 및 PR 조사", "참조-저장소-및-pr-조사")):
            with self.subTest(heading=heading):
                self.assertEqual(guard.github_slug(heading), slug)

    def test_numerical_suffixes_cannot_collide_with_earlier_rendered_anchors(self):
        self.assertEqual(guard.heading_anchors("# A\n# A-1\n# A\n# A-1"),
                         {"a", "a-1", "a-2", "a-1-1"})
        self.assertEqual(guard.heading_anchors("# A\n# A\n# A-1"),
                         {"a", "a-1", "a-1-1"})

    def test_a_repeated_heading_gets_a_numbered_anchor(self):
        self.assertEqual(guard.heading_anchors("# A\n## A\n### A b\n#### A"),
                         {"a", "a-1", "a-b", "a-2"})

    def test_a_hash_line_in_fenced_code_is_not_a_heading(self):
        text = ("```bash\n# not a heading\n```python\n# still code\n```\n"
                "~~~\n## nor this\n~~~\n## Real ##\n#hashtag\n")
        self.assertEqual(guard.heading_anchors(text), {"real"})

    def test_a_broken_same_file_anchor_is_reported(self):
        text = "## Downstream conversion tools\n\n[x](#downstream-conversion)\n"
        problems = guard.broken_markdown_anchors(
            self.SOURCE, text, lambda path: frozenset(guard.heading_anchors(text)))
        self.assertEqual(len(problems), 1, problems)
        self.assertIn("SOURCE.md:3", problems[0])
        self.assertIn("#downstream-conversion", problems[0])
        fixed = text.replace("(#downstream-conversion)", "(#downstream-conversion-tools)")
        self.assertEqual(guard.broken_markdown_anchors(
            self.SOURCE, fixed, lambda path: frozenset(guard.heading_anchors(fixed))), [])

    def test_a_broken_cross_file_anchor_is_reported(self):
        lookup = self.lookup("# Title\n## Name interning\n")
        good = "[a](TARGET.md#name-interning)"
        bad = "[a](TARGET.md#name-intern)"
        self.assertEqual(guard.broken_markdown_anchors(self.SOURCE, good, lookup), [])
        problems = guard.broken_markdown_anchors(self.SOURCE, bad, lookup)
        self.assertEqual(len(problems), 1, problems)
        self.assertIn("#name-intern", problems[0])

    def test_a_percent_encoded_anchor_is_decoded(self):
        lookup = self.lookup("## 어쩌고\n")
        for link in ("[a](TARGET.md#%EC%96%B4%EC%A9%8C%EA%B3%A0)", "[a](TARGET.md#어쩌고)"):
            with self.subTest(link=link):
                self.assertEqual(guard.broken_markdown_anchors(self.SOURCE, link, lookup), [])

    def test_anchor_boundaries_report_overlong_and_encoded_nul_targets(self):
        doc = self.tmp() / "doc.md"
        too_long = Mock(side_effect=OSError("name too long"))
        self.assertTrue(guard.broken_markdown_anchors(doc, "[x](a.md#x)", too_long))
        self.assertTrue(guard.broken_markdown_anchors(doc, "[x](a%00.md#x)"))

    def test_link_titles_angle_brackets_and_percent_encoded_paths_in_anchors(self):
        lookup = self.lookup("## Name interning\n")
        for link in ('[a](TARGET.md#name-interning "Title")',
                     "[a](<TARGET.md#name-interning>)",
                     "[a](TARGET%2Emd#name-interning)",
                     "[a](<TARGET.md#%6eame-interning>)"):
            with self.subTest(link=link):
                self.assertEqual(guard.broken_markdown_anchors(self.SOURCE, link, lookup), [])
        bad = '[a](<TARGET.md#name-intern>) [b](TARGET%2Emd#name-intern "T")'
        problems = guard.broken_markdown_anchors(self.SOURCE, bad, lookup)
        self.assertEqual(len(problems), 2, problems)

    def test_links_in_inline_code_spans_are_not_anchor_links(self):
        lookup = self.lookup("## Only\n")
        text = "`[a](TARGET.md#missing)` ``[b](TARGET.md#missing)``"
        checked = []
        self.assertEqual(
            guard.broken_markdown_anchors(self.SOURCE, text, lookup, checked), [])
        self.assertEqual(checked, [])

    def test_links_in_fenced_code_and_line_anchors_are_not_heading_links(self):
        lookup = self.lookup("## Only\n")
        text = ("```\n[a](TARGET.md#nothing)\n```\n"
                "[b](../tools/check_docs.py#L10)\n[c](https://example.com/x.md#y)\n")
        checked = []
        self.assertEqual(
            guard.broken_markdown_anchors(self.SOURCE, text, lookup, checked), [])
        self.assertEqual(checked, [])

    def test_a_code_reference_to_a_missing_heading_or_doc_is_reported(self):
        # Two literals, so the repository scan does not read this file as
        # citing the headings it tests.
        lookup = self.lookup("## Name interning\n")
        target = "docs/TARGET" ".md"
        text = (f"//! {target}#name-interning.\n"
                f"// ({target}#name-intern)\n"
                f"# see docs/GONE" ".md#anything\n"
                f"// {target} with no anchor, then docs/GONE" ".md with none\n")
        checked = []
        problems = guard.broken_code_anchors("x.rs", text, lookup, checked)
        self.assertEqual(len(checked), 5, checked)
        self.assertEqual(len(problems), 3, problems)
        self.assertIn("x.rs:2", problems[0])
        self.assertIn("#name-intern", problems[0])
        self.assertIn("does not exist", problems[1])
        self.assertIn("x.rs:4", problems[2])
        self.assertIn("does not exist", problems[2])

    def test_a_scan_that_read_nothing_is_reported_not_passed(self):
        with patch.object(guard, "link_checked_docs", return_value=[]), \
                patch.object(guard, "_run", return_value=(0, "")):
            problems = guard.anchor_problems()
        self.assertEqual(len(problems), 2, problems)
        self.assertTrue(all("read no" in p for p in problems), problems)

    def test_source_listing_failure_cannot_pass_the_anchor_check(self):
        for result in ((127, "could not run git: git missing"),
                       (124, "git timed out after 120s\nstalled")):
            with self.subTest(result=result), patch.object(guard, "link_checked_docs", return_value=[]), \
                    patch.object(guard, "_run", return_value=result):
                self.assertIn("went unchecked", " ".join(guard.anchor_problems()))

    def test_an_unlistable_source_tree_is_reported_not_passed(self):
        with patch.object(guard, "_run", return_value=(128, "fatal")):
            problems = guard.anchor_problems()
        self.assertTrue(any("went unchecked" in p for p in problems), problems)


class AnchorProblemTests(unittest.TestCase):
    """anchor_problems reads git's tracked-source list and every listed file."""

    def scan(self, files, listing="", run=None):
        import tempfile
        from pathlib import Path
        with tempfile.TemporaryDirectory() as t:
            root = Path(t)
            (root / "docs").mkdir()
            (root / "docs" / "TARGET.md").write_text("## Name interning\n", encoding="utf-8")
            source_doc = root / "docs" / "SOURCE.md"
            source_doc.write_text("[a](TARGET.md#name-interning)\n", encoding="utf-8")
            for name, content in files.items():
                path = root / name
                path.parent.mkdir(parents=True, exist_ok=True)
                if isinstance(content, bytes):
                    path.write_bytes(content)
                else:
                    path.write_text(content, encoding="utf-8")
            if run is None:
                def run(cmd, timeout, *, stdout_only=False, **_):
                    return 0, listing
            with patch.object(guard, "REPO", root), \
                    patch.object(guard, "link_checked_docs", return_value=[source_doc]), \
                    patch.object(guard, "_run", side_effect=run):
                return guard.anchor_problems()

    def test_unicode_tracked_path_is_scanned_without_git_quoting(self):
        source = "src/\uac00\ub098.py"

        def run(cmd, timeout, *, stdout_only=False, **_):
            self.assertIn("-z", cmd)
            return 0, source + "\0"

        problems = self.scan({source: "# docs/TARGET" ".md#name-intern\n"}, run=run)
        self.assertTrue(any("#name-intern" in p for p in problems), problems)

    def test_a_missing_tracked_source_is_reported_not_crashing(self):
        problems = self.scan(
            {"ok.py": "# docs/TARGET" ".md#name-interning\n"},
            "gone.py\0ok.py\0")
        self.assertEqual(len(problems), 1, problems)
        self.assertIn("gone.py", problems[0])
        self.assertIn("could not read", problems[0])

    def test_an_undecodable_tracked_source_is_reported(self):
        problems = self.scan(
            {"ok.py": "# docs/TARGET" ".md#name-interning\n",
             "bad.py": b"# \xff\n"},
            "ok.py\0bad.py\0")
        self.assertEqual(len(problems), 1, problems)
        self.assertIn("bad.py", problems[0])
        self.assertIn("could not read", problems[0])

    def test_an_unexpected_subprocess_failure_is_reported(self):
        def run(cmd, timeout, *, stdout_only=False, **_):
            raise guard.subprocess.SubprocessError("broken pipe")
        problems = self.scan({}, run=run)
        self.assertTrue(any("went unchecked" in p for p in problems), problems)

    def test_a_listing_failure_diagnostic_keeps_only_its_first_120_characters(self):
        problems = self.scan(
            {}, run=lambda cmd, *a, **kw: (128, "x" * 200))
        message = " ".join(problems)
        self.assertIn("x" * 120, message)
        self.assertNotIn("x" * 121, message)


class Utf8BomTests(TempDirTestCase):
    def test_a_utf8_bom_is_stripped_when_reading_docs_and_json(self):
        root = self.tmp()
        doc = root / "doc.md"
        doc.write_bytes(b"\xef\xbb\xbf## Title\n")
        self.assertEqual(guard.heading_anchors(guard.read(doc)), {"title"})
        data = root / "data.json"
        data.write_bytes(b"\xef\xbb\xbf{}")
        self.assertEqual(json.loads(guard.read(data)), {})


class TableSizeTests(unittest.TestCase):
    def test_only_complete_unique_live_tables_can_supply_the_doc_counts(self):
        tables = ("pub static OVERLAY_TABLE: [OverlayEntry; 0] = [];\n"
                  "pub static OVERLAY_HANDLE_TABLE: [OverlayHandleEntry; 0] = [];\n")
        comment = "// pub static OVERLAY_TABLE: [OverlayEntry; 999] = [];\n"
        with patch.object(guard, "read", return_value=comment + tables):
            self.assertEqual(guard.table_lengths(), ("0", "0"))
        for source in (tables * 2, tables.replace("Entry; 0", "Entry; 1"), "// " + tables):
            with self.subTest(source=source), patch.object(guard, "read", return_value=source):
                self.assertIsNone(guard.table_lengths())

    def test_a_stale_table_size_is_reported(self):
        docs = {"README.md": "the table has 999 entries",
                "USAGE.md": "the table has 999 entries"}
        problems = guard.check_table_sizes(docs)
        self.assertTrue(problems)

    def test_both_comma_and_plain_forms_are_accepted(self):
        table = guard.read(guard.REPO / "crates" / "vrf-decode" / "src" / "table.rs")
        n = re.search(r"OVERLAY_TABLE: \[OverlayEntry; (\d+)\]", table).group(1)
        h = re.search(r"OVERLAY_HANDLE_TABLE: \[OverlayHandleEntry; (\d+)\]",
                      table).group(1)
        plain = {"README.md": n, "USAGE.md": f"{n} {h}"}
        comma = {"README.md": f"{int(n):,}", "USAGE.md": f"{int(n):,} {h}"}
        self.assertEqual(guard.check_table_sizes(plain), [])
        self.assertEqual(guard.check_table_sizes(comma), [])

    def test_a_longer_number_does_not_count_as_the_quoted_size(self):
        """1133 must not be satisfied by 11330, 21133 or 1,1330."""
        table = guard.table_lengths()
        n, h = table
        for stale in (f"{n}0", f"9{n}", f"{int(n):,}0", f"9{int(n):,}", f"{int(n):,},000"):
            with self.subTest(stale=stale):
                docs = {"README.md": f"the table has {stale} entries",
                        "USAGE.md": f"{stale} entries and {h} handles"}
                problems = guard.check_table_sizes(docs)
                self.assertTrue(any("overlay table" in p for p in problems), problems)

    def test_the_size_in_a_sentence_still_counts(self):
        n, h = guard.table_lengths()
        for text in (f"({n} entries)", f"{int(n):,}, then", f"{n}.", f"x\n{n}\n"):
            with self.subTest(text=text):
                self.assertTrue(guard.quotes_number(text, n) or guard.quotes_number(text, f"{int(n):,}"))
        self.assertFalse(guard.quotes_number("1,133,000", "1,133"))
        self.assertFalse(guard.quotes_number("11,133", "1,133"))


    def test_a_stale_size_in_the_sum_of_both_tables_is_reported(self):
        n, h = guard.table_lengths()
        for size, stale in ((int(n), 0), (int(n) + 66, 1)):
            problems = guard.stale_table_size_claims({"USAGE.md": f"({size:,} + {h} handles)"}, (n, h))
            self.assertEqual(len(problems), stale, problems)


class SuiteMeasurementTests(unittest.TestCase):
    RUST = "test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out\n"
    PYTHON = "Ran 4 tests in 0.01s\n\nOK\n"
    MODULES = ["test_a.py", "test_b.py"]

    def measure(self, rust=None, python=None, rust_exit=0, python_exit=0):
        def run(cmd, timeout, *, stdout_only=False, **_):
            if cmd[0] == "cargo":
                return rust_exit, self.RUST if rust is None else rust
            return python_exit, self.PYTHON if python is None else python
        with patch.object(guard, "_run", side_effect=run) as mock:
            result = guard.measure_tests(self.MODULES)
        return result, [c.args[0] for c in mock.call_args_list]

    def test_measures_rust_and_every_module_with_warnings_as_errors(self):
        result, cmds = self.measure(rust=self.RUST * 2)
        self.assertEqual(result, (6, 8, []))
        python = [c for c in cmds if c[0] != "cargo"]
        self.assertEqual(sorted(c[-1] for c in python), self.MODULES)
        # `-b` is a `discover` option: before it, unittest rejects -s/-p (exit 2).
        self.assertTrue(all(c[1:3] == ["-W", "error"] and "-b" in c
                            and c.index("-b") > c.index("discover") for c in python), python)

    def test_empty_output_and_zero_tests_are_not_successful_measurements(self):
        for label, output in (("rust", ""), ("python", ""),
                              ("rust", self.RUST.replace("3 passed", "0 passed")),
                              ("python", self.PYTHON.replace("4 tests", "0 tests"))):
            with self.subTest(label=label, output=output):
                self.assertTrue(self.measure(**{label: output})[0][2])

    def test_exit_zero_does_not_prove_a_complete_unambiguous_unittest_summary(self):
        for output in (self.PYTHON * 2, self.PYTHON.replace("OK", "FAILED (failures=1)"),
                       self.PYTHON.replace("OK", "OK (expected failures=1)"),
                       self.PYTHON.replace("OK", "OK (unexpected successes=1)"),
                       self.PYTHON.replace("OK", ""), self.PYTHON.replace("4 tests", "00 tests")):
            with self.subTest(output=output):
                self.assertTrue(self.measure(python=output)[0][2])

    def test_rust_exit_zero_cannot_hide_a_failed_or_filtered_suite(self):
        for output in (self.RUST.replace("0 failed", "1 failed"),
                       self.RUST.replace("0 filtered", "2 filtered"),
                       self.RUST + self.RUST.replace("ok.", "FAILED.")):
            with self.subTest(output=output):
                self.assertTrue(self.measure(rust=output)[0][2])

    def test_passing_text_cannot_hide_a_failed_process(self):
        for kwargs in ({"rust_exit": 1}, {"python_exit": 1}):
            with self.subTest(kwargs=kwargs):
                self.assertTrue(self.measure(**kwargs)[0][2])

    def test_skipped_python_tests_are_not_reported_as_all_passing(self):
        self.assertTrue(self.measure(python=self.PYTHON.replace("OK", "OK (skipped=1)"))[0][2])

    def test_ignored_rust_tests_fail_with_a_diagnostic_even_with_a_green_exit(self):
        ignored = self.RUST.replace("0 ignored", "1 ignored")
        clean = self.RUST.replace("filtered out\n", "filtered out; finished in 0.01s\n")
        self.assertEqual(self.measure(rust=clean)[0][2], [])
        for rust in (clean + ignored, ignored + clean):
            with self.subTest(rust=rust):
                result, _ = self.measure(rust=rust)
                self.assertTrue(result[2], result)
                self.assertTrue(any("ignored" in p.lower() for p in result[2]), result)

    def test_unrelated_passing_text_is_not_a_rust_suite_summary(self):
        self.assertTrue(self.measure(rust="an example says 999 passed\n")[0][2])

    def test_run_error_or_timeout_fails_the_check_with_its_diagnostic(self):
        cases = (
            ((124, "cargo timed out after 1s\npartial output"), "partial output"),
            ((127, "could not run cargo: cargo missing"), "cargo missing"),
        )
        for outcome, diagnostic in cases:
            with self.subTest(outcome=outcome), \
                    patch.object(guard, "_run", return_value=outcome):
                result = guard.measure_tests(self.MODULES)
                self.assertTrue(result[2], result)
                self.assertIn(diagnostic, " ".join(result[2]))

    def test_a_failed_run_diagnostic_keeps_only_its_last_4000_characters(self):
        result, _ = self.measure(rust_exit=1, rust="x" * 5000 + "tail")
        self.assertTrue(result[2][0].endswith("x" * 3996 + "tail"), result[2])
        self.assertNotIn("x" * 3997, result[2][0])

    def test_job_limit_includes_cargo_and_defaults_for_invalid_values(self):
        pool = guard.ThreadPoolExecutor
        for jobs, expected in ((None, 9), ("", 9), ("0", 9), ("-2", 9), ("bad", 9),
                               ("6", 6), ("1", 1), ("99", 16)):
            env = {} if jobs is None else {"VRFKIT_JOBS": jobs}
            with self.subTest(jobs=jobs), patch.dict("os.environ", env, clear=True), \
                    patch.object(guard.os, "cpu_count", return_value=16), \
                    patch.object(guard, "ThreadPoolExecutor", wraps=pool) as executor:
                self.assertEqual(self.measure()[0], (3, 8, []))
                executor.assert_called_once_with(max_workers=expected)


class SubprocessDecodingTests(unittest.TestCase):
    def test_python_child_output_is_utf8_even_under_cp1252(self):
        for stream in ("stdout", "stderr"):
            with self.subTest(stream=stream), \
                    patch.dict("os.environ", {"PYTHONIOENCODING": "cp1252"}):
                code, output = guard._run(
                    [sys.executable, "-c",
                     f"import sys; print('\\u2014', file=sys.{stream})"], 60)
                self.assertEqual((code, output), (0, "\u2014\n"))

    def test_invalid_utf8_child_output_is_reported_not_replaced(self):
        for stream in ("stdout", "stderr"):
            with self.subTest(stream=stream):
                code, output = guard._run(
                    [sys.executable, "-c",
                     f"import sys; sys.{stream}.buffer.write(b'\\xff')"], 60)
                self.assertEqual(code, 126, output)
                self.assertIn("could not decode", output)
                self.assertIn("UTF-8", output)

    def test_stdout_only_keeps_only_stdout_on_success_and_combined_on_failure(self):
        child = ("import sys; sys.stdout.write('out\\n'); sys.stderr.write('err\\n'); "
                 "sys.exit(int(sys.argv[1]))")
        self.assertEqual(
            guard._run([sys.executable, "-c", child, "0"], 60, stdout_only=True),
            (0, "out\n"))
        self.assertEqual(
            guard._run([sys.executable, "-c", child, "3"], 60, stdout_only=True),
            (3, "out\nerr\n"))

    def test_stdout_only_still_rejects_invalid_utf8_on_stderr(self):
        code, output = guard._run(
            [sys.executable, "-c",
             "import sys; sys.stdout.write('ok'); sys.stderr.buffer.write(b'\\xff')"],
            60, stdout_only=True)
        self.assertEqual(code, 126, output)
        self.assertIn("UTF-8", output)

    def test_missing_executable_is_reported_as_127(self):
        with patch.dict("os.environ", {"FORCE_COLOR": "1", "PYTHON_COLORS": "1"}):
            _, output = guard._run(
                [sys.executable, "-c", "import os; print(os.environ['PYTHON_COLORS'])"], 60)
        self.assertEqual(output.strip(), "0")
        code, output = guard._run(["vrfkit-no-such-command"], 60)
        self.assertEqual(code, 127, output)
        self.assertIn("could not run vrfkit-no-such-command", output)

    def test_timeout_preserves_partial_output_and_replaces_invalid_utf8(self):
        def fake_popen(cmd, **kwargs):
            kwargs["stdout"].write(b"p\r\n\xff")
            kwargs["stderr"].write(b"e\n")
            child = MagicMock(pid=4321, returncode=None)
            child.__enter__.return_value = child
            child.wait.side_effect = [TimeoutExpired(cmd, 1), 0]
            return child

        with patch.object(guard.subprocess, "Popen", fake_popen), \
                patch.object(guard.subprocess, "run") as taskkill, \
                patch.object(guard.os, "killpg", create=True) as killpg:
            code, output = guard._run(["probe"], 1)
        self.assertEqual(code, 124, output)
        self.assertEqual(output, "probe timed out after 1s\np\r\n\ufffde\n")
        self.assertTrue(killpg.called or taskkill.called)


CHILD = (
    "import os,signal,sys; w,r=map(int,sys.argv[1:3]); pid=os.fork(); "
    "(os.write(w,f'{os.getpid()}\\n'.encode()),os.read(r,1),os._exit(0)) "
    "if pid==0 else (os.close(w),os.close(r),signal.pause())")


class RunProcessTests(unittest.TestCase):
    def test_timeout_kills_lingering_grandchild(self):
        if os.name == "nt":
            return self._windows_taskkill_timeout()
        ready_r, ready_w = os.pipe()
        release_r, release_w = os.pipe()
        state, real = {}, guard.subprocess.Popen

        def popen(cmd, **kwargs):
            p = state["child"] = real(cmd, pass_fds=(ready_w, release_r), **kwargs)
            os.close(ready_w)
            if not select.select([ready_r], [], [], 5)[0]:
                raise RuntimeError("grandchild did not report")
            state["grandchild"] = int(os.read(ready_r, 64))
            return p

        try:
            with patch.object(guard.subprocess, "Popen", popen):
                code, output = guard._run(
                    [sys.executable, "-c", CHILD, str(ready_w), str(release_r)], 0)
            self.assertEqual(code, 124, output)
            self.assertIsNotNone(state["child"].returncode)
            self.assertTrue(select.select([ready_r], [], [], 2)[0],
                            f"grandchild {state['grandchild']} survived timeout")
            self.assertEqual(os.read(ready_r, 1), b"")
        finally:
            os.close(release_w)
            child = state.get("child")
            if child:
                with suppress(OSError, TimeoutExpired):
                    child.kill()
                    real.wait(child, timeout=5)
                select.select([ready_r], [], [], 5)
            for fd in (ready_r, release_r) + (() if child else (ready_w,)):
                os.close(fd)

    def _windows_taskkill_timeout(self):
        child = MagicMock(pid=101, returncode=None)
        child.__enter__.return_value = child
        child.wait.side_effect = [TimeoutExpired("probe", 5), 0]
        with patch.object(guard.subprocess, "Popen", return_value=child) as popen, \
                patch.object(guard.subprocess, "run") as taskkill:
            self.assertEqual(guard._run(["probe"], 5)[0], 124)
        self.assertEqual(taskkill.call_args.args[0],
                         ["taskkill", "/T", "/F", "/PID", "101"])
        self.assertEqual((child.kill.call_count, child.wait.call_count), (1, 2))
        self.assertEqual(popen.call_args.kwargs.get("creationflags"),
                         guard.subprocess.CREATE_NEW_PROCESS_GROUP)
        self.assertNotIn("start_new_session", popen.call_args.kwargs)

    def test_interruption_stops_running_suites_before_waiting_for_the_pool(self):
        pool = Mock()
        with (patch.object(guard, "ThreadPoolExecutor", return_value=pool),
              patch.object(guard.subprocess, "Popen") as start,
              patch.object(guard.subprocess, "run"),
              patch.object(guard.os, "killpg", create=True),
              patch.object(guard, "kill_tree") as kill,
              ExitStack() as stack):
            start.return_value.__enter__.return_value = start.return_value

            def interrupt():
                children = pool.submit.call_args.kwargs["children"]
                stack.enter_context(children.launch(["active"]))
                raise KeyboardInterrupt

            def shutdown(**kwargs):
                kill.assert_called_once_with(start.return_value)
                children = pool.submit.call_args.kwargs["children"]
                with self.assertRaises(guard.CancelledError):
                    guard._run(["queued"], 30, children=children)
                start.assert_called_once()

            pool.submit.return_value.result.side_effect = interrupt
            pool.shutdown.side_effect = shutdown
            with self.assertRaises(KeyboardInterrupt):
                guard.measure_tests(["test_one.py", "test_two.py"])
            pool.shutdown.assert_called_once_with(wait=True, cancel_futures=True)

    def test_signal_during_popen_launch_cleans_the_child(self):
        child = MagicMock(pid=4321, returncode=None)
        child.__enter__.return_value = child
        child.__exit__.return_value = False
        child.wait.return_value = 0
        signum = signal.SIGINT
        handlers = {signum: signal.default_int_handler}

        def popen(*args, **kwargs):
            handlers[signum](signum, None)
            return child

        with (patch.object(signal, "getsignal", handlers.get),
              patch.object(signal, "signal", handlers.__setitem__),
              patch.object(guard.subprocess, "Popen", side_effect=popen),
              patch.object(guard.subprocess, "run") as taskkill,
              patch.object(guard.os, "killpg", create=True) as killpg):
            with guard.termination_signals(), self.assertRaises(KeyboardInterrupt):
                guard._run(["probe"], 30)
        self.assertTrue(killpg.called or taskkill.called)
        child.kill.assert_called()


class TestCountTests(unittest.TestCase):
    """A doc may not carry a stale suite size beside a live one."""

    LIVE = {"387", "120"}

    def test_a_stale_count_is_reported_with_its_line(self):
        text = "one\ncargo test --workspace **355 passing**\nthree"
        self.assertEqual(guard.stale_test_counts(text, self.LIVE), [(2, "355")])

    def test_a_live_count_elsewhere_does_not_excuse_a_stale_one(self):
        text = "- **387 tests** plus a validation suite\nverified: **355 passing**"
        self.assertEqual(guard.stale_test_counts(text, self.LIVE), [(2, "355")])

    def test_either_suite_count_is_accepted(self):
        self.assertEqual(guard.stale_test_counts("387 passing\n120 tests", self.LIVE), [])

    def test_a_number_that_is_not_a_count_claim_is_ignored(self):
        """Only "N tests" / "N passing" is a claim about the suites; README's
        "2,387 intermediate moves" is not."""
        self.assertEqual(
            guard.stale_test_counts("we recover 2,387 intermediate moves", self.LIVE), [])

    def test_a_count_that_names_its_suite_is_read(self):
        """README's highlight puts the suite between the number and the noun."""
        text = "- **355 Rust tests** plus a layered validation suite"
        self.assertEqual(guard.stale_test_counts(text, self.LIVE), [(1, "355")])
        self.assertEqual(guard.stale_test_counts("**387 Rust tests**", self.LIVE), [])

    def test_a_count_that_names_its_suite_must_be_that_suites(self):
        by_suite = {"Rust": {"387"}, "Python": {"120"}}
        self.assertEqual(guard.stale_test_counts(
            "**120 Rust tests**\n**387 Python tests**\n387 passing\n120 tests",
            self.LIVE, by_suite), [(1, "120"), (2, "387")])

    def test_a_count_is_quoted_only_by_a_count_claim_in_either_spelling(self):
        counts = {"tools": 1233}
        self.assertEqual(guard.unquoted_test_counts({"a.md": "**1,233 passing**"}, counts), [])
        self.assertEqual(guard.unquoted_test_counts({"a.md": "1233 Python tests"}, counts), [])
        # A number that merely contains the count, or is not a count claim, quotes nothing.
        for text in ("a byte count of 91,233,120", "1233 rows", "1,,233 tests",
                     "1,2,33 passing", "0.1233 tests"):
            with self.subTest(text=text):
                self.assertEqual(len(guard.unquoted_test_counts({"a.md": text}, counts)), 1)

    def test_the_shipped_readme_highlight_is_read(self):
        claims = [suite for line in guard.read(guard.README).splitlines()
                  for _count, suite in guard.TEST_COUNT_RE.findall(line)]
        self.assertIn("Rust", claims)

    def test_emphasis_and_signs_do_not_hide_suite_counts(self):
        text = ("_355 passing_\n-387 passing\n+120 passing\n"
                "foo_355 passing\n0.355 passing\n355-356 passing")
        self.assertEqual(guard.stale_test_counts(text, self.LIVE),
                         [(1, "355"), (2, "-387"), (3, "+120")])


class PlatformTestCountTests(unittest.TestCase):
    DOCS = {
        "README.md": "387 Rust tests (Windows)\n386 Rust tests (non-Windows)\n120 Python tests",
        "USAGE.md": "387 passing (Windows)\n386 passing (non-Windows)\n120 passing",
    }

    @staticmethod
    def cfg(name, width):
        family = "windows" if name == "windows" else "unix"
        return f'target_os="{name}"\ntarget_family="{family}"\ntarget_pointer_width="{width}"\n'

    def test_linux_devices_add_cases_beyond_other_unix_suites(self):
        text = ("387 Rust tests (Windows)\n398 Rust tests (Linux)\n"
                "396 Rust tests (other Unix)\n120 Python tests")
        self.assertEqual(guard.contradicting_test_counts({"a": text}), [])
        for name, platform, rust in (("windows", "Windows", 387), ("linux", "Linux", 398),
                                     ("macos", "other Unix", 396), ("freebsd", "other Unix", 396)):
            with self.subTest(name=name):
                self.assertEqual(guard.suite_platform(self.cfg(name, 64)), platform)
                self.assertEqual(guard.stale_test_counts(
                    text, {str(rust), "120"}, platform=platform), [])
                self.assertEqual(guard.unquoted_test_counts(
                    {"a": text}, {"rust": rust, "tools": 120}, platform=platform), [])

    def test_32_bit_targets_still_check_both_results_and_the_python_total(self):
        for name, rust in (("windows", 1659), ("freebsd", 1672), ("linux", 1677)):
            with (self.subTest(name=name), patch.object(guard, "_run", return_value=(0, self.cfg(name, 32))),
                  patch.object(guard, "measure_tests", return_value=(rust, 120, ["suite failed"])) as measure):
                self.assertEqual(guard._suite_problems(self.DOCS, self.DOCS), ["suite failed"])
                measure.assert_called_once_with()
                measure.return_value = (rust, 120, [])
                stale = {"a": "119 Python tests"}
                self.assertEqual(len(guard._suite_problems(stale, stale)), 2)

    def test_configured_target_controls_the_count_even_on_a_different_python_host(self):
        with (patch.dict(os.environ, {"CARGO_BUILD_TARGET": "x86_64-pc-windows-msvc",
                                      "VRFKIT_CARGO_TOOLCHAIN": "+stable"}),
              patch.object(sys, "platform", "linux"), patch.object(sys, "maxsize", 2**31 - 1),
              patch.object(guard, "_run", return_value=(0, self.cfg("windows", 64))) as run,
              patch.object(guard, "measure_tests", return_value=(387, 120, []))):
            self.assertEqual(guard._suite_problems(self.DOCS, self.DOCS), [])
            command = run.call_args.args[0]
            self.assertEqual(command[:3], ["cargo", "+stable", "rustc"])
            self.assertEqual(command[-3:], ["--", "--print", "cfg"])
            self.assertNotIn("--target", command)

    def test_missing_target_is_an_error_and_multiple_targets_have_no_single_total(self):
        for result in ((1, ""), (0, ""), (0, 'target_os="linux"\n')):
            with (patch.object(guard, "_run", return_value=result),
                  patch.object(guard, "measure_tests", return_value=(386, 120, []))):
                [problem] = guard._suite_problems(self.DOCS, self.DOCS)
                self.assertIn("Cargo test target", problem)
        self.assertIsNone(guard.suite_platform(self.cfg("linux", 64) + self.cfg("windows", 64)))

    def test_non_windows_claim_still_applies_to_each_unix_suite(self):
        text = "386 Rust tests (non-Windows)\n388 Rust tests (Linux)\n120 Python tests"
        self.assertTrue(guard.contradicting_test_counts({"a": text}))
        self.assertEqual(guard.stale_test_counts(text, {"388", "120"}, platform="Linux"), [(1, "386")])
        self.assertEqual(guard.stale_test_counts(text, {"386", "120"}, platform="other Unix"), [])

    def test_each_platform_checks_its_own_live_suite_counts(self):
        for platform, rust in (("Windows", 387), ("non-Windows", 386)):
            with self.subTest(platform=platform):
                by_suite = {"Rust": {str(rust)}, "Python": {"120"}}
                live = by_suite["Rust"] | by_suite["Python"]
                for text in self.DOCS.values():
                    self.assertEqual(guard.stale_test_counts(
                        text, live, by_suite, platform=platform), [])
                self.assertEqual(guard.unquoted_test_counts(
                    self.DOCS, {"rust": rust, "tools": 120}, platform=platform), [])

    def test_a_stale_count_on_the_selected_platform_is_not_excused(self):
        text = "387 Rust tests (Windows)\n385 Rust tests (non-Windows)\n120 Python tests"
        self.assertEqual(guard.stale_test_counts(
            text, {"386", "120"}, platform="non-Windows"), [(2, "385")])
        self.assertEqual(guard.stale_test_counts(
            text, {"387", "120"}, platform="Windows"), [])

    def test_an_unqualified_count_still_applies_on_every_platform(self):
        self.assertEqual(guard.stale_test_counts(
            "385 Rust tests\n386 Rust tests (non-Windows)",
            {"386", "120"}, platform="non-Windows"), [(1, "385")])

    def test_another_platforms_count_cannot_satisfy_a_missing_local_claim(self):
        self.assertEqual(len(guard.unquoted_test_counts(
            {"a.md": "387 Rust tests (Windows)\n120 Python tests"},
            {"rust": 386, "tools": 120}, platform="non-Windows")), 1)

    def test_two_platform_specific_rust_counts_are_not_a_contradiction(self):
        self.assertEqual(guard.contradicting_test_counts(self.DOCS), [])

    def test_a_third_count_within_one_platform_is_a_contradiction(self):
        docs = dict(self.DOCS)
        docs["README.md"] += "\n385 Rust tests (non-Windows)"
        self.assertTrue(guard.contradicting_test_counts(docs))


class TableSizeClaimTests(unittest.TestCase):
    """Every number that claims to BE a table size must be the live one, even
    one line from the correct one."""

    LENGTHS = ("1255", "84")

    def test_bad_grouping_cannot_match_and_build_ranges_are_prose(self):
        docs = {"a.md": "1,,255 entries\n12.01--12.05 handles these records"}
        problems = guard.stale_table_size_claims(docs, self.LENGTHS)
        self.assertEqual(len(problems), 1, problems)
        self.assertIn("a.md:1", problems[0])

    def test_a_stale_entry_count_beside_the_live_one_is_caught(self):
        docs = {"README.md": "the overlay table (1,255 entries, 84 handles)\n"
                             "elsewhere: 1,185 entries"}
        problems = guard.stale_table_size_claims(docs, self.LENGTHS)
        self.assertEqual(len(problems), 1, problems)
        self.assertIn("1,185", problems[0])
        self.assertIn("README.md:2", problems[0])

    def test_a_stale_handle_count_is_caught(self):
        problems = guard.stale_table_size_claims(
            {"USAGE.md": "overlay table 1,255 + 63 handles"}, self.LENGTHS)
        self.assertTrue(any("63" in p for p in problems), problems)

    def test_both_spellings_of_the_live_numbers_pass(self):
        docs = {"a.md": "1,255 entries and 84 handles",
                "b.md": "1255 entries and 84 handles"}
        self.assertEqual(guard.stale_table_size_claims(docs, self.LENGTHS), [])

    def test_punctuation_before_word_handles_is_not_a_size_claim(self):
        docs = {"USAGE.md": "identifiers, handles, checksums, and payloads"}
        self.assertEqual(guard.stale_table_size_claims(docs, self.LENGTHS), [])

    def test_emphasis_and_signs_do_not_hide_table_sizes(self):
        text = ("_1,185 entries_\n-1,255 entries\n+84 handles\n"
                "foo_12 entries\n12-13 handles\n12.01--12.05 handles")
        problems = guard.stale_table_size_claims({"a.md": text}, self.LENGTHS)
        self.assertEqual(len(problems), 3, problems)
        for quoted, problem in zip(("1,185", "-1,255", "+84"), problems, strict=True):
            self.assertIn(quoted, problem)


class MeasurementFailureTests(unittest.TestCase):
    """A measurement that could not be taken is reported, not left to skip
    every claim that depends on it."""

    def test_a_working_measurement_covers_every_measured_phrase(self):
        problems = []
        counts = guard.measured_counts(problems)
        self.assertEqual(set(counts), set(guard.MEASURED_RE))
        self.assertEqual(problems, [])
        self.assertEqual(counts["golden"], 88)
        self.assertGreater(counts["metrics_builds"], 0)

    def test_a_failed_measurement_is_reported_rather_than_skipped(self):
        real = guard.read

        def unreadable_golden(path):
            return "" if path.name == "golden_vectors.rs" else real(path)

        problems = []
        with patch.object(guard, "read", side_effect=unreadable_golden):
            counts = guard.measured_counts(problems)
        self.assertNotIn("golden", counts)
        self.assertEqual(len(problems), 1, problems)
        self.assertIn("golden", problems[0])


class ContradictingCountTests(unittest.TestCase):
    """The half of the count check that survives `--fast`: with exactly two
    suites, a third distinct value is a contradiction."""

    def test_a_third_distinct_count_is_reported(self):
        docs = {"README.md": "- **394 tests**\nverified: **355 passing**",
                "USAGE.md": "# 133 passing"}
        problems = guard.contradicting_test_counts(docs)
        self.assertTrue(problems)
        self.assertIn("355", " ".join(problems))

    def test_two_different_counts_for_one_named_suite_already_contradict_each_other(self):
        for suite in ("Python", "Rust"):
            with self.subTest(suite=suite):
                text = f"35 {suite} tests\n31 {suite} tests"
                self.assertTrue(guard.contradicting_test_counts({"a": text}))

    def test_matching_the_number_but_naming_another_suite_does_not_quote_it(self):
        self.assertTrue(guard.unquoted_test_counts({"a": "123 Rust tests"}, {"tools": 123}))

    def test_overlong_measured_route_claims_are_reported(self):
        claim = "5" * 5000 + " measured routes"
        self.assertTrue(guard.check_route_count({"a": claim}))

    def test_the_two_live_suites_are_not_a_contradiction(self):
        docs = {"README.md": "394 tests and the Python suite has 133 tests",
                "USAGE.md": "394 passing\n133 passing"}
        self.assertEqual(guard.contradicting_test_counts(docs), [])

    def test_one_count_everywhere_is_not_a_contradiction(self):
        docs = {"README.md": "394 tests", "USAGE.md": "394 passing"}
        self.assertEqual(guard.contradicting_test_counts(docs), [])

    def test_fast_mode_reports_bad_grouping_even_beside_the_same_digits(self):
        self.assertTrue(guard.contradicting_test_counts({"a.md": "1,,233 tests\n1,233 tests"}))

    def test_a_stale_highlight_is_a_third_count(self):
        docs = {"README.md": "- **390 Rust tests** plus\n394 passing",
                "USAGE.md": "# 133 passing"}
        self.assertIn("390", " ".join(guard.contradicting_test_counts(docs)))

    def test_the_report_names_every_site_so_the_stale_one_can_be_found(self):
        docs = {"README.md": "394 tests\n355 passing", "USAGE.md": "133 passing"}
        joined = " ".join(guard.contradicting_test_counts(docs))
        for expected in ("README.md:1", "README.md:2", "USAGE.md:1"):
            self.assertIn(expected, joined)


class MeasuredCountTests(unittest.TestCase):
    """Counts produced by something runnable, quoted in prose that rots."""

    def test_three_different_correction_counts_are_all_caught(self):
        text = "(85 corrections)\nsays 86 corrections\n# 49 corrections present"
        problems = guard.stale_measured_counts({"x.md": text}, {"corrections": 85})
        self.assertEqual(len(problems), 2, problems)

    def test_a_stale_golden_vector_count_is_caught(self):
        text = "66 mechanically extracted golden vectors (11 staging"
        problems = guard.stale_measured_counts({"x.md": text}, {"golden": 77})
        self.assertEqual(len(problems), 1, problems)
        self.assertIn("66", problems[0])

    def test_a_metrics_build_count_counts_only_beside_its_guard(self):
        live = {"metrics_builds": 7}
        unrelated = "The transform is shared across 7 builds (5 builds before)."
        self.assertEqual(guard.stale_measured_counts({"x.md": unrelated}, live), [])
        stale = "| `check_metrics_baseline.py` | rounds, score, K/D/A (5 builds) |"
        self.assertEqual(len(guard.stale_measured_counts({"x.md": stale}, live)), 1)

    def test_live_correction_count_is_pinned(self):
        # Pinned on purpose: a verified typing change must change it visibly.
        self.assertEqual(guard.measured_counts()["corrections"], 349)

    def test_decimal_and_malformed_comma_are_not_suffix_matched(self):
        for text, live in (("12.5 corrections", 5), ("1,,2 corrections", 2), ("-12 corrections", 12)):
            with self.subTest(text=text):
                problems = guard.stale_measured_counts({"x.md": text}, {"corrections": live})
                self.assertTrue(problems and problems[0].startswith("x.md:1"), problems)
        self.assertEqual(guard.stale_measured_counts(
            {"x.md": "(1,234 corrections).\n12 builds"},
            {"corrections": 1234, "metrics_builds": 7}), [])

    def test_emphasis_padding_and_embedded_identifiers(self):
        text = "_85 corrections_\nfoo_85 corrections\n0012 corrections"
        problems = guard.stale_measured_counts({"x.md": text}, {"corrections": 12})
        self.assertEqual(len(problems), 1, problems)
        self.assertIn("x.md:1", problems[0])


class GeneratedInventoryTests(unittest.TestCase):
    def test_a_missing_checksum_table_is_reported(self):
        docs = {
            name: " ".join(
                value
                for target, generator in guard.GENERATED_INVENTORY.items()
                if not target.endswith("checksum_table.rs")
                for value in (target, generator)
            )
            for name in guard.GENERATED_INVENTORY_DOCS
        }
        problems = guard.check_generated_inventory(docs)
        self.assertTrue(any("checksum_table.rs" in p for p in problems), problems)


class BaselineFigureTests(unittest.TestCase):
    def test_a_stale_export_measurement_is_reported(self):
        tables = guard.baseline_table_figures()
        live = f"{tables['fields.parquet'][0]:,}"
        stale = f"{tables['fields.parquet'][0] + 1:,}"
        rows = "\n".join(f"| `{name}` | {n:,} | {size:,} |"
                         for name, (n, size) in tables.items())
        docs = {"README.md": rows.replace(live, stale, 1)}
        problems = guard.check_baseline_figures(docs, tables)
        self.assertTrue(any("fields.parquet" in p for p in problems), problems)

    def test_a_missing_baseline_table_is_reported(self):
        tables = guard.baseline_table_figures()
        problems = guard.check_baseline_figures(
            {"README.md": "No measured export table here."}, tables
        )
        self.assertEqual(len(problems), len(tables), problems)

    def test_every_checkpoint_table_is_checked_against_its_own_baseline(self):
        checkpoint = json.loads(guard.read(
            guard.REPO / "tools" / "baselines" / "checkpoint_02d4d478.json"))
        expected = {
            f"{name}.parquet": (int(values["rows"]), int(values["bytes"]))
            for name, values in checkpoint["parquet"].items()
            if name.startswith("checkpoint_")
        }
        self.assertGreater(len(expected), 1, "the baseline lost its checkpoint tables")
        tables = guard.baseline_table_figures()
        self.assertEqual({name: tables.get(name) for name in expected}, expected)

    def test_malformed_comma_grouped_cell_is_reported_not_coerced(self):
        problems = guard.check_baseline_figures(
            {"README.md": "| `fields.parquet` | 1,,2 | 34 |"}, {"fields.parquet": (12, 34)})
        self.assertTrue(problems and problems[0].startswith("README.md:1"), problems)

    def test_leading_zeros_are_the_same_measured_figures(self):
        self.assertTrue(guard.check_baseline_figures(
            {"USAGE.md": "| `fields.parquet` | 0012.5 | 34 |"},
            {"fields.parquet": (12, 34)}))
        self.assertEqual(guard.check_baseline_figures(
            {"USAGE.md": "| `fields.parquet` | 0012 | 0034 |"},
            {"fields.parquet": (12, 34)}), [])


class OverlayCounterTests(unittest.TestCase):
    COUNTERS = {**dict.fromkeys(guard.OVERLAY_COUNTER_KEYS.values(), 12), "overlay_rows_offered": 12}

    def test_typed_percentage_uses_the_cli_operation_order_and_precision(self):
        # In binary64, 23/80*100 is just below 28.75. The renderer rounds to 28.7.
        counters = {"overlay_decoded_ok": 23, "overlay_rows_offered": 80}
        with self.subTest(valid=True):
            self.assertEqual(guard.stale_overlay_counters(
                {"README.md": "Typed: 28.7%\nTyped: 028.750%"}, counters), [])
        for claim in ("Typed: 28.8%", "Typed: 28.750000000000000001%", "Typed: 2.87e1%"):
            with self.subTest(claim=claim):
                self.assertTrue(guard.stale_overlay_counters({"README.md": claim}, counters))

    def test_counter_scanner_cannot_accept_a_partial_number_or_borrow_the_next_line(self):
        text = "\n".join(f"{label}: 12" for label in guard.OVERLAY_COUNTER_KEYS)
        for damaged in (text, text.replace("Decoded OK: 12", "Decoded OK:\n12") + "\nTyped: 100%"):
            with self.subTest(damaged=damaged):
                self.assertTrue(guard.check_overlay_counters_present(damaged, self.COUNTERS))
        for literal in ("12e4", "12_345", "12-34", "12,300k", "12,,", "12..", "12_", "_12"):
            with self.subTest(literal=literal):
                self.assertTrue(guard.stale_overlay_counters({"README.md": f"Raw/Skip: {literal}"}, self.COUNTERS))
        self.assertEqual(guard.stale_overlay_counters(
            {"README.md": "Decoded OK: 12, Raw/Skip: _12_."}, self.COUNTERS), [])


    def test_malformed_counter_decimal_and_typed_literals_are_line_problems(self):
        for line in ("Decoded OK: 1,,2", "Decoded OK: 12.5", "Decoded OK: -12",
                     "Decoded OK: １２", "Typed: 1.2.3%", "Typed: .%"):
            with self.subTest(line=line):
                problems = guard.stale_overlay_counters({"README.md": line}, self.COUNTERS)
                self.assertTrue(problems and problems[0].startswith("README.md:1"), problems)
        self.assertEqual(guard.stale_overlay_counters(
            {"README.md": "Decoded OK: 12\nTyped: 100.0%\nTyped: ."}, self.COUNTERS), [])

    def test_well_formed_stale_counts_and_typed_percentages_both_fail(self):
        problems = guard.stale_overlay_counters(
            {"README.md": "Decoded OK: 13\nTyped: 99.90%"}, self.COUNTERS)
        self.assertEqual(len(problems), 2, problems)
        self.assertIn("README.md:1: says Decoded OK 13", problems[0])
        self.assertIn("README.md:2: says Typed 99.90%", problems[1])

    def test_leading_zeros_are_the_same_counter(self):
        self.assertEqual(guard.stale_overlay_counters(
            {"README.md": "Decoded OK: 0012"}, self.COUNTERS), [])


class ReleaseVersionTests(unittest.TestCase):
    def docs(self, version="0.8.1", **overrides):
        docs = {
            "README.md": (f"These examples target [**{version}**](https://x/releases/tag/v{version}).\n"
                          f"git clone --branch v{version} --single-branch x\n"
                          f"The current release is **{version}**.\n"),
            "docs/ADOPTION.md": (f"This guide describes release {version}. For\n"
                                 f"Select the `v{version}` tag when cloning\n"),
            "docs/USAGE.md": f"target release {version} (tag `v{version}`).\n",
        }
        docs.update(overrides)
        return docs

    def test_matching_versions_pass(self):
        self.assertEqual(guard.check_release_version(self.docs(), "0.8.1"), [])
        self.assertEqual(guard.check_release_version(self.docs("1.2.3-rc.1"), "1.2.3-rc.1"), [])

    def test_each_quoting_shape_is_compared(self):
        for name in guard.RELEASE_DOCS:
            for old in ("0.8.0", "0.9.0", "0.8.10"):
                with self.subTest(name=name, old=old):
                    stale = self.docs(**{name: self.docs(old)[name]})
                    problems = guard.check_release_version(stale, "0.8.1")
                    self.assertTrue(problems)
                    self.assertTrue(all(p.startswith(name) for p in problems), problems)

    def test_one_stale_line_among_correct_ones_is_reported_with_its_number(self):
        readme = self.docs()["README.md"].replace("--branch v0.8.1", "--branch v0.7.0")
        problems = guard.check_release_version(self.docs(**{"README.md": readme}), "0.8.1")
        self.assertEqual(len(problems), 1)
        self.assertIn("README.md:2:", problems[0])
        self.assertIn("0.7.0", problems[0])

    def test_a_doc_that_names_no_release_cannot_pass_by_silence(self):
        problems = guard.check_release_version(self.docs(**{"docs/USAGE.md": "no version here"}), "0.8.1")
        self.assertEqual(problems, ["docs/USAGE.md: names no release version; expected 0.8.1"])

    def test_historical_versions_in_prose_are_not_current_release_claims(self):
        usage = "Upgrading to 0.6.0 and v0.2.0 notes.\n" + self.docs()["docs/USAGE.md"]
        self.assertEqual(guard.check_release_version(self.docs(**{"docs/USAGE.md": usage}), "0.8.1"), [])

    def test_the_committed_docs_quote_the_workspace_version(self):
        docs = {name: guard.read(guard.REPO / name) for name in guard.RELEASE_DOCS}
        self.assertEqual(guard.check_release_version(docs, guard.workspace_version()), [])
        for text in docs.values():
            self.assertTrue(any(p.search(text) for p in guard.RELEASE_CLAIM_RES))

    def test_build_metadata_is_normalized_but_prerelease_must_match(self):
        for dv, wv in (("0.9.0", "0.9.0+meta"), ("0.9.0+meta", "0.9.0+meta"),
                       ("0.9.0+meta", "0.9.0"), ("1.0.0-rc-2+one.two", "1.0.0-rc-2+other")):
            with self.subTest(doc=dv, workspace=wv):
                self.assertEqual(guard.check_release_version(self.docs(dv), wv), [])
        self.assertTrue(guard.check_release_version(self.docs("0.9.0-rc.2"), "0.9.0-rc.1+meta"))

    def test_a_correct_release_prefix_does_not_hide_a_mistyped_tag(self):
        for suffix in (".1", "junk", "+"):
            with self.subTest(suffix=suffix):
                docs = {"README.md": "target release 0.8.1.\n--branch v0.8.1" + suffix}
                self.assertTrue(guard.check_release_version(docs, "0.8.1"))


class MojibakeTests(unittest.TestCase):
    """A CP949 byte read as something else leaves Hangul or U+FFFD in a doc
    written in English; the check names the line and always runs."""

    BAD = "ok\ninside [0,1]\uc9fc here\nalso \ufffd\n"

    def test_hangul_and_the_replacement_character_are_reported_with_their_line(self):
        self.assertEqual(guard.mojibake_lines(self.BAD), [(2, "\uc9fc"), (3, "\ufffd")])
        self.assertEqual(guard.check_mojibake({"notes/X.md": self.BAD}), [
            "notes/X.md:2: contains '\uc9fc', likely a mis-decoded byte",
            "notes/X.md:3: contains '\ufffd', likely a mis-decoded byte"])

    def test_every_hangul_block_and_the_jamo_are_detected(self):
        for char in ("\u1100", "\u11ff", "\u3131", "\u318e", "\uac00", "\ud7a3"):
            with self.subTest(char=char):
                self.assertEqual(len(guard.mojibake_lines("a" + char + "b")), 1)

    def test_english_prose_symbols_and_other_scripts_are_not_flagged(self):
        clean = "plain, \u2014 dashes, \u00e9, \u2713, \u2264, `code` and \u4e2d\u6587\n"
        self.assertEqual(guard.mojibake_lines(clean), [])
        self.assertEqual(guard.check_mojibake({"a.md": clean, "b.md": ""}), [])

    def test_a_mis_decoded_byte_in_a_checked_doc_fails_every_run(self):
        # The check runs over every link-checked doc without any flag; the
        # legacy flag changes nothing.
        broken = any(guard.mojibake_lines(guard.read(path)) for path in guard.link_checked_docs())
        with patch.object(guard, "anchor_problems", return_value=[]):
            for argv in (("--fast",), ("--fast", "--check-mojibake")):
                code, _, err = run_cli(guard.main, *argv, prog="check_docs.py")
                self.assertEqual("mis-decoded byte" in err, broken, err)
                if broken:
                    self.assertEqual(code, 1, err)
        self.assertFalse(broken, "a checked doc holds Hangul or U+FFFD")

    def test_the_check_is_wired_into_main_without_a_flag(self):
        with patch.object(guard, "link_checked_docs", return_value=[]), \
                patch.object(guard, "check_mojibake", return_value=["X.md:1: bad"]) as spy, \
                patch.object(guard, "anchor_problems",
                             return_value=["A.md:1: sentinel anchor problem"]) as anchors:
            code, _, err = run_cli(guard.main, "--fast", prog="check_docs.py")
        self.assertTrue(spy.called)
        anchors.assert_called_once()
        self.assertIsInstance(anchors.call_args.args[0], dict)
        self.assertEqual(code, 1)
        self.assertIn("X.md:1: bad", err)
        self.assertIn("A.md:1: sentinel anchor problem", err)


class CargoToolchainTests(unittest.TestCase):
    def test_default_is_the_msrv_toolchain(self):
        with patch.dict("os.environ", clear=False) as env:
            env.pop("VRFKIT_CARGO_TOOLCHAIN", None)
            self.assertEqual(guard.cargo_toolchain(), ["+1.86.0"])

    def test_the_environment_overrides_it_and_empty_means_the_default_toolchain(self):
        with patch.dict("os.environ", {"VRFKIT_CARGO_TOOLCHAIN": "+stable"}):
            self.assertEqual(guard.cargo_toolchain(), ["+stable"])
        with patch.dict("os.environ", {"VRFKIT_CARGO_TOOLCHAIN": ""}):
            self.assertEqual(guard.cargo_toolchain(), [])

    def test_the_measurement_runs_cargo_with_the_chosen_toolchain(self):
        seen = []

        def run(cmd, timeout, *, stdout_only=False, **_):
            seen.append(cmd)
            if cmd[0] == "cargo":
                return 0, "test result: ok. 1 passed; 0 failed\n"
            return 0, "Ran 1 test in 0.01s\n\nOK\n"

        for chosen, expected in (("+nightly", ["cargo", "+nightly", "test"]), ("", ["cargo", "test"])):
            seen.clear()
            with self.subTest(chosen=chosen), patch.dict("os.environ", {"VRFKIT_CARGO_TOOLCHAIN": chosen}), \
                    patch.object(guard, "_run", side_effect=run):
                guard.measure_tests(["test_a.py"])
            [cargo] = [c for c in seen if c[0] == "cargo"]
            self.assertEqual(cargo[:len(expected)], expected)


class LinkedDocDiscoveryTests(TempDirTestCase):
    def test_docs_in_subdirectories_are_link_checked_too(self):
        checked = {p.relative_to(guard.REPO).as_posix() for p in guard.link_checked_docs()}
        nested = {p.relative_to(guard.REPO).as_posix() for p in (guard.REPO / "docs").rglob("*.md")
                  if p.parent != guard.REPO / "docs"}
        self.assertLessEqual(nested, checked)
        self.assertLessEqual({p.relative_to(guard.REPO).as_posix()
                              for p in (guard.REPO / "docs").glob("*.md")}, checked)

    def test_a_nested_doc_is_found_by_the_glob(self):
        import tempfile
        from pathlib import Path
        folder = "docs"  # spelled apart so check_docs does not read a test string as a citation
        with tempfile.TemporaryDirectory() as t, patch.object(guard, "REPO", Path(t)):
            (Path(t) / folder / "deep" / "er").mkdir(parents=True)
            for name in ("top.md", "deep/mid.md", "deep/er/low.md", "deep/x.txt"):
                (Path(t) / folder / name).write_text("x", encoding="utf-8")
            found = {p.relative_to(Path(t)).as_posix() for p in guard.link_checked_docs()}
        self.assertLessEqual({f"{folder}/top.md", f"{folder}/deep/mid.md", f"{folder}/deep/er/low.md"}, found)
        self.assertNotIn(f"{folder}/deep/x.txt", found)

    def test_unlistable_docs_directories_are_not_silently_skipped(self):
        root = self.tmp()
        nested = root / "docs" / "archive"
        nested.mkdir(parents=True)
        old = nested / "old.md"
        old.write_text("[x](gone.md)\n", encoding="utf-8")
        with patch.object(guard, "REPO", root):
            self.assertIn(old, guard.link_checked_docs())
            for target in (root / "docs", nested):
                with self.subTest(target=target.name), denied_listing(target):
                    with self.assertRaises(PermissionError):
                        guard.link_checked_docs()


class DocCoverageTests(unittest.TestCase):
    def test_data_md_contributing_and_claude_md_are_covered(self):
        self.assertLessEqual({"docs/DATA.md", "CONTRIBUTING.md", "CLAUDE.md"},
                             set(guard.ALL_DOCS))


class CheckCountTests(unittest.TestCase):
    # The contract is independent of the implementation's current list.
    FAST = (
        "check_tools", "check_crates", "check_route_count", "check_table_sizes",
        "stale_table_size_claims", "contradicting_test_counts", "measured_counts",
        "stale_measured_counts", "check_generated_inventory", "check_baseline_figures",
        "overlay_partition_problems", "stale_overlay_counters",
        "check_overlay_counters_present", "unresolved_links", "check_release_version",
        "check_build_verification", "check_transform_evidence", "anchor_problems",
        "check_mojibake",
    )

    def test_each_check_reaches_the_cli_even_if_another_has_failed(self):
        def missing_measurement(problems):
            problems.append("missing/measured_counts")
            return {}

        for args in (("--fast",), ("--fast", "--check-mojibake"), ()):
            with self.subTest(args=args), ExitStack() as stack:
                for name in self.FAST:
                    if name == "measured_counts":
                        stack.enter_context(patch.object(guard, name, side_effect=missing_measurement))
                    else:
                        stack.enter_context(patch.object(guard, name, return_value=[f"missing/{name}"]))
                suite = stack.enter_context(patch.object(
                    guard, "measure_tests", return_value=(1, 1, ["missing/measure_tests"])))
                stack.enter_context(patch.object(guard, "_test_platform", return_value="Linux"))
                code, out, err = run_cli(guard.main, *args, prog="check_docs.py")
                self.assertEqual(code, 1, out + err)
                self.assertIn(f"{19 if args else 20} checks\n", out)
                for name in self.FAST:
                    self.assertIn(f"missing/{name}\n", err)
                if args:
                    suite.assert_not_called()
                    self.assertNotIn("missing/measure_tests", err)
                else:
                    suite.assert_called_once_with()
                    self.assertIn("missing/measure_tests", err)

    def test_full_mode_rejects_successful_suites_with_stale_quoted_counts(self):
        with patch.object(guard, "measure_tests", return_value=(1, 1, [])), \
                patch.object(guard, "_test_platform", return_value="Linux"), \
                patch.object(guard, "anchor_problems", return_value=[]):
            code, out, err = run_cli(guard.main, prog="check_docs.py")
        self.assertEqual(code, 1, out + err)
        self.assertIn("the suites are 1 (Rust) and 1 (Python)", err)


class CliInputTests(TempDirTestCase):
    """Input and console failures are reported CLI errors, never tracebacks."""

    def run_fast(self, encoding=None, **patches):
        with patch.object(guard, "anchor_problems", return_value=[]), patch.multiple(guard, **patches):
            return run_cli(guard.main, "--fast", prog="check_docs.py", encoding=encoding)

    def assert_cli(self, code, err, expected, substring):
        self.assertEqual(code, expected, err)
        self.assertIn(substring, err)
        self.assertNotIn("Traceback", err)

    def test_a_doc_without_the_route_count_fails_the_run(self):
        never = guard.re.compile("a^")
        code, out, err = self.run_fast(ROUTE_COUNT_RE=never)
        self.assertEqual(code, 1, out + err)
        self.assertIn("DATA.md: states no measured route count", out + err)

    def test_missing_or_malformed_required_inputs_exit_2(self):
        root = self.tmp()

        def baseline(data, metrics=b'{"replays": {}}'):
            folder = self.tmp()
            (folder / "metrics_builds.json").write_bytes(metrics)
            (folder / "export_02d4d478.json").write_bytes(data)
            checkpoint = guard.EXPORT_BASELINE.with_name("checkpoint_02d4d478.json")
            (folder / checkpoint.name).write_bytes(checkpoint.read_bytes())
            return {"EXPORT_BASELINE": folder / "export_02d4d478.json"}

        version = guard.workspace_version
        (root / "Cargo.toml").write_bytes(b"[bad")
        (root / "build_verification.json").write_bytes(b"{bad")
        cases = [
            ("README.md", {"README": root / "README.md"}),
            ("Cargo.toml", {"workspace_version": lambda: version(root)}),
            ("export_02d4d478.json", baseline(b"\xff")),
            ("export_02d4d478.json", baseline(b'{"parquet": {}}')),
            ("export_02d4d478.json", baseline(b'{"counters": {"x": true}}')),
            ("export_02d4d478.json", baseline(b'{"counters": {"x": 1e999}}')),
            ("export_02d4d478.json", baseline(b'{"counters": {}, "counters": {}}')),
            ("metrics_builds.json", baseline(b"{}", metrics=b"{bad")),
            ("metrics_builds.json", baseline(b"{}", metrics=b"[]")),
            ("build_verification.json", {"BUILD_AUDIT": root / "build_verification.json"}),
        ]
        for name, patches in cases:
            with self.subTest(name=name):
                code, _, err = self.run_fast(**patches)
                self.assert_cli(code, err, 2, name)

    def test_invalid_utf8_doc_is_reported_as_mojibake(self):
        bad = self.tmp() / "bad.md"
        bad.write_bytes(b"ok\n\xff\n")
        doc = Mock(wraps=bad, suffix=bad.suffix, relative_to=lambda _: bad.relative_to(bad.parent))
        code, _, err = self.run_fast(encoding="cp1252", link_checked_docs=lambda: [doc])
        self.assert_cli(code, err, 1, "bad.md:2: contains '\\ufffd', likely a mis-decoded byte")

    def test_restricted_console_escapes_unencodable_diagnostic(self):
        code, _, err = self.run_fast(encoding="cp1252", check_mojibake=lambda _: [
            "X.md:1: contains '\ufffd'"])
        self.assert_cli(code, err, 1, "\\ufffd")

    def test_nonnumeric_or_fractional_export_figures_are_invalid_inputs(self):
        for field, value in (("rows", 1.5), ("bytes", False), ("rows", "2")):
            with self.subTest(field=field), self.assertRaisesRegex(ValueError, guard.EXPORT_BASELINE.name):
                document = json.loads(guard.EXPORT_BASELINE.read_bytes())
                document["parquet"]["fields"][field] = value
                guard.baseline_table_figures(document)

    def test_missing_or_zero_offered_count_reports_a_partition_problem(self):
        for offered in (None, 0):
            with self.subTest(offered=offered):
                counters = dict.fromkeys((*guard.OVERLAY_COUNTER_KEYS.values(), *guard.OVERLAY_PARTITION), 0)
                if offered is not None:
                    counters["overlay_rows_offered"] = offered
                self.assertTrue(guard.overlay_partition_problems(counters))
                self.assertEqual(guard.stale_overlay_counters({"x.md": "Typed: 1%"}, counters), [])


if __name__ == "__main__":
    unittest.main()
