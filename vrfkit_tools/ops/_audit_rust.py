"""Check the Rust unsafe boundary and the declarations of both C headers."""

from __future__ import annotations

import re
from collections import Counter
from pathlib import Path

FFI = "crates/vrfkit-ffi/src/lib.rs"
HEADERS = ("vrfkit.h", "vrfkit_bytes.h")
SYMBOLS = frozenset("vrfkit_" + name for name in (
    "abi_version", "status_message", "version", "inspect_path", "validate_path",
    "gameplay_path", "vrfview_path", "buffer_free",
    "inspect_bytes", "validate_bytes", "gameplay_bytes", "vrfview_bytes",
))
STATUSES = ("OK", "NULL_POINTER", "INVALID_UTF8", "INVALID_RATE", "IO", "REPLAY", "SERIALIZATION", "INTERNAL_PANIC")


# Remove comments, ordinary and raw strings before recognizing actual Rust
# attributes. Preserve the ABI string as a token, never a comment's contents.
_TOKEN = re.compile(
    r'//[^\n]*|/\*|\*/|(?:b|c)?r(?P<hash>#{0,255})".*?"(?P=hash)|'
    r"""(?:b|c)?"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])'""", re.DOTALL
)


def _code(text: str) -> str:
    pieces = []
    pos = 0
    while match := _TOKEN.search(text, pos):
        pieces.append(text[pos:match.start()])
        pos = match.end()
        if match[0] == "/*":
            depth = 1
            while depth:
                token = re.search(r"/\*|\*/", text[pos:])
                if token is None:
                    raise ValueError("unterminated Rust comment")
                depth += 1 if token[0] == "/*" else -1
                pos += token.end()
        pieces.append('"C"' if match[0] == '"C"' else " ")
    pieces.append(text[pos:])
    return "".join(pieces)


def check_rust_source(name: str, text: str, *, target: bool = True) -> None:
    code = _code(text)
    initial = re.match(r"(?:\s*#\s*!\s*\[[^\]]*\])*", code)
    attributes = re.sub(r"\s+", "", initial[0] if initial else "")
    if name == FFI:
        for lint in ("unsafe_op_in_unsafe_fn", "clippy::undocumented_unsafe_blocks"):
            if f"#![deny({lint})]" not in attributes:
                raise ValueError("missing FFI deny lint")
        export = r'pub\s+(?:unsafe\s+)?extern\s+"C"\s+fn\s+(\w+)'
        attribute = r"#\s*\[\s*unsafe\s*\(\s*no_mangle\s*\)\s*\]\s*(?:#\s*\[[^\]]*\]\s*)*"
        if (Counter(re.findall(export, code)) != Counter(SYMBOLS)
                or Counter(re.findall(attribute + export, code)) != Counter(SYMBOLS)
                or len(re.findall(r"\bno_mangle\b", code)) != len(SYMBOLS)
                or re.search(r"\b(?:export_name|link_section)\b", code)):
            raise ValueError("invalid FFI export boundary")
        return
    if (target or name.startswith("crates/vrfkit-ffi/src/")) and "#![forbid(unsafe_code)]" not in attributes:
        raise ValueError("missing crate-level unsafe prohibition")
    if re.search(r"\bunsafe\b|#\s*!?\s*\[\s*(?:allow|expect)\s*\([^)]*\bunsafe_code\b", code):
        raise ValueError("unsafe code outside the FFI boundary")


def check_headers(directory: Path) -> None:
    check_header(*((directory / name).read_text(encoding="ascii") for name in HEADERS))


def check_header(text: str, extension: str) -> None:
    header, buffers = (re.sub(r"/\*.*?\*/|//[^\n]*", " ", source, flags=re.DOTALL)
                       for source in (text, extension))
    for source, include, is_bytes in ((header, "vrfkit_bytes.h", False), (buffers, "vrfkit.h", True)):
        declared = re.findall(r"\b(vrfkit_\w+)\s*\(", source)
        expected = [name for name in SYMBOLS if name.endswith("_bytes") == is_bytes]
        if (Counter(declared) != Counter(expected) or 'extern "C"' not in source
                or not re.search(rf'(?m)^\s*#include\s+"{re.escape(include)}"\s*$', source)):
            raise ValueError("unexpected ABI header inventory")
    status_codes = re.findall(r"(?m)^[ \t]*#define\s+VRFKIT_STATUS_(\w+)\s+(\d+)[uU]?\s*$", header)
    if (sorted(status_codes) != sorted((status, str(i)) for i, status in enumerate(STATUSES))
            or not re.search(r"\btypedef\s+uint32_t\s+VrfkitStatus\s*;", header)
            or not re.search(r"(?m)^\s*#define\s+VRFKIT_ABI_VERSION\s+1[uU]?\s*$", header)
            or not re.search(r"(?m)^\s*#define\s+VRFKIT_MAX_INPUT_BYTES\s+"
                             r"\(256u\s*\*\s*1024u\s*\*\s*1024u\)\s*$", buffers)
            or not re.search(r"uint8_t\s*\*\s*ptr\s*;\s*size_t\s+len\s*;", header)):
        raise ValueError("unexpected ABI header")
    # Parameter names are local to the C client. Pin the argument types, their
    # order and the by-value buffer transfer independently of the export table.
    output, path = r"VrfkitBuffer\s*\*", r"const\s+char\s*\*"
    data = r"const\s+uint8_t\s*\*"
    status = "VrfkitStatus"
    signatures = {
        "abi_version": ("uint32_t", ["void"]),
        "status_message": (path, [status]),
        "version": (status, [output]),
        "inspect_path": (status, [path, "bool", output]),
        "validate_path": (status, [path, output]),
        "gameplay_path": (status, [path, output]),
        "vrfview_path": (status, [path, "uint16_t", "bool", output]),
        "inspect_bytes": (status, [data, "size_t", "bool", output]),
        "validate_bytes": (status, [data, "size_t", output]),
        "gameplay_bytes": (status, [data, "size_t", output]),
        "vrfview_bytes": (status, [data, "size_t", "uint16_t", "bool", output]),
        "buffer_free": ("void", ["VrfkitBuffer"]),
    }
    for name, (result, params) in signatures.items():
        args = r"\s*,\s*".join(t + r"(?:\s*\b[A-Za-z_]\w*)?" for t in params)
        source = buffers if name.endswith("_bytes") else header
        if not re.search(rf"\b{result}\s*\bvrfkit_{name}\s*\(\s*{args}\s*\)\s*;", source):
            raise ValueError("unexpected C prototype")
