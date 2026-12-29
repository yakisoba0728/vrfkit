"""Public CLI, Parquet and JSONL checks. Invoke via cargo test."""

from __future__ import annotations

import json
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

import pyarrow.parquet as pq
import transport
from benchmarks import run_smoke
from evidence import evidence
from oracles import (
    CASES,
    CHECKS,
    CONTROLS,
    check,
    decode,
    gameplay,
    round_table,
    rounds,
    viewer,
)

SUITE = Path(__file__).resolve().parents[1]
TOOLS = SUITE.parents[1] / "tools"
sys.path.insert(0, str(SUITE))
from benchmark import gunzip, resources


def load(path):
    return decode(path.read_bytes())


def lines(path):
    return [decode(row) for row in path.read_bytes().splitlines()]


def require(ok, label):
    if not ok:
        raise AssertionError(label)


def run(directory, args, label, status=0):
    result = subprocess.run(args, cwd=directory, capture_output=True, timeout=120, check=False)
    require(
        result.returncode == status, f"{label}: expected exit {status}, got {result.returncode}"
    )
    return result


def tool(work, name, *args, fails=False):
    return run(
        work, [sys.executable, TOOLS / (name + ".py"), *args], work.name + "/" + name, int(fails)
    )


def generate(exe, root):
    directories = [root / "one", root / "two"]
    for target in directories:
        run(root, [exe, "generate", "all", target], "generator")
    run(root, [exe, "generate", "all", directories[0]], "generator/existing", 1)
    for verb, name in [("generate", "unknown"), ("scale", "0"), ("scale", "21")]:
        bad = root / "bad-request"
        run(root, [exe, verb, name, bad], "generator/invalid", 1)
        require(not bad.exists(), "unexpected partial directory")
    for target in directories:
        check(
            "generator/inventory",
            sorted(p.name for p in target.iterdir()),
            sorted(name + ".vrf" for name in (*CASES, *CONTROLS)),
        )
    paths = {}
    for path in directories[0].iterdir():
        data = path.read_bytes()
        require(0 < len(data) < 50000, path.stem + "/budget")
        require(data == (directories[1] / path.name).read_bytes(), path.stem + "/byte reproduction")
        paths[path.stem] = path
    require(len({p.read_bytes() for p in paths.values()}) == len(paths), "duplicate fixture")
    return paths


PATH_MARK = "SynthPathCanary"
FILE_MARK = "SynthBasenameCanary"
CANARIES = [
    PATH_MARK,
    FILE_MARK,
    "SynthFriendlyCanary",
    *(f"feed{i:04x}-aaaa-bbbb-cccc-{i + 1:012x}" for i in range(10)),
]


def no_leak(payload):
    lowered = payload.lower()
    return all(marker.lower().encode() not in lowered for marker in CANARIES)


def safe(data, label):
    require(no_leak(data), label + "/privacy")
    for marker in CANARIES:
        require(not no_leak(data + b"\n" + marker.encode()), label + "/ineffective leak detector")


def gzip_controls(data, expected):
    changed = bytearray(data)
    changed[-8] ^= 1
    for bad in (changed, data[:-3], data + b"x", data + data):
        try:
            gunzip(bad)
        except ValueError:
            pass
        else:
            raise AssertionError("accepted a bad gzip stream")
        # A corrupt transfer must not contaminate the next read.
        require(gunzip(data) == expected, "gzip retry changed the document")


def raw_filename_probe(program, work, original):
    """Record the direct argument disclosures separately from public outputs.

    The two known echo sites must never silently expand to another diagnostic
    field, payload, ID or log line. Only counters can reach test output.
    """
    disclosures = 0
    for name in ("validate", "diag"):
        result = run(work, [program, name, original], "private direct-path probe")
        log = result.stderr.splitlines()
        if log and log[0] == b"reading " + os.fsencode(original) + b"...":
            disclosures += 1
            log = log[1:]
        safe(b"\n".join(log), "private/" + name + "/additional log fields")
        payload = result.stdout
        if name == "diag":
            doc = decode(payload)
            if doc.get("file") == str(original):
                disclosures += 1
                del doc["file"]
            payload = json.dumps(doc).encode()
        safe(payload, "private/" + name + "/additional data fields")
    return disclosures


def audit_raw_paths(generator, program):
    """Standalone release probe. Exit nonzero on any direct argument echo."""
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix=PATH_MARK + "-") as tmp:
        root = Path(tmp)
        run(root, [generator, "generate", "s8", root / "fixture"], "privacy generator")
        original = root / (FILE_MARK + ".vrf")
        (root / "fixture" / "s8.vrf").rename(original)
        count = raw_filename_probe(program, root, original)
        print(f"Raw filename disclosures in validate and diag: {count}.")
        return int(count != 0)


def failure_signature(case, name):
    if case == "future":
        return (
            b"unsupported replay build"
            if name in ("vrfview", "gameplay")
            else b"unsupported branch"
        )
    if case in ("bad-gzip", "truncated"):
        if name in ("vrfview", "gameplay", "inspect"):
            return b"invalid replay container"
        return b"file magic mismatch" if case == "bad-gzip" else b"chunk payload"
    if name == "gameplay":
        return b"gameplay evidence error"
    if name == "vrfview":
        return b"viewer evidence error"
    return b"VERDICT: FAIL"


def check_redacted_path(program, work, original, raw_diag):
    """Check direct arguments without the exemptions of the private probe."""
    for command in ("validate", "diag"):
        result = run(
            work, [program, command, original, "--redact-identifiers"], "redacted direct path"
        )
        safe(result.stdout, command + "/redacted-stdout")
        safe(result.stderr, command + "/redacted-stderr")
        require(result.stderr.startswith(b"reading [redacted]..."), command + "/redacted-path")
        require(b"branch:" not in result.stderr.lower(), command + "/redacted-branch")
        if command == "validate":
            require(b"Branch:" not in result.stdout, "validate/redacted-branch")
            require(b"VERDICT: PASS" in result.stdout, "expected a public verdict")
        else:
            doc = decode(result.stdout)
            safe(json.dumps(doc).encode(), "diag/redacted-strings")
            require(doc.get("schema_version") == 4, "expected diagnostic schema v4")
            # Redaction preserves every aggregate, including the S5 failure cell.
            expected = decode(raw_diag)
            expected["file"] = expected["branch"] = "[redacted]"
            for stream in ("main", "checkpoint"):
                for cell in expected["failures"][stream]["cells"]:
                    cell["group_path"] = "[redacted]"
            require(doc == expected, "diag/redacted-labels-and-counts")


def native(program, work, case, source, *, legacy_aliases=False):
    label = case + "/CLI"
    rejected = CONTROLS.get(case, [])
    public = work / "input.vrf"
    original = work / (FILE_MARK + ".vrf")
    shutil.copyfile(source, original)
    shutil.copyfile(original, public)
    require(public.read_bytes() == original.read_bytes(), label + "/alias fidelity")

    def read(name, *args):
        # Preserve neutral aliases for unflagged reports, including older CLIs.
        filename = public.name if name in ("diag", "validate") else str(original)
        result = run(
            work, [program, name, filename, *args], label + "/" + name, int(name in rejected)
        )
        safe(result.stdout + result.stderr, label + "/" + name)
        is_json = name == "diag" or "--json" in args or name == "vrfview" and "--gzip" not in args
        if name not in rejected and is_json:
            # Inspect the decoded strings as well as literal bytes. A Unicode
            # escape must never hide a marker from the publication gate.
            safe(json.dumps(decode(result.stdout)).encode(), label + "/" + name + "/strings")
        if name in rejected:
            require(
                failure_signature(case, name) in result.stderr + result.stdout,
                label + "/" + name + "/wrong failure",
            )
        return result.stdout

    inspected = read("inspect", "--redact-identifiers", "--json")
    read("inspect", "--redact-identifiers")
    validate = read("validate")
    diag = read("diag")
    game = read("gameplay", "--json")
    if "inspect" not in rejected:
        inspect = decode(inspected)
        info, header = inspect["replay_info"], inspect["header"]
        check(
            label + "/redaction",
            [info["friendly_name"], info["timestamp_ticks"], header["guid"]],
            [None] * 3,
        )
        branch = {"future": "14.00", "swift-cn": "china-13.11"}.get(case, "13.11")
        check(label + "/build", header["replay_version"]["branch"], "++Ares-Core+release-" + branch)
        check(
            label + "/numeric-version",
            [header["replay_version"][key] for key in ("major", "minor")],
            [14, 0] if case == "future" else [13, 11],
        )
        check(
            label + "/envelope",
            [inspect["file_size_bytes"], info["compressed"], info["encrypted"]],
            [len(source.read_bytes()), False, False],
        )
    if "validate" not in rejected:
        require(b"VERDICT: PASS" in validate, label + "/verdict")
    if case == "packet-cut":
        require(b"VERDICT: FAIL" in validate, label + "/packet-loss")
    if "diag" not in rejected:
        diagnostics = decode(diag)
        check(label + "/safe-input", diagnostics.get("file") in (None, "input.vrf"), True)
        check(
            label + "/packet-errors",
            diagnostics["net_main"]["malformed_packets"],
            int(case == "packet-cut"),
        )
    if case in CASES:
        f = CASES[case]
        check(
            label + "/framing",
            [info["length_in_ms"], inspect["chunks"]["event"], inspect["chunks"]["checkpoint"]],
            [f["duration"], f["events"], f["checkpoints"]],
        )
        check(
            label + "/diagnostics",
            [
                diagnostics["net_main"]["rpcs"],
                diagnostics["checkpoint_meta"]["chunks"],
                diagnostics["checkpoint_meta"]["movement_rows_dropped"],
                diagnostics["failures"]["main"]["real_loss"],
                diagnostics["failures"]["main"]["preserved_unresolved"],
            ],
            [f["rpcs"], f["checkpoints"], f["saved_motion"], 0, 2 if case == "s5" else 0],
        )
        gameplay(case, decode(game))
    if case in ("partial", "schema-loss", "s6"):
        cp = diagnostics["checkpoint_meta"]
        check(
            label + "/cp-isolation",
            [
                cp["chunks"],
                cp["field_rows_dropped"],
                cp["movement_rows_dropped"],
                cp["group_records"],
                diagnostics["net_checkpoint"]["unfinished_partials"],
                diagnostics["net_main"]["unfinished_partials"],
            ],
            [
                3,
                84,
                4 if case == "schema-loss" else 6,
                38 if case == "schema-loss" else 39,
                int(case == "partial"),
                0,
            ],
            at=(2,),
        )
        main = decode(game)
        check(
            label + "/main-isolation",
            [
                main["coverage"]["partial_rows"],
                main["coverage"]["decode_errors"],
                main["coverage"]["skipped_checkpoints"],
                main["counts"]["played"],
            ],
            [0, 0, 3, 1],
        )
    if case == "packet-cut":
        check(label + "/retained-verdict", decode(game)["coverage"]["block_verdict"], "failed")
    if case == "clip":
        check(label + "/clip", [r["round_number"] for r in decode(game)["rounds"]], [7])
    if case in ("s5", "s8") and not legacy_aliases:
        check_redacted_path(program, work, original, diag)
    if case == "s8":
        count = raw_filename_probe(program, work, original)
        print(
            f"Raw filename disclosures in private probe: {count}. Public alias leaks: 0.",
            flush=True,
        )
        # Prove both the extractor path and its synthetic account canary exist.
        require(CANARIES[2].encode() in original.read_bytes(), "friendly marker missing")
        require(
            decode(run(work, [program, "inspect", original, "--json"], "unredacted probe").stdout)[
                "replay_info"
            ]["friendly_name"]
            == CANARIES[2],
            "ineffective inspect canary",
        )
    for hz in (0, 12):
        args = ["--sample-hz", str(hz)]
        plain = read("vrfview", *args)
        zipped = read("vrfview", *args, "--gzip")
        if "vrfview" in rejected:
            require(not plain and not zipped, label + "/partial viewer output")
            continue
        check(
            f"{case}/N{hz}/gzip-header",
            list(zipped[:8]) + [zipped[9]],
            [31, 139, 8, 0, 0, 0, 0, 0, 255],
            at=(3,),
        )
        require(plain.endswith(b"\n") and plain.count(b"\n") == 1, label + "/JSON framing")
        doc = decode(plain)
        uncompressed = gunzip(zipped)
        safe(uncompressed, label + "/inflated")
        require(plain == uncompressed, label + "/gzip divergence")
        if case in CASES:
            viewer(case, hz, doc)
        if case == "no-reviver":
            check(
                f"no-reviver/N{hz}/target",
                [[e["t"], e["p"], "caster" in e] for e in doc["events"] if e["kind"] == "revive"],
                [[3000, 2, False]],
                at=(0, 2),
            )
            check(
                f"no-reviver/N{hz}/coverage", doc["provenance"]["diagnostics"]["unknownReviver"], 1
            )
        if case in ("partial", "schema-loss"):
            check(
                f"{case}/N{hz}/isolated",
                [[r["p"], r["t"], r["credits"]] for r in doc["states"] if "credits" in r],
                [[1, 1500, 800]],
            )
        if case == "s8":
            gzip_controls(zipped, plain)
            require(read("vrfview", *args, "--gzip") == zipped, label + "/nondeterministic gzip")

    out = work / "export"
    run(
        work,
        [program, "export", public.name, "--out", out, "--low-resource", "--checkpoints"],
        label + "/export",
        int("export" in rejected),
    )
    if "export" in rejected:
        require(not (out / "manifest.json").exists(), label + "/published an invalid export")
        return None
    transport.schemas(case, out)
    if case in CASES:
        transport.raw_motion(case, out)
        main = work / "main-only"
        run(
            work,
            [program, "export", public.name, "--out", main, "--low-resource"],
            label + "/main-only",
        )
        resources.quality_check(load(main / "manifest.json"), False)
        for d, names in [
            (main, resources.MAIN_TABLES),
            (out, (*resources.MAIN_TABLES, *resources.CHECKPOINT_TABLES)),
        ]:
            expected = {"manifest.json", *(name + ".parquet" for name in names)}
            check(
                label + "/" + d.name + "/files",
                sorted(p.name for p in d.iterdir()),
                sorted(expected),
            )
        for name in resources.MAIN_TABLES:
            filename = name + ".parquet"
            require(
                (main / filename).read_bytes() == (out / filename).read_bytes(),
                label + "/main drift/" + name,
            )
    return out


def check_parquet(case, out):
    f = CASES[case]
    manifest = load(out / "manifest.json")
    meta = manifest["quality"]
    require(meta["checkpoints_enabled"], case + "/checkpoint mode")
    if f["checkpoints"]:
        resources.quality_check(manifest, True)
    else:
        check(
            case + "/E/empty-snapshots",
            [
                pq.ParquetFile(out / (name + ".parquet")).metadata.num_rows
                for name in resources.CHECKPOINT_TABLES
            ],
            [0] * len(resources.CHECKPOINT_TABLES),
        )
        check(case + "/E/empty-chunks", meta["checkpoints"]["checkpoint_chunks"], 0)
    check(case + "/E/RPCs", meta["net"]["rpcs"], f["rpcs"])
    for table, key in (("movement", "movement"), ("events", "events")):
        check(
            case + "/E/" + table,
            pq.ParquetFile(out / (table + ".parquet")).metadata.num_rows,
            f[key],
        )
    if f["checkpoints"]:
        check(
            case + "/E/saved-motion",
            meta["checkpoints"]["checkpoint_movement_rows_dropped"],
            f["saved_motion"],
        )
    if case == "s8":
        fields = pq.read_table(
            out / "fields.parquet", columns=["field_name", "value_str"]
        ).to_pylist()
        require(
            [r["value_str"] for r in fields if r["field_name"] == "Subject"] == CANARIES[3:5],
            "account privacy probes absent from synthetic input",
        )
    if case == "s6":

        def balances(name, keys):
            table = pq.read_table(out / (name + ".parquet"), columns=[*keys, "field_name"])
            return [[r[k] for k in keys] for r in table.to_pylist() if r["field_name"] == "Money"]

        check(
            case + "/E/no-cross-feed",
            balances("fields", ["actor_net_guid", "value_i64"]),
            [[20, 800]],
        )
        check(
            case + "/E/saved-balances",
            balances("checkpoint_fields", ["checkpoint_index", "actor_net_guid", "value_i64"]),
            [[i, 20 + 2 * p, 900 + i + p] for i in range(3) for p in range(2)],
        )


def python_rounds(case, work, out):
    rejected = CONTROLS.get(case, [])
    dest = work / "match"
    before = transport.hashes(out, transport.REPORT_INPUTS)
    result = tool(
        work,
        "match_report",
        "--export-dir",
        out,
        "--out-dir",
        dest,
        fails="match_report" in rejected,
    )
    if case not in ("clip", "conflict"):
        transport.receipt(case, out, dest, before, load(dest / "receipt.json"))
    standalone = work / "standalone.parquet"
    tool(
        work,
        "extract_rounds",
        "--export",
        out,
        "--out",
        standalone,
        fails="extract_rounds" in rejected,
    )
    if case in CONTROLS:
        if case in ("clip", "conflict"):
            reason = b"WireError" if case == "clip" else b"InputError"
            check(
                case + "/P/refusal",
                [reason in result.stdout + result.stderr, (dest / "match.json").exists()],
                [True, False],
            )
        elif case == "no-reviver":
            check(
                case + "/P/player",
                load(dest / "receipt.json")["rejection_reasons"],
                {"life.life_player": 1},
            )
        elif case == "bad-phase":
            check(
                case + "/P/declaration",
                load(dest / "receipt.json")["rejection_reasons"],
                {"signals.effect_parameter": 4},
            )
        else:
            check(case + "/P/retained", load(dest / "receipt.json")["counts"]["rejected"], 0)
        if "extract_rounds" in rejected:
            require(not standalone.exists(), case + "/unexpected output")
        elif case == "clip":
            check(
                "clip/P/number",
                pq.read_table(standalone, columns=["round_number"]).column(0).to_pylist(),
                [7],
            )
        return
    report = load(dest / "receipt.json")
    check(
        case + "/P/rejects",
        [
            report["counts"]["rejected"],
            report["participant_counts"]["rejected"],
            report["rejection_reasons"],
            lines(dest / "rejections.ndjson"),
        ],
        [0, 0, {}, []],
    )
    f = CASES[case]
    check(
        case + "/P/roster",
        [report["coverage"]["players"], report["coverage"]["player_rounds"]],
        [f["roster"], f["roster"] * f["played"]],
    )
    for name, path in (("extract_rounds", standalone), ("report", dest / "rounds.parquet")):
        round_table(case, name, pq.read_table(path).to_pylist())
    timelines = lines(dest / "rounds.ndjson")
    round_table(case, "NDJSON", timelines)
    match = load(dest / "match.json")
    transport.published(case, dest, match)
    check(
        case + "/P/result-kinds",
        [
            match[k]
            for k in (
                "started_rounds",
                "confirmed_played_rounds",
                "score_awards",
                "unknown_results",
            )
        ],
        [f["played"], f["played"] - int(case == "award"), 2 * int(case == "award"), 0],
    )
    confirmed = [] if case == "award" else list(rounds(case))
    check(
        case + "/P/score",
        {
            e["team"]: [e["played_round_wins"], e["attack_rounds"], e["defense_rounds"]]
            for e in match["confirmed_teams"]
        },
        {
            team: [
                sum(outcome[6] == team for outcome in confirmed),
                sum(outcome[5] == team for outcome in confirmed),
                sum(outcome[5] != team for outcome in confirmed),
            ]
            for team in ("Red", "Blue")
        },
        at=("Blue", 0),
    )
    if case == "s3":
        check(
            "s3/P/objective",
            [
                [
                    r[k]
                    for k in (
                        "plant_ms",
                        "defuse_ms",
                        "defuser_guid",
                        "defuse_reached_half",
                        "plant_attempts",
                        "defuse_taps",
                    )
                ]
                for r in timelines
            ],
            [[48000, 57500, 42, True, 2, 2], [None, None, None, None, 0, None]],
            at=(0, 3),
        )
    if case in ("s7", "swift-cn", "overtime", "switch-tie"):
        switches = (
            [8750]
            if case in ("s7", "swift-cn")
            else [6125]
            if case == "switch-tie"
            else [750 + 2000 * i for i in [12, *range(24, 40)]]
        )
        check(
            case + "/P/switch",
            [r["side_switch_ms"] for r in timelines if r["side_switch_ms"] is not None],
            switches,
        )
    if case in ("s7", "swift-cn"):
        check(
            case + "/P/unlinked",
            [timelines[0][k] for k in ("last_player_gap", "clutch_award", "unlinked_live_death")],
            ["unlinked_death", None, True],
        )
    if case == "short-handed":
        roster = pq.read_table(
            dest / "player_rounds.parquet", columns=["team", "body_at_buy_end"]
        ).to_pylist()
        check(
            "5v4/P/active",
            [
                sum(r["team"] == side and r["body_at_buy_end"] is not None for r in roster)
                for side in ("Red", "Blue")
            ],
            [5, 4],
        )
    if case == "award":
        check(
            "award/P/ending",
            [
                match[k]
                for k in (
                    "started_rounds",
                    "confirmed_played_rounds",
                    "started_awards",
                    "awarded_unplayed",
                )
            ],
            [1, 0, 1, 1],
        )


def valplay(case, work, out):
    dest = work / "valplay"
    tool(work, "to_valplay_bundle", out, "--output", dest)
    if case in CASES:
        f = CASES[case]
        expected = [f["movement"], f["events"], f["rpcs"]]
    elif case == "no-reviver":
        expected = [5, 2, 13]
    elif case in ("reopen", "section-invalid"):
        expected = [6, 4, 24]
    else:
        expected = [4, 1, 11]
    moves = lines(dest / "movement.ndjson")
    events = lines(dest / "events.ndjson")
    server = [r for r in events if r["type"] == "server_timeline_event"]
    check(
        case + "/V/work",
        [len(moves), len(server), sum(e["type"] == "rpc_received" for e in events)],
        expected,
    )
    if case in ("rays", "sparse-ray"):
        shots = []
        for event in events:
            if event["type"] == "valorant_shot_received":
                shot = event["shot"]
                shots.append(
                    [
                        event["time_ms"],
                        shot["firing_player_state"],
                        shot["num_projectiles"],
                        [[v[k] for k in ("x", "y", "z")] for v in shot["attack_vectors"]],
                    ]
                )
        # The direct bundle publishes partial geometry and its independent
        # projectile count. The strict native route refuses that second call.
        directions = [[3000, 20, 2, [[1, 0, 0], [0, -1, 0]]]]
        if case == "sparse-ray":
            directions.append([4000, 20, 2, [[0, -1, 0]]])
        check(case + "/V/projectiles", shots, directions, at=(-1, 2))
    if case == "s1":
        check(
            "s1/V/lifetimes",
            [[e["time_ms"], e["actor_net_guid"]] for e in events if e["type"] == "actor_closed"],
            [[7550, 40], [8510, 60]],
        )
        check(
            "s1/V/3d-and-outliers",
            [
                [r["time_ms"], r["position"]["x"], r["position"]["z"]]
                for r in moves
                if r["time_ms"] in (4510, 5510, 6520, 6530)
            ],
            [[4510, -50000, -50000], [5510, 10**18, 0], [6520, 62, 0], [6530, 62, 500]],
            at=(3, 2),
        )
        check(
            "s1/V/tick",
            sorted(
                e.get("event_group", e.get("function_name")) for e in events if e["time_ms"] == 9200
            ),
            sorted(["characterDeath", "characterDeath", "MulticastReceivePlayerResurrectEvent"]),
        )
        check(
            "s1/V/ties",
            [[r["position"]["x"], "packet_id" in r] for r in moves if r["time_ms"] == 6500],
            [[59, False], [60, False]],
            at=(1, 0),
        )
        check(
            "s1/V/final",
            [server[-1]["time_ms"], server[-1]["event_group"]],
            [12000, "characterDeath"],
        )
    if case in ("s6", "partial", "schema-loss"):
        check(case + "/V/poses", [r["position"]["x"] for r in moves], [0, 100, 0, 100])


def main(generator, program, *, legacy_aliases=False):
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix=PATH_MARK + "-") as tmp:
        root = Path(tmp)
        for invalid in (b'{"p":1,"p":2}', b"[NaN]", b"[1e999]", b'["\xff"]'):
            try:
                decode(invalid)
            except ValueError:
                continue
            raise AssertionError("accepted malformed JSON")
        escaped = b'{"field":"\\u0053ynthPathCanary"}'
        check("privacy/escaped", no_leak(json.dumps(decode(escaped)).encode()), False)
        paths = generate(generator, root)
        for case in (*CASES, *CONTROLS):
            work = root / case
            work.mkdir(mode=0o700)
            out = native(program, work, case, paths[case], legacy_aliases=legacy_aliases)
            if out is not None:
                if case in CASES:
                    check_parquet(case, out)
                python_rounds(case, work, out)
                valplay(case, work, out)
                if case in CASES:
                    evidence(case, work, out, tool)
            print(case + " passed", flush=True)
        run_smoke(generator.parent, root)
        print(f"{len(CHECKS)} projections passed and rejected their mutations")


if __name__ == "__main__":
    if sys.argv[1:2] == ["--audit-raw-paths"]:
        raise SystemExit(audit_raw_paths(*(Path(arg).resolve() for arg in sys.argv[2:])))
    # Never infer legacy mode from a failed redaction check in the current CLI.
    legacy = sys.argv[1:2] == ["--legacy-aliases"]
    args = sys.argv[2:] if legacy else sys.argv[1:]
    main(*(Path(arg).resolve() for arg in args), legacy_aliases=legacy)
