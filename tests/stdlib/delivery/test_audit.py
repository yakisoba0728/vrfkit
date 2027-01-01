"""Adversarial controls for the source-only checks. Never log matched bytes."""

from __future__ import annotations

import argparse
import hashlib
import io
import json
import subprocess
import tempfile
import unittest
from contextlib import redirect_stderr
from pathlib import Path
from unittest.mock import Mock, patch

from dev.ci import bindings
from vrfkit_tools.ops import _audit_sources, audit, smoke

FORBID = "#![forbid(unsafe_code)]\n"
FFI_LINTS = "#![deny(unsafe_op_in_unsafe_fn)]\n#![deny(clippy::undocumented_unsafe_blocks)]\n"
BOUNDARY = FFI_LINTS + "".join(
    f'#[unsafe(no_mangle)]\npub unsafe extern "C" fn {name}() {{}}\n' for name in sorted(audit.SYMBOLS)
)
C_HEADER = """
#define VRFKIT_ABI_VERSION 1u
#define VRFKIT_STATUS_OK 0u
#define VRFKIT_STATUS_NULL_POINTER 1u
#define VRFKIT_STATUS_INVALID_UTF8 2u
#define VRFKIT_STATUS_INVALID_RATE 3u
#define VRFKIT_STATUS_IO 4u
#define VRFKIT_STATUS_REPLAY 5u
#define VRFKIT_STATUS_SERIALIZATION 6u
#define VRFKIT_STATUS_INTERNAL_PANIC 7u
typedef uint32_t VrfkitStatus;
typedef struct { uint8_t *ptr; size_t len; } VrfkitBuffer;
extern "C" {
uint32_t vrfkit_abi_version(void);
const char *vrfkit_status_message(VrfkitStatus);
VrfkitStatus vrfkit_version(VrfkitBuffer *);
VrfkitStatus vrfkit_inspect_path(const char *p, bool redact, VrfkitBuffer *b);
VrfkitStatus vrfkit_validate_path(const char *, VrfkitBuffer *);
VrfkitStatus vrfkit_gameplay_path(const char *, VrfkitBuffer *);
VrfkitStatus vrfkit_vrfview_path(const char *, uint16_t, bool, VrfkitBuffer *);
void vrfkit_buffer_free(VrfkitBuffer);
}
#include "vrfkit_bytes.h"
"""
C_BYTES = """
#include "vrfkit.h"
#define VRFKIT_MAX_INPUT_BYTES (256u * 1024u * 1024u)
extern "C" {
VrfkitStatus vrfkit_inspect_bytes(const uint8_t *p, size_t len, bool redact, VrfkitBuffer *b);
VrfkitStatus vrfkit_validate_bytes(const uint8_t *, size_t, VrfkitBuffer *);
VrfkitStatus vrfkit_gameplay_bytes(const uint8_t *, size_t, VrfkitBuffer *);
VrfkitStatus vrfkit_vrfview_bytes(const uint8_t *, size_t, uint16_t, bool, VrfkitBuffer *);
}
"""


class Privacy(unittest.TestCase):
    def test_sensitive_data_and_path_are_never_in_findings(self):
        sample = "-".join("f" * length for length in (8, 4, 4, 4, 12))
        cases = [
            ("/" + "home/" + "account/work", "private-path"),
            ("C:" + "\\Users\\" + "account\\value", "private-path"),
            ("x/" + "private-replays" + "/one", "private-path"),
            ("golden" + "_baseline", "baseline"),
            ("golden " + "baseline" + ".json", "baseline"),
            ("baselines" + "/summary", "baseline"),
            ("baseline" + ".csv", "baseline"),
            ("private" + "_index.json", "baseline"),
            ("corpus" + "_baseline.sqlite", "baseline"),
            ("perf" + "_benchmark_29.json", "baseline"),
            ("sensitive." + "vrf", "replay"),
            (sample, "uuid"), ("e" * 32, "uuid"),
            ("aB3_" * 19, "puuid"),
            ("puuid" + '="opaque"', "identity"),
            ("RiotID" + ': "fixture"', "identity"),
            ("display" + "#" + "X123", "riot-tag"),
            ("address" + "@" + "example.invalid", "email"),
            ("ghp" + "_" + "z" * 23, "credential"),
            ("Licensed " + "under MIT", "license-header"),
            ("0x12, " * 35, "binary-dump"),
        ]
        for value, expected in cases:
            with self.subTest(expected=expected):
                issues = audit.scan_file("demo.md", ("line one\n" + value).encode(), index=3)
                self.assertIn(audit.Finding(3, expected, 2), issues)
                self.assertNotIn(value, repr(issues))
        self.assertIn(audit.Finding(1, "sensitive-path"), audit.scan_file("src/" + sample + ".rs", b"ok"))

    def test_artifacts_binary_and_untracked_output(self):
        for name in ("archive." + "vrf", "reports/capture.parquet", "x/manifest.json", "target/output",
                     "build/client.dll", "sensitive.sqlite", "x/private.pem", "src/.env"):
            self.assertIn("artifact", {issue.rule for issue in audit.scan_file(name, b"")})
        for data in (b"MZbody", b"\x7fELF", b"bad\x00byte", b"\xff", b"PK\x03\x04"):
            self.assertEqual(audit.scan_file("src/source.rs", data), [audit.Finding(1, "binary")])

    def test_per_file_public_fixture_exceptions_are_counted(self):
        name = "vrfkit_tools/ops/smoke.py"
        data = (audit.ROOT / name).read_bytes()
        self.assertEqual(audit.scan_file(name, data), [])
        literal = smoke.FIXTURES["12.10"].filename.encode()
        for path, body in (("notes.md", literal), (name, data + b"\n" + literal)):
            self.assertEqual({i.rule for i in audit.scan_file(path, body)}, {"replay", "uuid"})
        for filename in ("AGENTS.md", "vendor/oozextract/src/decoder/huffman.rs"):
            data = (audit.ROOT / filename).read_bytes()
            self.assertEqual(audit.scan_file(filename, data), [])
        self.assertFalse(audit.scan_file("README.md", b"vrfkit inspect -- match.vrf\n" + b"1" * 64))
        with patch.object(smoke, "PUBLIC_REPLAYS", "https://example.invalid/"), self.assertRaises(ValueError):
            audit.scan_file(name, literal)

    def test_schema_property_exceptions_bind_the_name_and_guid(self):
        schema = "Field_3_" + "a" * 32
        key = hashlib.sha256(schema.encode()).hexdigest()
        with patch.object(_audit_sources, "_PROPERTIES", {key}):
            self.assertFalse(audit.scan_file("src.rs", schema.encode()))
            for bad in (schema[8:], schema.replace("3", "4"), schema[:-1] + "b", "More" + schema):
                self.assertEqual(audit.scan_file("src.rs", bad.encode()), [audit.Finding(1, "uuid", 1)])

    def test_ability_window_properties_are_bound_to_reviewed_declaration_paths(self):
        paths = ("crates/vrf-game/src/abilities/window/declaration.rs",
                 "crates/vrf-game/src/utility/abilities/window/declaration.rs")
        source, = (audit.ROOT / name for name in paths if (audit.ROOT / name).is_file())
        data = source.read_bytes()
        for path in paths:
            self.assertEqual(audit.scan_file(path, data), [])
            self.assertEqual([item.rule for item in audit.scan_file(path, data * 2)], ["uuid", "uuid"])
        self.assertEqual([item.rule for item in audit.scan_file("other.rs", data)], ["uuid", "uuid"])

    def test_ipc_exceptions_require_the_exact_schema_at_its_own_path(self):
        folder = "crates/vrf-export/src/ipc/"
        for stem, fragments in (("actors", 2), ("fields", 1), ("checkpoint_actors", 1),
                                ("checkpoint_fields", 1)):
            name = folder + stem + ".b64"
            data = (audit.ROOT / name).read_bytes()
            with self.subTest(schema=stem):
                self.assertEqual(audit.scan_file(name, data), [])
                other = folder + ("fields" if stem == "actors" else "actors") + ".b64"
                expected = ["binary-dump"] + ["puuid"] * fragments
                self.assertCountEqual([i.rule for i in audit.scan_file(other, data)], expected)
                changed = (b"B" if data.startswith(b"A") else b"A") + data[1:]
                self.assertIn(audit.Finding(1, "binary-dump", 1), audit.scan_file(name, changed))
                self.assertIn(audit.Finding(1, "binary-dump", 2), audit.scan_file(name, data * 2))
                self.assertIn(audit.Finding(1, "puuid", 2), audit.scan_file(name, data + b"aB3_" * 19))

    def test_rust_literal_exceptions_bind_source_context_and_occurrence(self):
        for name, rule, count in (
            ("crates/vrf-data/tests/contract/catalog.rs", "uuid", 1),
            ("crates/vrf-data/tests/contract/declarations.rs", "uuid", 1),
            ("crates/vrf-net/src/transform/tables.rs", "uuid", 48),
            ("crates/vrfkit/tests/contract/reports.rs", "replay", 3),
        ):
            with self.subTest(source=name):
                data = (audit.ROOT / name).read_bytes()
                self.assertEqual(audit.scan_file(name, data), [])
                self.assertEqual([i.rule for i in audit.scan_file("other.rs", data)], [rule] * count)
                _, offset, value = next(_audit_sources._hits(data.decode()))
                line = data[:offset].count(b"\n") + 1
                literal = value.encode()
                replacement = b"f" if literal[:1] != b"f" else b"e"
                changed = data.replace(literal, replacement + literal[1:], 1)
                self.assertIn(audit.Finding(1, rule, line), audit.scan_file(name, changed))
                self.assertEqual(audit.scan_file(name, literal), [audit.Finding(1, rule, 1)])
                self.assertEqual(audit.scan_file(name, literal + b"\n" + data), [audit.Finding(1, rule, 1)])
                extra = literal + b"\n/" + b"home/account/work\n" + b"aB3_" * 19
                last = data.count(b"\n") + 1
                self.assertEqual(audit.scan_file(name, data + extra), [
                    audit.Finding(1, rule, last), audit.Finding(1, "private-path", last + 1),
                    audit.Finding(1, "puuid", last + 2)])

    def test_real_index_including_deleted_file_and_non_ascii_column(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)

            def git(*args):
                subprocess.run(["git", *args], check=True, cwd=root, capture_output=True)

            git("init", "-q")
            with self.assertRaises(ValueError):
                audit.audit_sources(root)
            (root / "guide").write_bytes(b"demo")
            git("add", "guide")
            with self.assertRaises(ValueError):
                audit.audit_sources(root, ascii_only=True)
            source = root / "lib.rs"
            source.write_bytes(b"// data\nx\xc3\xa9\n")
            git("add", "lib.rs")
            self.assertEqual(audit.audit_sources(root, ascii_only=True), [
                audit.Finding(2, "non-ascii", 2, 2), audit.Finding(2, "non-ascii", 2, 3)])
            (root / "ignored.parquet").touch()
            self.assertEqual(audit.audit_sources(root), [])
            source.unlink()
            with self.assertRaises(ValueError):
                audit.audit_sources(root)

    def test_privacy_failure_is_safe_for_logs(self):
        parser = argparse.ArgumentParser()
        audit.register(parser.add_subparsers())
        args = parser.parse_args(["audit", "privacy"])
        with patch.object(audit, "audit_sources", side_effect=OSError("sensitive value")), \
                redirect_stderr(io.StringIO()) as errors:
            self.assertEqual(args.func(args), 1)
        self.assertNotIn("sensitive value", errors.getvalue())

    def test_shim_check_and_write_are_delegated(self):
        parser = argparse.ArgumentParser()
        audit.register(parser.add_subparsers())
        module = Mock()
        module.sync_shims.return_value = True
        for flag, write in (("--check", False), ("--write", True)):
            with patch.object(audit, "import_module", return_value=module) as load:
                args = parser.parse_args(["audit", "shims", flag])
                self.assertEqual(args.func(args), 0)
                load.assert_called_once_with("vrfkit_tools.cli.bridge")
                module.sync_shims.assert_called_with(write=write)
        module.sync_shims.return_value = False
        with patch.object(audit, "import_module", return_value=module), redirect_stderr(io.StringIO()) as errors:
            self.assertEqual(args.func(args), 1)
        self.assertIn("Package changed during adapter generation.", errors.getvalue())
        with redirect_stderr(io.StringIO()), self.assertRaises(SystemExit) as conflict:
            parser.parse_args(["audit", "shims", "--check", "--write"])
        self.assertEqual(conflict.exception.code, 2)

    def test_bridge_can_register_before_audit_without_duplicate_routes(self):
        parser = argparse.ArgumentParser()
        routes = parser.add_subparsers()
        children = routes.add_parser("audit").add_subparsers(required=True)
        shims = children.add_parser("shims")
        shims.add_argument("--check", action="store_true")
        handler = Mock()
        shims.set_defaults(func=handler)
        audit.register(routes)
        self.assertIs(parser.parse_args(["audit", "shims", "--check"]).func, handler)
        args = parser.parse_args(["audit", "privacy"])
        self.assertIs(args.func, audit._dispatch)
        self.assertEqual(args.audit_command, "privacy")


class RustBoundary(unittest.TestCase):
    def test_rust_source_guard_ignores_comments_strings_and_nested_scopes(self):
        normal = "crates/vrfkit/src/lib.rs"
        audit.check_rust_source(normal, "//! first\n" + FORBID + 'const LABEL: &str = r#"unsafe { }"#;')
        audit.check_rust_source("src/internal.rs", "pub fn safe() {}", target=False)
        for invalid in (
            "", "// " + FORBID, "/* outer /* inner */ " + FORBID + " */",
            'const NOTE: &str = r##"' + FORBID + '"##;',
            "mod inner { " + FORBID + " }", FORBID + "unsafe { work() }",
            FORBID + "#[allow(unsafe_code)] fn test() {}", FORBID + "unsafe impl Send for X {}",
        ):
            with self.subTest(source=invalid), self.assertRaises(ValueError):
                audit.check_rust_source(normal, invalid)
        for name in ("build.rs", "examples/demo.rs", "tests/contract.rs", "src/main.rs"):
            with self.assertRaises(ValueError):
                audit.check_rust_source(name, "fn main() {}")
        with self.assertRaises(ValueError):
            audit.check_rust_source("crates/vrfkit-ffi/src/safe.rs", "fn safe() {}", target=False)

    def test_only_exact_ffi_boundary_may_be_unsafe(self):
        self.assertEqual(len(audit.SYMBOLS), 12)
        audit.check_rust_source(audit.FFI, BOUNDARY)
        for bad in (BOUNDARY.replace(FFI_LINTS, ""), BOUNDARY.replace("deny", "warn", 1),
                    BOUNDARY.replace("vrfkit_version", "vrfkit_abi_version"),
                    BOUNDARY.replace("#[unsafe(no_mangle)]", "", 1),
                    BOUNDARY + '#[unsafe(no_mangle)] pub extern "C" fn more() {}',
                    BOUNDARY + '#[unsafe(export_name = "bad")] fn extra() {}'):
            with self.assertRaises(ValueError):
                audit.check_rust_source(audit.FFI, bad)
        with self.assertRaises(ValueError):
            audit.check_rust_source("crates/vrfkit-ffi/tests/contract.rs", BOUNDARY)

    def test_c_abi_declarations_and_export_tools(self):
        audit.check_header(C_HEADER, C_BYTES)
        for old, new in (("uint16_t", "uint32_t"), ("uint8_t *ptr", "const char *ptr"),
                         ("1u", "2u"), ("INVALID_RATE 3u", "INVALID_RATE 4u"),
                         ("VrfkitBuffer);", "VrfkitBuffer *);"),
                         ("vrfkit_version", "vrfkit_renamed"), ("vrfkit_bytes.h", "missing.h")):
            with self.subTest(name=old), self.assertRaises(ValueError):
                audit.check_header(C_HEADER.replace(old, new), C_BYTES)
        for old, new in (("const uint8_t", "uint8_t"), ("size_t", "uint32_t"),
                         ("uint16_t, bool", "bool, uint16_t"), ("256u", "128u"),
                         ("vrfkit.h", "missing.h"), ('extern "C"', ""),
                         ("vrfkit_inspect_bytes", "vrfkit_validate_bytes")):
            with self.subTest(name=old), self.assertRaises(ValueError):
                audit.check_header(C_HEADER, C_BYTES.replace(old, new))
        with self.assertRaises(ValueError):
            audit.check_header(C_HEADER + C_BYTES, "")
        for msvc in (True, False):
            lines = [f"{i} {i:X} 000000AF {name}" if msvc else f"{name} T 13bc 154"
                     for i, name in enumerate(sorted(audit.SYMBOLS))]
            self.assertCountEqual(bindings.exports("\n".join(lines), msvc=msvc), audit.SYMBOLS)
        self.assertEqual(bindings.native_libs("note: native-static-libs: -lc -lm -lc\n"), ["-lc", "-lm", "-lc"])
        self.assertEqual(bindings.native_libs("\x1b[1mnote: native-static-libs: one.lib two.lib\x1b[0m\r\n"),
                         ["one.lib", "two.lib"])
        with self.assertRaises(ValueError):
            bindings.native_libs("empty build")

    def test_graph_enforces_path_ownership_and_no_writer_bindings(self):
        def edge(owner, dependency, **kwargs):
            dep = {"name": dependency, "path": "relative", "kind": None,
                   "uses_default_features": False, "features": [], **kwargs}
            audit.check_edges({"name": owner, "dependencies": [dep]})

        edge("vrfkit", "vrf-game")
        edge("vrfkit-ffi", "vrfkit", features=["vrfview-gzip"])
        edge("vrfkit-node", "vrfkit", features=["vrfview-gzip"])
        edge("vrf-decode", "vrf-testkit", kind="dev")
        edge("vrf-synth-suite", "vrf-base")
        for source, target in (("vrf-base", "vrf-game"), ("vrf-net", "vrf-decode"),
                               ("vrfkit-py", "vrf-export"), ("vrfkit-node", "vrf-export"),
                               ("vrf-testkit", "vrf-base"),
                               ("vrfkit-ffi", "cxx"), ("vrf-decode", "vrf-testkit")):
            with self.assertRaises(ValueError):
                edge(source, target)
        with self.assertRaises(ValueError):
            edge("vrfkit-wasm", "vrfkit", features=["export"])
        with self.assertRaises(ValueError):
            edge("vrfkit", "vrf-base", path=None)

    def test_lock_metadata_and_license_must_agree(self):
        with tempfile.TemporaryDirectory() as temp:
            folder = Path(temp)
            lock = folder / "Cargo.lock"
            lock.write_bytes(b'[[package]]\nname="vrfkit"\nversion="1"\n')
            pkg = {"name": "vrfkit", "version": "1", "license": "Apache-2.0", "source": None}
            with patch.object(audit, "_metadata", return_value={"packages": [pkg]}):
                audit._verify_lock(folder)
                pkg["license"] = "other"
                with self.assertRaises(ValueError):
                    audit._verify_lock(folder)
                pkg.update(license="Apache-2.0", version="2")
                with self.assertRaises(ValueError):
                    audit._verify_lock(folder)

    def test_registry_source_pins_and_reviewed_vendor_resolution(self):
        import tomllib

        def packages(path):
            with (audit.ROOT / path).open("rb") as source:
                return audit._packages(tomllib.load(source)["package"])

        root, vendor = packages("Cargo.lock"), packages("dev/ci/oozextract.lock")
        self.assertLess(vendor, root)
        self.assertIn(("oozextract", "0.5.4", ""), vendor)
        sample = {"name": "serde", "version": "1.0.230", "checksum": "a" * 64,
                  "source": "registry+https://github.com/rust-lang/crates.io-index"}
        self.assertEqual(audit._packages([sample]), {("serde", "1.0.230", "a" * 64)})
        for change in ({"name": "vrfkit"}, {"version": "1.0.229"}, {"source": "local"}, {"checksum": "abc"}):
            with self.subTest(change=change), self.assertRaises(ValueError):
                audit._packages([{**sample, **change}])
        for invalid in ([], [sample, sample], [{"name": "foreign", "version": "1"}]):
            with self.assertRaises(ValueError):
                audit._packages(invalid)

    def test_native_notice_requires_the_actual_resolved_versions(self):
        tree = "vrfkit v1 (.)\noozextract v2 (.)\nflate2 v3 (*)\nparquet v4\nzstd v5\n"
        packages = {(name, version[1:], "") for name, version, *_ in map(str.split, tree.splitlines())}
        notice = "| flate2 | 3 |\n| parquet | 4 |\n| zstd | 5 |\n"
        with patch.object(audit, "_cargo", return_value=tree) as cargo:
            audit._check_native_notice(audit.ROOT, "platform", packages, notice)
            self.assertIn("--locked", cargo.call_args.args)
            self.assertIn("platform", cargo.call_args.args)
            for wrong in ("", notice.replace("4", "42"), notice.replace("zstd", "zstd-sys")):
                with self.assertRaises(ValueError):
                    audit._check_native_notice(audit.ROOT, "platform", packages, wrong)
            with self.assertRaises(ValueError):
                audit._check_native_notice(audit.ROOT, "platform", set(), notice)
            cargo.return_value = ""
            with self.assertRaises(ValueError):
                audit._check_native_notice(audit.ROOT, "platform", packages, notice)

    def test_original_immutable_inputs_and_lock_hashes(self):
        self.assertEqual(hashlib.sha256((audit.ROOT / "LICENSE").read_bytes()).hexdigest(), audit.APACHE)
        for prefix, expected in audit.ANCHORS.items():
            names = subprocess.check_output(["git", "ls-files", "-z", "--", prefix], cwd=audit.ROOT)
            files = sorted(names.rstrip(b"\0").split(b"\0"))
            if prefix.startswith("crates/"):
                self.assertEqual(len(files), 21)
            h = hashlib.sha256()
            for name in files:
                data = (audit.ROOT / name.decode()).read_bytes()
                h.update(name + b"\0" + hashlib.sha256(data).digest())
            self.assertEqual(h.hexdigest(), expected)
        command = Mock(return_value=json.dumps({"workspace_root": str(audit.ROOT)}))
        with patch.object(audit, "_cargo", command):
            audit._metadata(audit.ROOT, full=True)
        self.assertIn("--locked", command.call_args.args)
