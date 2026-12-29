"""Markdown projections of the already redacted patch and drift ledgers."""

from __future__ import annotations

from collections import Counter, defaultdict
from typing import TYPE_CHECKING

from ..core.privacy import RELEASE_PREFIX

if TYPE_CHECKING:
    from ..ops.patch import DriftMatrix, PatchReport

_DASH = "\u2014"
_ARROW = " \u2192 "


def _cell(value) -> str:
    return _DASH if value is None else str(value).replace("|", r"\|").replace("\n", " ")


def _table(lines: list[str], title: str, columns: tuple, rows, *, count: bool = False) -> None:
    entries = list(rows)
    suffix = f" ({len(entries)})" if count else ""
    lines.extend([f"## {title}{suffix}", ""])
    if entries:
        lines.extend(["| " + " | ".join(columns) + " |", "|" + "---|" * len(columns)])
        for values in entries:
            lines.append("| " + " | ".join(map(_cell, values)) + " |")
        lines.append("")


def _field(item):
    if item:
        label = item["field_type"] or ("~" + item["overlay_type"] if item["overlay_type"] else "?")
        return f"{item['handle']} / {item['compatible_checksum']} / {label}"
    return None


def markdown(report: PatchReport) -> str:
    before, after = report["baseline"], report["target"]
    pair = _ARROW.join(header["branch"] or "unknown" for header in (before, after))
    lines = [
        "# Patch onboarding",
        "",
        f"**HOLD** \u00b7 {pair}",
        "",
        "READY covers the observed declarations of an existing gate. Verify payloads before admission.",
        "",
        "## Header and coverage",
        "",
    ]
    for title, item in (("Baseline", before), ("Target", after)):
        lines.extend([f"### {title}", ""])
        for key, label in (
            ("region", "Region"),
            ("registered", "Registered"),
            ("modes", "Modes"),
            ("engine_versions", "Engine"),
            ("changelists", "Changelists"),
            ("protocols", "Network protocols"),
            ("missing", "Missing"),
            ("issues", "Issues"),
            ("conflicts", "Layout conflicts"),
            ("bookmarks", "Bookmarks"),
            ("blind_sizes", "Blind sizes"),
        ):
            value = item[key]
            if isinstance(value, list):
                absent = "none" if key in ("missing", "issues", "conflicts") else "unknown"
                value = ", ".join(map(str, value)) or absent
            lines.append(f"- {label} \u00b7 {value}")
        lines.append("")
    _table(
        lines,
        "Route review",
        ("Route", "Verdict", "Gate", "Profile", "Witnesses", "Reasons"),
        (
            (
                key,
                row["verdict"],
                "enabled" if row["target_enabled"] else "closed",
                row["baseline_profile"] + _ARROW + row["target_profile"],
                ", ".join(row["witnesses"]) or None,
                ", ".join(row["reasons"]) or "exact",
            )
            for key, row in sorted(report["routes"].items())
        ),
    )
    lines.extend(["## Declaration changes", ""])
    for name, counts in report["schema_counts"].items():
        lines.append(f"- {name} \u00b7 " + ", ".join(f"{k} {n}" for k, n in counts.items()))
    lines.extend(
        [
            "",
            "Unknown names use SHA-256 prefixes. A tilde marks types inferred from the local catalog.",
            "",
            "## Before admission",
            "",
            "- [ ] Match the regional header and engine profile.",
            "- [ ] Check changed declarations in both main and checkpoint streams.",
            "- [ ] Review map and class candidates against the catalog.",
            "- [ ] Verify enum codes and raw windows with independent fixtures.",
            "- [ ] Run historical regression and refusal checks.",
            "",
        ]
    )
    _table(
        lines,
        "Catalog candidates",
        ("Category", "Reference", "New to sample"),
        ((r["category"], r["reference"], r["new_to_sample"]) for r in report["discoveries"]),
        count=True,
    )
    _table(
        lines,
        "Enum codes",
        ("Checksum", "Code", "New to sample", "Outside observed set"),
        ((r["checksum"], r["code"], r["new_to_sample"], r["outside_observed"]) for r in report["enum_codes"]),
        count=True,
    )
    lines.extend(["Each field shows handle / checksum / type.", ""])
    _table(
        lines,
        "Fields",
        ("Stream", "Change", "Group", "Field", "Before", "After"),
        (
            (
                r["stream"],
                r["status"],
                r["group_path"],
                r["field_name"],
                _field(r["before"]),
                _field(r["after"]),
            )
            for r in report["changes"]
        ),
        count=True,
    )
    _table(
        lines,
        "Groups",
        ("Stream", "Change", "Group", "Declared slots"),
        ((r["stream"], r["status"], r["group_path"], r["declared_slots"]) for r in report["groups"]),
        count=True,
    )
    _table(
        lines,
        "New raw signatures",
        ("Stream", "Kind", "Group", "Field", "Handle", "Checksum"),
        (
            (r["stream"], r["kind"], r["group_path"], r["field_name"], r["handle"], r["compatible_checksum"])
            for r in report["new_unparsed"]
        ),
        count=True,
    )
    return "\n".join(lines)


def _release(branch: str) -> str:
    return branch.removeprefix(RELEASE_PREFIX)


def _stream(counts: dict) -> str:
    stats = Counter(counts)
    return "/".join(
        map(
            str,
            (
                stats["EXACT"],
                stats["HANDLE_SHIFTED"],
                stats["CRC_CHANGED"],
                stats["NEW_FIELD"] + stats["NEW_RPC"],
                stats["REMOVED_FIELD"] + stats["REMOVED_RPC"],
            ),
        )
    )


def drift_markdown(report: DriftMatrix) -> str:
    builds, edges = report["builds"], report["transitions"]
    lines = [
        "# Historical patch drift",
        "",
        f"{report['samples']} inputs \u00b7 {len(builds)} builds \u00b7 {len(edges)} comparisons",
        "",
        "Counts combine distinct declarations per build and stream. Map, mode and loadout coverage can vary.",
        "",
    ]
    _table(
        lines,
        "Coverage",
        ("Release", "Inputs", "Modes", "Blind sizes", "Bookmarks", "Missing or flagged"),
        (
            (
                _release(s["branch"]),
                s["samples"],
                ", ".join(s["modes"]),
                ", ".join(map(str, s["blind_sizes"])) or None,
                s["bookmarks"],
                ", ".join(s["missing"] + s["issues"]) or None,
            )
            for s in builds
        ),
    )
    lines.extend(
        [f"{report['ready_cross_checks']} READY verdicts checked against the source declarations.", ""]
    )
    if report["missing_historical"]:
        lines.extend(
            ["Missing historical keys \u00b7 " + ", ".join(map(_release, report["missing_historical"])), ""]
        )
    lines.extend(["ItemSlots counts distinct observed handles. A dash indicates missing observations.", ""])
    for title, keys in (
        (
            "Observed main handles",
            (
                "movement ItemSlots SlotModifiers TotalMoneyGranted TrackedRewards RoundInfos "
                "TeamEconomy TeamStates RoundResults RoundParticipantsInfos"
            ),
        ),
        (
            "Phase and player handles",
            (
                "Phase MulticastSetPhase ClientGamePhaseBegin ClientGamePhaseEnded "
                "team_code PlayerScoreComponent SpawnedCharacter"
            ),
        ),
    ):
        rows = []
        for item in builds:
            cells: list[str | None] = [_release(item["branch"])]
            for key in keys.split():
                values = item["main_handles"].get(key, [])
                cells.append(
                    str(len(values)) if values and key == "ItemSlots" else ", ".join(map(str, values)) or None
                )
            rows.append(cells)
        _table(lines, title, ("Release", *keys.split()), rows)
    lines.extend(["Stream counts show exact / shifted / changed checksum or type / added / removed.", ""])
    _table(
        lines,
        "Adjacent releases and regional comparisons",
        ("Releases", "Main", "Checkpoint", "Catalog", "Enum", "Raw", "READY", "Changed profiles"),
        (
            (
                _release(t["baseline"]) + _ARROW + _release(t["target"]),
                _stream(t["schema_counts"]["main"]),
                _stream(t["schema_counts"]["checkpoint"]),
                sum(t["catalog_candidates"].values()),
                t["new_enum_codes"],
                t["new_unparsed"],
                t["verdict_counts"].get("READY", 0),
                ", ".join(t["changed_profiles"]) or None,
            )
            for t in edges
        ),
    )
    lines.extend(["## Route verdicts", "", "Admission always requires manual review.", ""])
    for edge in edges:
        lines.extend(["### " + _release(edge["baseline"]) + _ARROW + _release(edge["target"]), ""])
        groups = defaultdict(list)
        for name, row in sorted(edge["routes"].items()):
            groups[row["verdict"]].append(name)
        lines.extend("- " + key + " \u00b7 " + ", ".join(values) for key, values in sorted(groups.items()))
        lines.append("")
    return "\n".join(lines)
