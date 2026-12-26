"""overlay_mirror.py: the Rust overlay-table parsers and the resolution order.

Both checkers (check_checksum_types.py, check_entry_survival.py) trust these
parsers to read a table whole, so each one is tested here on text shaped like
the Rust source, including the shapes that must be refused, and against the
repository's own tables so a rustfmt change that the pattern misses fails here
instead of silently checking fewer entries.
"""
import json
import unittest

from support import REPO
from check_checksum_types import Resolver, canonical_type
from entry_catalog import Overlay, Sources, load_catalog
import overlay_mirror as mirror

OVERLAY = '''
pub static OVERLAY_TABLE: [OverlayEntry; 2] = [
    OverlayEntry {
        group_path: "/Game/A.A_C",
        field_name: "Health",
        field_type: FieldType::Float,
    },
    OverlayEntry {
        group_path: "/Game/A.A_C",
        field_name: "Pos",
        field_type: FieldType::Vector { scale: 100 },
    },
];
'''

HANDLES = '''
pub static OVERLAY_HANDLE_TABLE: [OverlayHandleEntry; 2] = [
    OverlayHandleEntry {
        group_path: "/Game/A.A_C",
        handle: 7,
        field_name: "Health",
    },
    OverlayHandleEntry { group_path: "/Game/B.B_C", handle: 7, field_name: "Armor" },
];
'''


class UnescapeTests(unittest.TestCase):
    def test_escaped_quote_backslash_and_continuation(self):
        self.assertEqual(mirror.unescape(r'a\"b'), 'a"b')
        self.assertEqual(mirror.unescape("a\\\\b"), "a\\b")
        # A backslash-newline drops the newline and the next line's indentation.
        self.assertEqual(mirror.unescape("/Game/X\\\n    /Y.Y_C"), "/Game/X/Y.Y_C")
        self.assertEqual(mirror.unescape("/Game/X\\\r\n\t/Y.Y_C"), "/Game/X/Y.Y_C")

    def test_escaped_ascii_and_unicode_keep_the_rust_literal_value(self):
        self.assertEqual(mirror.unescape(r"\x41\u{42}\u{1_f642}\r\n\t\0"), "AB\U0001f642\r\n\t\0")
        self.assertEqual(mirror.unescape(r"\\x41"), r"\x41")
        for raw in (r"\x80", r"\u{d800}", r"\u{110000}", r"\q"):
            with self.subTest(literal=raw), self.assertRaises(mirror.ParseError):
                mirror.unescape(raw)

    def test_plain_text_is_unchanged(self):
        self.assertEqual(mirror.unescape("/Game/Plain.Plain_C"), "/Game/Plain.Plain_C")

    def test_escape_replacement_order_and_malformed_backslash(self):
        # `\"` is replaced before `\\`, so `\\"` becomes `\"`, not `"`.
        self.assertEqual(mirror.unescape('\\\\"'), '\\"')
        self.assertEqual(mirror.unescape("a\\"), "a\\")
        self.assertEqual(mirror.unescape("a\\\n  b"), "ab")


class ArrayBodyTests(unittest.TestCase):
    HEADER = r"static T: \[X; (\d+)\] = \["

    def test_declared_length_and_body_are_returned(self):
        declared, body = mirror.array_body("static T: [X; 3] = [\n a,\n];", self.HEADER, "T")
        self.assertEqual(declared, 3)
        self.assertEqual(body.strip(), "a,")

    def test_rustfmt_one_line_empty_array(self):
        self.assertEqual(mirror.array_body("static T: [X; 0] = [];", self.HEADER, "T"), (0, ""))

    def test_a_missing_header_or_end_is_refused_not_guessed(self):
        with self.assertRaisesRegex(mirror.ParseError, "T: array header not found"):
            mirror.array_body("nothing here", self.HEADER, "T")
        with self.assertRaisesRegex(mirror.ParseError, "T: array end not found"):
            mirror.array_body("static T: [X; 1] = [\n a,\n", self.HEADER, "T")


class CountAndUniquenessTests(unittest.TestCase):
    def test_check_count_requires_all_three_to_agree(self):
        mirror.check_count("T", 2, 2, 2)
        for counts in ((3, 2, 2), (2, 3, 2), (2, 2, 1)):
            with self.subTest(counts=counts), self.assertRaisesRegex(mirror.ParseError, "would go unchecked"):
                mirror.check_count("T", *counts)

    def test_a_repeated_key_is_refused(self):
        mirror.require_unique("T", [1, 2, 3])
        with self.assertRaisesRegex(mirror.ParseError, r"T: 2 is declared twice"):
            mirror.require_unique("T", [1, 2, 2])


class TableParserTests(unittest.TestCase):
    def test_overlay_entries_keep_group_name_and_type_text(self):
        self.assertEqual(mirror.overlay_entries(OVERLAY), [
            ("/Game/A.A_C", "Health", "FieldType::Float"),
            ("/Game/A.A_C", "Pos", "FieldType::Vector { scale: 100 }")])

    def test_overlay_entries_keep_source_order_with_escapes_and_unicode(self):
        src = '''
pub static OVERLAY_TABLE: [OverlayEntry; 3] = [
    OverlayEntry {
        group_path: "/Game/Café.A_C",
        field_name: "First\\"Quote",
        field_type: FieldType::Float,
    },
    OverlayEntry {
        group_path: "/Game/A.A_C",
        field_name: "Zweite\\\\Pfad",
        field_type: FieldType::Bool,
    },
    OverlayEntry {
        group_path: "/Game/A.A_C",
        field_name: "Third",
        field_type: FieldType::Vector { scale: 1 },
    },
];
'''
        self.assertEqual(mirror.overlay_entries(src), [
            ("/Game/Café.A_C", 'First"Quote', "FieldType::Float"),
            ("/Game/A.A_C", "Zweite\\Pfad", "FieldType::Bool"),
            ("/Game/A.A_C", "Third", "FieldType::Vector { scale: 1 }")])

    def test_an_unterminated_string_is_refused_by_the_literal_count(self):
        broken = OVERLAY.replace('"Health"', '"Health')
        with self.assertRaisesRegex(mirror.ParseError, "OVERLAY_TABLE"):
            mirror.overlay_entries(broken)

    def test_overlay_entry_with_an_unparseable_type_is_refused(self):
        broken = OVERLAY.replace("FieldType::Float", "float_type()")
        with self.assertRaisesRegex(mirror.ParseError, "OVERLAY_TABLE: the source declares 2"):
            mirror.overlay_entries(broken)

    def test_overlay_length_disagreeing_with_the_literals_is_refused(self):
        with self.assertRaisesRegex(mirror.ParseError, "declares 3 entries"):
            mirror.overlay_entries(OVERLAY.replace("; 2]", "; 3]"))

    def test_duplicate_overlay_key_is_refused(self):
        dup = OVERLAY.replace('"Pos"', '"Health"')
        with self.assertRaisesRegex(mirror.ParseError, "declared twice"):
            mirror.overlay_entries(dup)

    def test_handle_entries_accept_multiline_and_single_line_forms(self):
        self.assertEqual(mirror.handle_entries(HANDLES), [
            ("/Game/A.A_C", 7, "Health"), ("/Game/B.B_C", 7, "Armor")])

    def test_binary_search_keys_must_be_strictly_ordered_u32_values(self):
        for decl, body, parser in (
            ("pub static CHECKSUM_TYPES: [(u32, FieldType); 2]", "({}, FieldType::Int32)",
             mirror.checksum_entries),
            ("static SCOPED_TYPES: [(&str, &str, u32, FieldType); 2]",
             '("X", "A", {}, FieldType::Bool)', mirror.scoped_entries)):
            for numbers in ((2, 1), (1, 1 << 32)):
                src = decl + " = [\n" + "".join(body.format(n) + ",\n" for n in numbers) + "];\n"
                with self.subTest(array=decl, numbers=numbers), self.assertRaises(mirror.ParseError):
                    parser(src)
        with self.assertRaises(mirror.ParseError):
            mirror.handle_entries(HANDLES.replace("handle: 7", f"handle: {1 << 32}"))

    def test_unparsed_array_items_are_not_hidden_by_matching_length_counts(self):
        for parser, source in ((mirror.overlay_entries, OVERLAY), (mirror.handle_entries, HANDLES)):
            with self.subTest(parser=parser), self.assertRaises(mirror.ParseError):
                parser(source.replace("\n];", "\n    unexpected!(),\n];"))

    def test_comments_cannot_supply_entries_and_double_slashes_inside_strings_survive(self):
        header = "pub static CHECKSUM_TYPES: [(u32, FieldType); 1] = [\n"
        with self.assertRaises(mirror.ParseError):
            mirror.checksum_entries(header + "// (1, FieldType::Bool),\n];")
        self.assertEqual(mirror.checksum_entries(
            header + "// (1, FieldType::Bool),\n (2, FieldType::Bool),\n];"), [(2, "FieldType::Bool")])
        source = HANDLES.replace("Health", "Scope//Key").replace("handle: 7", "handle: 00000000007")
        self.assertEqual(mirror.handle_entries(source)[0], ("/Game/A.A_C", 7, "Scope//Key"))

    def test_the_same_handle_in_one_group_twice_is_refused(self):
        dup = HANDLES.replace('"/Game/B.B_C"', '"/Game/A.A_C"')
        with self.assertRaisesRegex(mirror.ParseError, "OVERLAY_HANDLE_TABLE"):
            mirror.handle_entries(dup)

    def test_scoped_entries(self):
        src = '''
static SCOPED_TYPES: [(&str, &str, u32, FieldType); 2] = [
    ("Health", "/Game/A.A_C", 123, FieldType::Float),
    ("Pos", "/Game/A.A_C", 456, FieldType::Vector { scale: 1 }),
];
'''
        self.assertEqual(mirror.scoped_entries(src), [
            ("Health", "/Game/A.A_C", 123, "FieldType::Float"),
            ("Pos", "/Game/A.A_C", 456, "FieldType::Vector { scale: 1 }")])
        with self.assertRaisesRegex(mirror.ParseError, "SCOPED_TYPES"):
            mirror.scoped_entries(src.replace("123", "456").replace('"Health"', '"Pos"'))

    def test_checksum_entries(self):
        src = '''
pub static CHECKSUM_TYPES: [(u32, FieldType); 2] = [
    (1, FieldType::Float),
    (2, FieldType::Bool),
];
'''
        self.assertEqual(mirror.checksum_entries(src), [(1, "FieldType::Float"), (2, "FieldType::Bool")])
        with self.assertRaisesRegex(mirror.ParseError, "CHECKSUM_TYPES"):
            mirror.checksum_entries(src.replace("(2,", "(1,"))
        with self.assertRaisesRegex(mirror.ParseError, "CHECKSUM_TYPES"):
            mirror.checksum_entries(src.replace("; 2]", "; 3]"))


ALIASES = '''
const GROUP_ALIASES: &[(&str, &str)] = &[
    (
        "/Game/Dev/Eor\\
/State.State_C",
        "/Game/Bomb/State.State_C",
    ),
    ("/Game/Other.Other_C", "/Game/Bomb/State.State_C"),
];
'''


class ResolutionConstantTests(unittest.TestCase):
    def test_comment_cannot_replace_a_live_declaration(self):
        scoped = 'pub(crate) static SCOPED_TYPES: [(&str, &str, u32, FieldType); 0] = [];\n'
        checksum = 'pub static CHECKSUM_TYPES: [(u32, FieldType); 0] = [];\n'
        refs = 'const ENGINE_OBJECT_REFS: [&str; 1] = ["Owner"];\n'
        for parser, src in ((mirror.overlay_entries, OVERLAY), (mirror.handle_entries, HANDLES),
                            (mirror.scoped_entries, scoped), (mirror.checksum_entries, checksum),
                            (mirror.group_aliases, ALIASES), (mirror.engine_object_refs, refs)):
            with self.subTest(table=parser.__name__):
                with self.assertRaises(mirror.ParseError):
                    parser(" // " + src.lstrip())
                self.assertEqual(parser(" // " + src.lstrip() + src), parser(src))
                with self.assertRaises(mirror.ParseError):
                    parser(src + src)

    def test_declaration_lengths_are_ascii_and_report_parse_errors(self):
        for length in ("\u0662", "8" * 5000):
            with self.subTest(length=length[:8]), self.assertRaises(mirror.ParseError):
                mirror.overlay_entries(OVERLAY.replace("; 2]", f"; {length}]"))
        self.assertEqual(mirror.overlay_entries(OVERLAY.replace("; 2]", "; " + "0" * 5000 + "2]")),
                         mirror.overlay_entries(OVERLAY))

    def test_only_entries_take_a_trailing_comma(self):
        with self.assertRaises(mirror.ParseError):
            mirror.checksum_entries("pub static CHECKSUM_TYPES: [(u32, FieldType); 0] = [\n,\n];")

    def test_literal_text_in_a_name_does_not_count_as_an_extra_entry(self):
        for parser, source, name in ((mirror.overlay_entries, OVERLAY, "OverlayEntry {"),
                                     (mirror.handle_entries, HANDLES, "OverlayHandleEntry {")):
            with self.subTest(table=parser.__name__):
                self.assertIn(name, parser(source.replace("Health", name))[0])

    def test_group_aliases_join_continued_paths(self):
        self.assertEqual(mirror.group_aliases(ALIASES), [
            ("/Game/Dev/Eor/State.State_C", "/Game/Bomb/State.State_C"),
            ("/Game/Other.Other_C", "/Game/Bomb/State.State_C")])

    def test_group_aliases_without_an_array_end_is_refused(self):
        # find() == -1 used to slice off one character and parse to end of file.
        with self.assertRaisesRegex(mirror.ParseError, "GROUP_ALIASES: array end not found"):
            mirror.group_aliases(ALIASES.replace("\n];", ""))

    def test_group_aliases_missing_empty_or_repeated_are_refused(self):
        with self.assertRaisesRegex(mirror.ParseError, "GROUP_ALIASES: not found"):
            mirror.group_aliases("fn main() {}")
        with self.assertRaisesRegex(mirror.ParseError, "GROUP_ALIASES"):
            mirror.group_aliases("const GROUP_ALIASES: &[(&str, &str)] = &[\n];")
        with self.assertRaisesRegex(mirror.ParseError, "declared twice"):
            mirror.group_aliases(ALIASES.replace("/Game/Other.Other_C", "/Game/Dev/Eor/State.State_C"))

    def test_constant_parsers_reject_stray_tokens_and_duplicate_references(self):
        with self.assertRaises(mirror.ParseError):
            mirror.group_aliases(ALIASES.replace("\n];", "\n    NEW_ALIAS,\n];"))
        for body in ('"Owner", "Owner"', '"Owner", NEW, "Instigator"'):
            with self.subTest(body=body), self.assertRaises(mirror.ParseError):
                mirror.engine_object_refs(f"const ENGINE_OBJECT_REFS: [&str; 2] = [{body}];")

    def test_engine_object_refs(self):
        src = 'const ENGINE_OBJECT_REFS: [&str; 2] = ["Owner", "Instigator"];'
        self.assertEqual(mirror.engine_object_refs(src), ["Owner", "Instigator"])
        with self.assertRaisesRegex(mirror.ParseError, "ENGINE_OBJECT_REFS"):
            mirror.engine_object_refs(src.replace("; 2]", "; 3]"))
        with self.assertRaisesRegex(mirror.ParseError, "ENGINE_OBJECT_REFS: not found"):
            mirror.engine_object_refs("")

    def test_fname_index_is_an_ascii_decimal_only(self):
        for name, expected in (("12", True), ("0", True), ("", False), (None, False),
                               ("1a", False), ("-1", False), ("1.0", False), ("\u0661\u0662", False)):
            with self.subTest(name=name):
                self.assertIs(mirror.is_fname_index(name), expected)


class RepositorySourceTests(unittest.TestCase):
    """The real tables parse whole: the tests above cannot see a rustfmt shape
    the pattern does not match, this can."""

    def read(self, name):
        return (REPO / "crates" / "vrf-decode" / "src" / name).read_text(encoding="utf-8")

    def test_both_mirrors_match_the_published_rust_resolver_cases(self):
        fixture = REPO / "tools/fixtures/overlay_resolution.json"
        rows = json.loads(fixture.read_text(encoding="utf-8"))["cases"]
        checksums = Resolver.from_repo()
        survival = Overlay(load_catalog(Sources.from_repo()))
        self.assertEqual(len(rows), 29)
        seen = set()
        for row in rows:
            group, name, handle, checksum = (row[key] for key in ("group", "name", "handle", "checksum"))
            key = group, name, handle, checksum
            with self.subTest(key=key):
                self.assertNotIn(key, seen)
                seen.add(key)
                expected = row["expected_type"]
                self.assertEqual(checksums.resolve(*key), (expected, row["expected_step"]))
                hit = survival.resolve(group, name, checksum, handle)
                self.assertEqual(canonical_type(hit.ftype) if hit is not None else None, expected)

    def test_every_table_parses_whole_and_is_not_empty(self):
        table, overlay = self.read("table.rs"), self.read("overlay.rs")
        self.assertGreater(len(mirror.overlay_entries(table)), 100)
        self.assertGreater(len(mirror.handle_entries(table)), 10)
        self.assertGreater(len(mirror.checksum_entries(self.read("checksum_table.rs"))), 10)
        self.assertGreater(len(mirror.scoped_entries(self.read("scoped_types.rs"))), 10)
        self.assertGreater(len(mirror.group_aliases(overlay)), 0)
        self.assertIn("Owner", mirror.engine_object_refs(overlay))


def resolver(**tables):
    keys = dict(entries={}, handles={}, scoped={}, checksums={}, aliases={}, engine_refs=())
    keys.update(tables)
    return mirror.Resolver(**keys)


class ResolverTests(unittest.TestCase):
    G, ALIAS = "/Game/G.G_C", "/Game/Canon.Canon_C"

    def test_name_then_b_prefix_then_handle(self):
        r = resolver(entries={(self.G, "Health"): "H", (self.G, "bAlive"): "B", (self.G, "Armor"): "A"},
                     handles={(self.G, 5): "Armor"})
        self.assertEqual(r.resolve(self.G, "Health", None, None), ("H", "name"))
        self.assertEqual(r.resolve(self.G, "Alive", None, None), ("B", "b-prefix"))
        self.assertEqual(r.resolve(self.G, None, 5, None), ("A", "handle"))
        self.assertEqual(r.resolve(self.G, "7", 5, None), ("A", "handle"))  # a bare index names nothing
        self.assertEqual(r.resolve(self.G, "Unknown", None, None), (None, None))

    def test_a_handle_the_wire_names_otherwise_is_refused(self):
        r = resolver(entries={(self.G, "Armor"): "A"}, handles={(self.G, 5): "Armor"})
        self.assertEqual(r.resolve(self.G, "Shield", 5, None), (None, None))

    def test_a_handle_without_a_table_entry_does_not_resolve(self):
        r = resolver(entries={}, handles={(self.G, 5): "Armor"})
        self.assertEqual(r.resolve(self.G, None, 5, None), (None, None))
        self.assertEqual(r.resolve(self.G, None, 9, None), (None, None))

    def test_alias_group_is_tried_after_the_group_itself(self):
        r = resolver(entries={(self.ALIAS, "Health"): "C"}, aliases={self.G: self.ALIAS})
        self.assertEqual(r.resolve(self.G, "Health", None, None), ("C", "alias name"))
        own = resolver(entries={(self.G, "Health"): "own", (self.ALIAS, "Health"): "C"},
                       aliases={self.G: self.ALIAS})
        self.assertEqual(own.resolve(self.G, "Health", None, None), ("own", "name"))

    def test_scoped_then_engine_reference_then_checksum_table(self):
        r = resolver(scoped={("Mystery", self.G, 11): "S"}, engine_refs=("Owner",),
                     checksums={11: "C", 12: "C12"})
        self.assertEqual(r.resolve(self.G, "Mystery", None, 11), ("S", "scoped"))
        self.assertEqual(r.resolve(self.G, "Owner", None, 11), (mirror.Resolver.engine_value, "engine reference"))
        self.assertEqual(r.resolve(self.G, "Other", None, 12), ("C12", "checksum table"))
        self.assertEqual(r.resolve(self.G, "Other", None, 99), (None, None))
        self.assertEqual(r.resolve(self.G, "Other", None, None), (None, None))

    def test_a_declaration_without_a_name_resolves_only_through_a_handle(self):
        r = resolver(checksums={11: "C"}, scoped={("X", self.G, 11): "S"})
        self.assertEqual(r.resolve(self.G, None, None, 11), (None, None))

    def test_value_none_is_never_a_resolution(self):
        r = resolver(entries={(self.G, "Health"): None})
        self.assertEqual(r.resolve(self.G, "Health", None, None), (None, None))


if __name__ == "__main__":
    unittest.main()
