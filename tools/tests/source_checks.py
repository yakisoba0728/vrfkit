"""Shared single-pass source scanners for the encoding and Parquet ownership tests.

All three checks share one parse and one walk of each source file. The process-local
cache holds only the small (flagged lines, checked count) results, never a source
or an AST.
"""
import ast
import re
from collections import deque
from functools import cache
from pathlib import Path

#: The subprocess functions that decode a child's output in text mode.
SUBPROCESS_CALLS = {f"subprocess.{name}" for name in ("run", "check_output", "Popen", "call", "check_call")}
SUBPROCESS_CALLS.add("summary_counters.managed_process")
TEXT_STREAMS = {"io.TextIOWrapper", "subprocess.getoutput", "subprocess.getstatusoutput", "os.popen"}
#: Fully qualified readers that hold a file open until the caller closes them.
READERS = {
    "pyarrow.parquet.read_table",
    "pyarrow.parquet.read_pandas",
    "pyarrow.parquet.ParquetDataset",
    "pyarrow.ipc.open_file",
    "pyarrow.ipc.open_stream",
    "pyarrow.parquet.read_schema",
    "pyarrow.parquet.read_metadata",
    "pyarrow.parquet.ParquetFile",
    "pyarrow.dataset.dataset",
    "pyarrow.OSFile",
    "pyarrow.memory_map",
}
#: A `with` item whose last name segment is one of these opens the file the
#: body then reads, so the body's readers are owned by that handle.
HANDLE_OPENERS = {
    "open", "fdopen", "OSFile", "memory_map", "ParquetFile", "open_file", "open_stream",
    "SpooledTemporaryFile", "NamedTemporaryFile", "TemporaryFile",
}
# Even a static alias has to spell the imported name somewhere in this file.
_SCAN_TOKEN = re.compile(r"\b(?:" + "|".join(sorted(
    HANDLE_OPENERS | {"read_text", "write_text", "subprocess", "TextIOWrapper", "popen"}
    | {name.rpartition(".")[2] for name in READERS | SUBPROCESS_CALLS}
)) + r")\b", re.ASCII)


def _mode(node: ast.Call, position: int) -> ast.expr | None:
    for keyword in node.keywords:
        if keyword.arg == "mode":
            return keyword.value
    return node.args[position] if len(node.args) > position else None


def _dotted(node: ast.expr) -> str | None:
    parts = []
    while isinstance(node, ast.Attribute):
        parts.append(node.attr)
        node = node.value
    if isinstance(node, ast.Name):
        parts.append(node.id)
        return ".".join(reversed(parts))
    return None


def _target(func: ast.expr, imports: dict[str, str]) -> str | None:
    name = _dotted(func)
    if not name:
        return None
    head, dot, rest = name.partition(".")
    return imports[head] + dot + rest if head in imports else name


def _is_text_io(node: ast.Call, modules: set[str], target: str | None) -> bool:
    func = node.func
    if isinstance(func, ast.Attribute) and func.attr in ("read_text", "write_text"):
        return True
    if target in ("gzip.open", "bz2.open", "lzma.open"):
        mode = _mode(node, 1)
        # For compressed files even "r" means binary. Only "rt" selects text.
        return mode is not None and not (isinstance(mode, ast.Constant)
                                         and isinstance(mode.value, str) and "t" not in mode.value)
    if target in ("open", "builtins.open", "io.open", "os.fdopen", "codecs.open", "pathlib.Path.open"):
        mode = _mode(node, 1)
    elif target in ("tempfile.SpooledTemporaryFile", "tempfile.NamedTemporaryFile", "tempfile.TemporaryFile"):
        mode = _mode(node, 1 if target == "tempfile.SpooledTemporaryFile" else 0)
        if mode is None:  # binary by default
            return False
    elif isinstance(func, ast.Attribute) and func.attr in ("open", "fdopen"):
        if func.attr == "open" and isinstance(func.value, ast.Name) and func.value.id in modules:
            return False
        mode = _mode(node, 1 if func.attr == "fdopen" else 0)
    else:
        return False
    return not (isinstance(mode, ast.Constant) and isinstance(mode.value, str) and "b" in mode.value)


def _unspecified(node: ast.expr) -> bool:
    return isinstance(node, ast.Constant) and node.value in (None, "locale")


def _expand_call(call, assignments, imports):
    """Follow simple aliases and functools.partial without executing the source.

    Leave reassigned names alone. Keep the original Call node so reader
    ownership and diagnostics still refer to the invocation in its scope.
    """
    func = call.func
    seen = set()
    while func not in seen:
        seen.add(func)
        if isinstance(func, ast.Name):
            alias = assignments.get(func.id)
            if alias is None or (alias.lineno, alias.col_offset) >= (func.lineno, func.col_offset):
                break
            func = alias
        elif (isinstance(func, ast.Call) and func.args
              and _target(func.func, imports) == "functools.partial"):
            call.args[:0] = func.args[1:]
            bound = {kw.arg for kw in call.keywords}
            call.keywords[:0] = [kw for kw in func.keywords if kw.arg not in bound]
            func = func.args[0]
        else:
            break
    if isinstance(func, (ast.Name, ast.Attribute)):
        call.func = func


def _references_handle(call: ast.Call, handles: set[str]) -> bool:
    # Only the file argument can establish ownership. A column list or
    # filter expression may refer to a different, open input.
    source = call.args[0] if call.args else next(
        (k.value for k in call.keywords if k.arg in ("source", "where")), None)
    return isinstance(source, ast.Name) and source.id in handles


def _eager_calls(node: ast.AST):
    """Only expressions evaluated within this scope inherit its open handles."""
    if isinstance(node, ast.Call):
        yield node
    if isinstance(node, ast.GeneratorExp):
        yield from _eager_calls(node.generators[0].iter)
        return
    if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef, ast.Lambda)):
        for child in getattr(node, "decorator_list", ()):
            yield from _eager_calls(child)
        for default in (*node.args.defaults, *node.args.kw_defaults):
            if default is not None:
                yield from _eager_calls(default)
        return
    for child in ast.iter_child_nodes(node):
        yield from _eager_calls(child)


def _options(node):
    """Explicit child options, including literal keyword unpacking."""
    for keyword in node.keywords:
        if keyword.arg:
            yield keyword.arg, keyword.value
        elif isinstance(keyword.value, ast.Dict):
            for key, value in zip(keyword.value.keys, keyword.value.values):
                if isinstance(key, ast.Constant) and isinstance(key.value, str):
                    yield key.value, value


def _uses_text(keywords: dict[str, ast.expr]) -> bool:
    """Text mode can be implicit in encoding/errors, or a non-literal flag."""
    return any(
        name in keywords
        and not (isinstance(keywords[name], ast.Constant) and not keywords[name].value)
        for name in ("encoding", "errors", "text", "universal_newlines"))


def _unowned(readers, contexts, imports):
    """Only the object being managed or a read from its handle is owned."""
    if not readers:
        return []
    owned = set()
    for context in contexts:
        handles = set()
        for item in context.items:
            call = item.context_expr
            if handles:
                owned.update(n for n in _eager_calls(call) if _references_handle(n, handles))
            if (isinstance(call, ast.Call) and len(call.args) == 1 and not call.keywords
                    and _target(call.func, imports) in ("closing", "contextlib.closing")):
                call = call.args[0]
            if not isinstance(call, ast.Call):
                continue
            target = _target(call.func, imports) or getattr(call.func, "attr", "")
            if target.rpartition(".")[2] in HANDLE_OPENERS:
                owned.add(call)
                if isinstance(item.optional_vars, ast.Name):
                    handles.add(item.optional_vars.id)
        if handles:
            for statement in context.body:
                owned.update(n for n in _eager_calls(statement) if _references_handle(n, handles))
    return [call.lineno for call in readers if call not in owned]


def _scan(source: str, filename: str) -> dict:
    tree = ast.parse(source, filename)
    # Skip only the walk, keeping syntax errors visible. For non-ASCII
    # identifiers rely on the parser's Unicode normalization.
    if source.isascii() and not _SCAN_TOKEN.search(source):
        return {unencoded_text_io: ([], 0), undecided_subprocess_text: ([], 0),
                unowned_parquet_readers: ([], 0)}
    # Collect all module names before classifying calls, including those in
    # functions defined before an import. Keep ast.walk's diagnostic order.
    modules: set[str] = set()
    assignments = {}
    imports: dict[str, str] = {}
    contexts = []
    calls: list[ast.Call] = []

    # Walking every file dominates these checks. Keep ast.walk's breadth-first
    # order without constructing child iterators at each node.
    todo = deque([tree])
    while todo:
        node = todo.popleft()
        node_type = type(node)
        if node_type is ast.Import:
            for alias in node.names:
                modules.add(alias.asname or alias.name.split(".")[0])
                if alias.asname:
                    imports[alias.asname] = alias.name
                else:
                    head = alias.name.split(".")[0]
                    imports[head] = head
        elif node_type is ast.ImportFrom:
            if node.module and node.level == 0:
                for alias in node.names:
                    imports[alias.asname or alias.name] = f"{node.module}.{alias.name}"
        elif node_type is ast.Assign or node_type is ast.AnnAssign:
            for target in node.targets if node_type is ast.Assign else (node.target,):
                if isinstance(target, ast.Name):
                    assignments[target.id] = None if target.id in assignments else node.value
        elif node_type is ast.With or node_type is ast.AsyncWith:
            contexts.append(node)
        elif node_type is ast.Call:
            calls.append(node)
        for field in node._fields:
            value = getattr(node, field, None)
            if isinstance(value, ast.AST):
                todo.append(value)
            elif isinstance(value, list):
                for item in value:
                    if isinstance(item, ast.AST):
                        todo.append(item)

    flagged_text, checked_text = [], 0
    flagged_subprocess, checked_subprocess = [], 0
    readers = []
    for node in calls:
        if isinstance(node.func, (ast.Name, ast.Call)):
            _expand_call(node, assignments, imports)
        target = _target(node.func, imports)
        if _is_text_io(node, modules, target):
            checked_text += 1
            encodings = [keyword.value for keyword in node.keywords if keyword.arg == "encoding"]
            if not encodings or any(_unspecified(value) for value in encodings):
                flagged_text.append(node.lineno)

        if target in TEXT_STREAMS or target in SUBPROCESS_CALLS:
            keywords = dict(_options(node))
            if target in TEXT_STREAMS or _uses_text(keywords):
                checked_subprocess += 1
                if any(name not in keywords or _unspecified(keywords[name]) for name in ("encoding", "errors")):
                    flagged_subprocess.append(node.lineno)

        if target in READERS:
            readers.append(node)

    return {
        unencoded_text_io: (flagged_text, checked_text),
        undecided_subprocess_text: (flagged_subprocess, checked_subprocess),
        unowned_parquet_readers: (_unowned(readers, contexts, imports), len(readers)),
    }


@cache
def scan_file(path: Path) -> dict:
    """Keep only line numbers and counts for this test run, never source or ASTs."""
    return _scan(path.read_text(encoding="utf-8"), path.name)


def unencoded_text_io(source: str, filename: str = "<source>") -> tuple[list[int], int]:
    """Lines of text-mode file I/O calls without encoding, and the call count."""
    return _scan(source, filename)[unencoded_text_io]


def undecided_subprocess_text(source: str, filename: str = "<source>") -> tuple[list[int], int]:
    """Text-mode subprocess calls or stream wrappers missing encoding or errors, and count."""
    return _scan(source, filename)[undecided_subprocess_text]


def unowned_parquet_readers(source: str, filename: str = "<source>") -> tuple[list[int], int]:
    """Lines of reader calls without a managed reader or handle, and their total checked."""
    return _scan(source, filename)[unowned_parquet_readers]
