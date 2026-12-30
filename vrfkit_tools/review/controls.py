"""Producer-origin controls. JSON shape alone cannot establish main-stream evidence."""

from __future__ import annotations

import shutil
from collections.abc import Callable, Iterator
from contextlib import contextmanager
from pathlib import Path
from tempfile import TemporaryDirectory

from ..core import atomic_io as io
from ..core.columnar import parquet, table
from ..core.json_io import PathArg, strict_json_loads
from .checks import check, fields
from .codec import encode, load_receipt, same
from .codec import round_trip as verify_transfer
from .models import (
    AUTO,
    DIAGNOSTICS,
    NESTED,
    V1_20_BRIDGE,
    Bundle,
    Invalid,
    Profile,
    ReviewResult,
)
from .validation import validate_review

_MAIN_TABLES = ("actors", "events", "fields", "movement", "net_guids", "partials")
_SAVED_TABLES = ("actors", "blocks", "fields", "guid_entries", "net_guids")
_LAYOUTS = {
    "export_groups": "checkpoint_index checkpoint_id ordinal path_name_index group_path declared_slots",
    "export_fields": (
        "checkpoint_index checkpoint_id group_ordinal path_name_index slot handle "
        "compatible_checksum rendered_name exported_flag fname_kind fname_base fname_index fname_number"
    ),
}
_PRODUCERS = frozenset(
    [
        "wall_paths",
        "match_observations",
        "ultimate_balance",
        "item_custody",
        "ultimate_evidence",
        "ability_lineage",
        "effect_phases",
    ]
)
_EXTENSION = frozenset(("combat_evidence", "last_seen", "projectile_contacts"))


def _without_review(bundle: Bundle, selected: Profile, tools: frozenset[str]) -> dict:
    core = {k: v for k, v in bundle.items() if k != "review"}
    provenance = core["provenance"] = bundle["provenance"].copy()
    families = set(selected.families)
    remove = {
        "layers": families,
        "counts": families.union(value for key, value in NESTED.items() if key in families),
        "diagnostics": {key for key, name in DIAGNOSTICS.items() if name in families},
        "extractors": tools,
    }
    for name, keys in remove.items():
        if name in provenance:
            provenance[name] = {k: v for k, v in provenance[name].items() if k not in keys}
    return core


def _manifest(value: dict, *, checkpoints: bool) -> dict:
    doc = fields(value, "quality replay_build").copy()
    doc.pop("elapsed_ms", None)
    quality = fields(doc["quality"], "checkpoints_enabled").copy()
    check(quality.pop("checkpoints_enabled") is checkpoints, "main")
    saved = quality.pop("checkpoints", None)
    check(checkpoints or saved is None, "main")
    doc["quality"] = quality
    return doc


def _redacted(bundle: Bundle) -> dict:
    p = bundle["provenance"]
    check(p["source"] == "vrfkit" and p.get("projection") == "enriched" and p["redacted"] is True, "producer")
    check(p["build"] and p["build"] == p["manifest"].get("replay_build"), "producer")
    for index, player in enumerate(bundle["players"], 1):
        check(player.keys() <= {"id", "team", "agent", "label", "role"}, "redaction")
        check(player["id"] == index and player["label"] == f"Player {index}", "redaction")
    return p


def check_producer(
    bundle: Bundle, core: Bundle, main_only: Bundle, *, profile: Profile | str = AUTO
) -> ReviewResult:
    """Require exact review-off equality and independently packed, redacted main evidence."""
    result = validate_review(bundle, require_review=True, profile=profile)
    producers = _PRODUCERS | (_EXTENSION if result.profile == V1_20_BRIDGE else frozenset())
    check(same(_without_review(bundle, result.profile, producers), core), "changed_core")
    check(validate_review(core).review is None, "changed_core")
    validate_review(main_only, require_review=True, profile=result.profile)
    a, b = _redacted(bundle), _redacted(main_only)
    check(
        same(_manifest(a["manifest"], checkpoints=True), _manifest(b["manifest"], checkpoints=False)), "main"
    )
    check(not any(k.startswith("checkpoint_") and n for k, n in (b.get("tables") or {}).items()), "main")
    for key in ("build", "vrfkitVersion", "sampleHz", "roster", "counts", "layers", "tables", "diagnostics"):
        check((key in a) == (key in b) and same(a.get(key), b.get(key)), "main")
    for tool in producers:
        check(same(a.get("extractors", {}).get(tool), b.get("extractors", {}).get(tool)), "main")
    check(
        same(
            {k: v for k, v in bundle.items() if k != "provenance"},
            {k: v for k, v in main_only.items() if k != "provenance"},
        ),
        "main",
    )
    return result


def _inputs(root: Path, *, checkpoints: bool) -> dict[Path, tuple]:
    check(io.is_dir(root) and not io.is_link(root), "control")
    names = ["manifest.json", *(name + ".parquet" for name in _MAIN_TABLES)]
    if checkpoints:
        names.extend("checkpoint_" + name + ".parquet" for name in (*_SAVED_TABLES, *_LAYOUTS))
    else:
        check(not any(p.name.startswith("checkpoint_") for p in root.iterdir()), "main")
    paths = [root / name for name in names]
    check(all(io.is_file(path) and not io.is_link(path) for path in paths), "control")
    return {path: io.file_stamp(path) for path in paths}


def _stage(export: Path, main: Path, directory: Path) -> None:
    full_manifest = _manifest(load_receipt(export / "manifest.json"), checkpoints=True)
    raw_manifest = _manifest(load_receipt(main / "manifest.json"), checkpoints=False)
    check(same(full_manifest, raw_manifest), "main")
    shutil.copyfile(main / "manifest.json", directory / "manifest.json")
    for name in _MAIN_TABLES:
        file = name + ".parquet"
        with (
            (export / file).open("rb") as enriched,
            (main / file).open("rb") as plain,
            (directory / file).open("xb") as staged,
        ):
            while block := plain.read(1 << 20):
                check(block == enriched.read(len(block)), "main_table")
                staged.write(block)
            check(not enriched.read(1), "main_table")
    for name in (*_SAVED_TABLES, *_LAYOUTS):
        source = export / ("checkpoint_" + name + ".parquet")
        target = directory / source.name
        with table(source) as file:
            schema = file.schema_arrow
        if name in _LAYOUTS:
            check(schema.names == _LAYOUTS[name].split(), "layout")
            shutil.copyfile(source, target)
        else:
            parquet().write_table(schema.empty_table(), target)


@contextmanager
def main_control(export: PathArg, main_export: PathArg, *, scratch: PathArg | None = None) -> Iterator[Path]:
    """Keep the verified main stream and declaration tables in a private transient tree."""
    root, main = Path(export), Path(main_export)
    with TemporaryDirectory(dir=scratch) as tmp:
        stage = Path(tmp).resolve()
        try:

            def stamps():
                return _inputs(root, checkpoints=True) | _inputs(main, checkpoints=False)

            before = stamps()
            _stage(root, main, stage)
            check(before == stamps(), "control")
            control = _inputs(stage, checkpoints=True)
        except Invalid:
            raise
        except (ValueError, TypeError, LookupError, OSError, ArithmeticError, ImportError):
            raise Invalid("control") from None
        yield stage
        try:
            check(before == stamps() and control == _inputs(stage, checkpoints=True), "control")
        except OSError:
            raise Invalid("control") from None


def check_exports(
    export_dir: PathArg,
    main_export_dir: PathArg,
    *,
    tools_dir: PathArg | None = None,
    profile: Profile | str = AUTO,
    pack: Callable | None = None,
    scratch: PathArg | None = None,
    check_round_trip: bool = False,
    round_trip: bool = False,
) -> ReviewResult:
    """Use a trusted tools directory, never a path supplied by the exported evidence."""
    if pack is None:
        try:
            from vrfview_bridge.pack import pack as bridge_pack
        except ImportError:
            raise Invalid("bridge_unavailable") from None
        pack = bridge_pack
    try:
        tools = (io.PACKAGE.parent / "tools") if tools_dir is None else Path(tools_dir).resolve(strict=True)
        if tools_dir is not None:
            check(io.is_dir(tools), "tools")

        def produce(root, review):
            # Validate the serialized representation of native bridge containers.
            return strict_json_loads(
                encode(pack(root, tools=tools, review=review)), preserve_negative_zero=True
            )

        root = Path(export_dir)
        with main_control(root, main_export_dir, scratch=scratch) as control:
            bundle = produce(root, True)
            core = produce(root, False)
            main_only = produce(control, True)
            result = check_producer(bundle, core, main_only, profile=profile)
            if check_round_trip or round_trip:
                for doc in (bundle, core, main_only):
                    verify_transfer(doc, profile=profile)
            return result
    except Invalid:
        raise
    except Exception:  # noqa: BLE001 - External bridge errors can contain untrusted source data.
        raise Invalid("bridge") from None
