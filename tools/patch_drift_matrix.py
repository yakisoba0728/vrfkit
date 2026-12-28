#!/usr/bin/env python3
"""Aggregate observed schemas by exact release and compare adjacent builds within each region."""
from __future__ import annotations

from collections import Counter, defaultdict
from concurrent.futures import FIRST_COMPLETED, ThreadPoolExecutor, wait
import hashlib
import json
from pathlib import Path
import sys

import patch_onboard as patch


def sources(inputs):
    """Stop at an export. Exclude unpublished staging trees and backups."""
    found = set()
    for root in inputs:
        if root.is_file():
            found.add(root.resolve())
        elif (root / "manifest.json").is_file():
            found.add(root.resolve())
        elif root.is_dir():
            pending = [root]
            while pending:
                for item in pending.pop().iterdir():
                    if item.is_symlink() or patch.scan.is_generated_sibling(item.name):
                        continue
                    if item.is_dir():
                        if (item / "manifest.json").is_file():
                            found.add(item.resolve())
                        else:
                            pending.append(item)
                    elif item.suffix.lower() == ".vrf":
                        found.add(item.resolve())
        else:
            raise ValueError("missing input")
    if not found:
        raise ValueError("no samples")
    return sorted(found)


def collect(paths, exe=None, jobs=1, progress=None):
    """Keep at most jobs live exports and summaries, including on Python 3.11."""
    by_build = {}
    remaining = iter(paths)
    with ThreadPoolExecutor(max_workers=jobs) as pool:
        pending = set()
        count = 0
        while True:
            while len(pending) < jobs and (path := next(remaining, None)) is not None:
                pending.add(pool.submit(patch.read, path, exe))
            if not pending:
                break
            done, pending = wait(pending, return_when=FIRST_COMPLETED)
            for task in done:
                sample = task.result()
                if not sample.branch:
                    raise ValueError("cannot order unknown branch")
                if sample.branch in by_build:
                    by_build[sample.branch].merge(sample)
                else:
                    by_build[sample.branch] = sample
                count += 1
                if progress:
                    progress(count, by_build)
    return by_build


def order(branch):
    match = patch.BRANCH.fullmatch(branch)
    if not match:
        raise ValueError("unknown release")
    major, minor = map(int, match[2].split("."))
    return major, minor, bool(match[1])


def pairs(branches):
    """Never invent an intermediate release or compare two unrelated regions."""
    previous = {}
    globals_by_patch = {}
    for branch in sorted(branches, key=order):
        major, minor, china = order(branch)
        if china in previous:
            yield "adjacent", previous[china], branch
        previous[china] = branch
        if not china:
            globals_by_patch[major, minor] = branch
        elif (major, minor) in globals_by_patch:
            yield "regional", globals_by_patch[major, minor], branch


def verify_ready(kind, a, b, routes):
    """Cross-check READY against original observations, without using the diff matcher."""
    old, new = patch.profiles(a.branch), patch.profiles(b.branch)
    changed_groups = {g for _, g, _ in a.groups ^ b.groups}
    changed_fields = {(f.group, f.name) for _, f in a.fields ^ b.fields}
    changed_paths = {g for g, _ in changed_fields}
    issues = a.issues | b.issues
    incomplete = any(stream + "_declarations" in a.missing | b.missing for stream in patch.STREAMS)
    present = set()
    for stream, f in a.fields & b.fields:
        present.add((stream, *f[:4]))
        present.add((stream, f.group, f.name, -1, f.crc))
    for name, row in routes.items():
        if row["verdict"] != "READY":
            continue
        spec = new[name]
        if (kind == "regional" or incomplete or issues - {"blind_shape", "bookmark_layout"}
                or (name == "ActiveBlinds" and "blind_shape" in issues)
                or not spec.enabled or old[name] != spec or row["reasons"]
                or not row["witnesses"] or not spec.required or name in a.conflicts | b.conflicts):
            raise ValueError("inconsistent ready verdict")
        identities = {(f.group, f.name) for f in spec.required}
        owners = {g for g, _ in identities} | set(spec.watch)
        if owners & changed_groups or changed_fields & identities or changed_paths.intersection(spec.watch):
            raise ValueError("changed declaration on ready route")
        for stream in row["witnesses"]:
            if (stream, name) not in a.witnesses & b.witnesses:
                raise ValueError("missing route witness")
            if any((stream, *field[:4]) not in present for field in spec.required):
                raise ValueError("unmatched route declaration")


def evidence(sample):
    """Project only live handle observations, without filling gaps from profiles."""
    observed = defaultdict(set)
    for stream, f in sample.fields:
        if stream != "main" or (f.name == "TeamStates" and f.crc != 929598027):
            continue
        if f.group == patch.team_state.TEAM and f.name == "241":
            observed["team_code"].add(f.handle)
        if ((f.group == patch.MONEY and f.name == "TotalMoneyGranted")
                or (f.group == patch.OWNER and f.name in {"TrackedRewards", "RoundInfos"})
                or (f.group == patch.slots.INVENTORY and f.name in {"ItemSlots", "SlotModifiers"})
                or (f.group in patch.team_state.PLAYER_STATE_GROUPS and f.name in {
                    "PlayerScoreComponent", "SpawnedCharacter"})
                or (f.group in patch.team_state.GAME and f.name in {
                    "TeamEconomy", "TeamStates", "RoundResults", "RoundParticipantsInfos", "Phase"})
                or (f.group.endswith(patch.CNC) and f.name in {
                    patch.MOVE, "ClientGamePhaseBegin", "ClientGamePhaseEnded", "MulticastSetPhase"})):
            observed["movement" if f.name == patch.MOVE else f.name].add(f.handle)
    return {name: sorted(handles) for name, handles in sorted(observed.items())}


def transition(kind, a, b):
    report = patch.compare(a, b)
    routes = report["routes"]
    counts = Counter(row["verdict"] for row in routes.values())
    guards = sorted(k for k, r in routes.items() if r["profile_changed"])
    verify_ready(kind, a, b, routes)
    # Bind the compact ledger to the full, reproducible redacted diff. The
    # digest covers no filenames, raw payloads or per-replay identifiers.
    canonical = json.dumps(report, sort_keys=True, separators=(",", ":"), allow_nan=False)
    digest = hashlib.sha256(canonical.encode("utf-8")).hexdigest()
    return dict(kind=kind, baseline=a.branch, target=b.branch, schema_counts=report["schema_counts"],
                report_sha256=digest, header_changes=report["header_changes"],
                groups=dict(Counter(row["status"] for row in report["groups"])),
                catalog_candidates=dict(Counter(r["category"] for r in report["discoveries"] if r["new_to_sample"])),
                new_unparsed=len(report["new_unparsed"]), new_enum_codes=sum(
                    row["new_to_sample"] for row in report["enum_codes"]),
                outside_observed=sum(row["outside_observed"] for row in report["enum_codes"]),
                verdict_counts=dict(counts), changed_profiles=guards, routes=routes)


def matrix(samples, require_historical=False):
    if len(samples) < 2 or any(key != sample.branch for key, sample in samples.items()):
        raise ValueError("expected at least two distinct release keys")
    missing = patch.scan.SAMPLED_29 - samples.keys()
    if require_historical and (missing or any(s.missing or "export_unavailable" in s.issues
                                              or not all(any(key == stream for key, _ in s.fields)
                                                         for stream in patch.STREAMS)
                                              for s in samples.values())):
        raise ValueError("historical coverage incomplete")
    entries = [transition(kind, samples[x], samples[y]) for kind, x, y in pairs(samples)]
    if not entries:
        raise ValueError("no comparable builds")
    return dict(schema="vrfkit.patch_drift_matrix", version=1, samples=sum(v.count for v in samples.values()),
                builds=[dict(samples[key].describe(), main_handles=evidence(samples[key]))
                        for key in sorted(samples, key=order)],
                ready_cross_checks=sum(entry["verdict_counts"].get("READY", 0) for entry in entries),
                missing_historical=sorted(missing, key=order), transitions=entries)


def label(branch):
    return branch.removeprefix(patch.PREFIX)


def markdown(report):
    lines = ["# Historical patch drift", "",
             f"{report['samples']} inputs · {len(report['builds'])} builds · {len(report['transitions'])} comparisons",
             "", "Counts use the union of distinct declarations per build and stream. "
             "New and removed declarations can reflect sampled maps, modes or loadouts. "
             "A changed gate requires review even when declarations match.", "",
             "## Coverage", "", "| Release | Inputs | Modes | Blind sizes | Bookmarks | Missing or flagged |",
             "|---|---:|---|---|---:|---|"]
    for s in report["builds"]:
        lines.append(f"| {label(s['branch'])} | {s['samples']} | {', '.join(s['modes'])} "
                     f"| {', '.join(map(str, s['blind_sizes'])) or '—'} | {s['bookmarks']} "
                     f"| {', '.join(s['missing'] + s['issues']) or '—'} |")
    lines.extend(["", f"{report['ready_cross_checks']} READY verdicts cross-checked against source declarations."])
    if report["missing_historical"]:
        lines.extend(["", "Missing historical keys · " + ", ".join(map(label, report["missing_historical"]))])
    lines.extend(["", "## Observed main handles", "",
                  "Counts refer to distinct populated ItemSlots handles. A dash means no observation. "
                  "SlotModifiers includes the legacy same-name child.", "",
                  "| Release | Movement | ItemSlots count | SlotModifiers | TotalMoneyGranted "
                  "| TrackedRewards | RoundInfos "
                  "| TeamEconomy | TeamStates | RoundResults | RoundParticipantsInfos |",
                  "|---|---|---|---|---|---|---|---|---|---|---|"])
    for item in report["builds"]:
        cells = [label(item["branch"])]
        for key in ("movement", "ItemSlots", "SlotModifiers", "TotalMoneyGranted", "TrackedRewards",
                    "RoundInfos", "TeamEconomy", "TeamStates", "RoundResults", "RoundParticipantsInfos"):
            values = item["main_handles"].get(key, [])
            cells.append(str(len(values)) if key == "ItemSlots" and values else ", ".join(map(str, values)) or "—")
        lines.append("| " + " | ".join(cells) + " |")
    lines.extend(["", "## Phase and player handles", "",
                  "| Release | Phase | Set phase | Begin | End | Team code | Score pointer | Spawned character |",
                  "|---|---|---|---|---|---|---|---|"])
    for item in report["builds"]:
        handles = item["main_handles"]
        cells = [label(item["branch"])]
        for key in ("Phase", "MulticastSetPhase", "ClientGamePhaseBegin", "ClientGamePhaseEnded",
                    "team_code", "PlayerScoreComponent", "SpawnedCharacter"):
            cells.append(", ".join(map(str, handles.get(key, []))) or "—")
        lines.append("| " + " | ".join(cells) + " |")
    lines.extend(["", "## Adjacent releases and regional comparisons", "",
                  "Stream columns list exact / shifted / changed checksum or type / added / removed. "
                  "Added and removed include RPCs. Catalog, enum and raw columns count new observations.", "",
                  "| Releases | Main | Checkpoint | Catalog | Enum | Raw | READY | Changed profiles |",
                  "|---|---|---|---:|---:|---:|---:|---|"])
    for row in report["transitions"]:
        streams = []
        for stream in patch.STREAMS:
            c = Counter(row["schema_counts"][stream])
            streams.append("/".join(map(str, (c["EXACT"], c["HANDLE_SHIFTED"], c["CRC_CHANGED"],
                                               c["NEW_FIELD"] + c["NEW_RPC"], c["REMOVED_FIELD"] + c["REMOVED_RPC"]))))
        lines.append(f"| {label(row['baseline'])} → {label(row['target'])} | {' | '.join(streams)} "
                     f"| {sum(row['catalog_candidates'].values())} | {row['new_enum_codes']} | {row['new_unparsed']} "
                     f"| {row['verdict_counts'].get('READY', 0)} | {', '.join(row['changed_profiles']) or '—'} |")
    lines.extend(["", "## Route verdicts", "",
                  "Each row covers one transition. READY is limited to matching observed declarations "
                  "and an unchanged enabled profile. It grants no branch admission.", ""])
    for row in report["transitions"]:
        lines.extend([f"### {label(row['baseline'])} → {label(row['target'])}", ""])
        groups = defaultdict(list)
        for key, route in sorted(row["routes"].items()):
            groups[route["verdict"]].append(key)
        for verdict, keys in sorted(groups.items()):
            lines.append(f"- {verdict} · {', '.join(keys)}")
        lines.append("")
    return "\n".join(lines)


def main(argv=None):
    parser = patch.options("patch_drift_matrix.py", __doc__)
    parser.add_argument("inputs", type=Path, nargs="+", help="snapshots, exports, replays or corpus directories")
    parser.add_argument("--jobs", type=int, choices=range(1, 5), default=1)
    parser.add_argument("--progress", action="store_true", help="print aggregate counts only to stderr")
    parser.add_argument("--require-historical", action="store_true",
                        help="require all 29 sampled branches, both declaration streams and observation tables")
    args = parser.parse_args(argv)
    if args.format == "both" and not args.out:
        parser.error("paired output requires --out")

    def audit():
        paths = sources(args.inputs)

        def progress(count, data):
            if count == len(paths) or count % 25 == 0:
                print(f"{count}/{len(paths)} inputs · {len(data)} builds", file=sys.stderr, flush=True)

        data = collect(paths, args.vrfkit, args.jobs, progress if args.progress else None)
        patch.publish(args, matrix(data, args.require_historical), markdown, paths)

    return patch.run(audit)


if __name__ == "__main__":
    raise SystemExit(main())
