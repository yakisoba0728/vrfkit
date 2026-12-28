"""Route-level contracts over exports. Each projection has a one-fact control."""

from __future__ import annotations

import json
import shutil

import pyarrow as pa
import pyarrow.parquet as pq
from oracles import FACTS, check


def pick(rows, names):
    return [[row[k] for k in names.split()] for row in rows]


def lines(folder, name):
    return [json.loads(line) for line in (folder / (name + ".ndjson")).read_bytes().splitlines()]


def population(folder, keys, expected):
    counters = json.loads((folder / "receipt.json").read_bytes())["counts"]
    check(
        folder.name + "/accounting",
        [counters[k] for k in ("rejected " + keys).split()],
        [0, *expected],
    )


def evidence(case, work, out, tool):
    def directory(name):
        dest = work / name
        tool(work, "extract_" + name, "--export-dir", out, "--out-dir", dest)
        return dest

    def document(name):
        dest = work / (name + ".json")
        tool(work, "extract_" + name, "--export", out, "--out", dest)
        return json.loads(dest.read_bytes())

    def table(name, *flags):
        dest = work / (name + ".parquet")
        tool(work, "extract_" + name, "--export", out, "--out", dest, *flags)
        return pq.read_table(dest).to_pylist()

    if case == "s1":
        folder = directory("lives")
        population(folder, "resets revivals self_revivals events", [7, 2, 2, 5])
        calls = lines(folder, "calls")
        check(
            "lives/reset",
            [r["time_ms"] for r in calls if r["function"] == "MulticastResetForRespawn"],
            list(range(2500, 8501, 1000)),
        )
        check(
            "lives/following",
            [(r["movement"]["following"] or {}).get("time_ms") for r in calls[:7]],
            [2980, None, 4510, 5510, 6500, None, 8600],
        )
        check(
            "lives/revival",
            [
                r["time_ms"]
                for r in calls
                if r["function"] == "MulticastReceivePlayerResurrectEvent"
            ],
            [9200, 11900],
        )
    if case in ("rays", "sparse-ray"):
        sparse = case == "sparse-ray"
        dest = work / "firing"
        tool(work, "extract_firing", "--export-dir", out, "--out-dir", dest, fails=sparse)
        receipt = json.loads((dest / "receipt.json").read_bytes())
        check(
            case + "/P/refusal",
            [receipt["counts"][k] for k in ("shots", "projectiles", "rejected")]
            + [receipt["rejection_reasons"]],
            [1, 2, int(sparse), {"location_projectiles": 1} if sparse else {}],
        )
        (shot,) = lines(dest, "shots")
        firing = shot["firing"]
        check(
            case + "/P/vectors",
            [
                shot["time_ms"],
                shot["position"],
                firing["attack_vectors"],
                firing["projectile_count"],
                firing["weapon_net_guid"],
                firing["player_state_net_guid"],
                firing["ammo_remaining"],
            ],
            [3000, [10, 100, 150], [[1, 0, 0], [0, -1, 0]], 2, 700, 20, 24],
            at=(2, 0, 0),
        )
    if case == "short-handed":
        population(
            directory("round_participants"), "round_events updates penalty_references", [1, 1, 0]
        )
    if case == "reuse":
        ledger = document("kill_ledger")
        check(
            "reuse/P/ambiguity",
            [
                ledger["counts"][k]
                for k in (
                    "character_death_events",
                    "complete_main_observations",
                    "matched_pairs",
                    "ambiguous_events",
                    "ambiguous_main_observations",
                )
            ],
            [7, 5, 0, 2, 1],
        )
        folder = directory("engagements")
        population(folder, "contacts enemy_kills", [6, 5])
        check(
            "reuse/P/self",
            pick(
                [c for c in lines(folder, "contacts") if c["time_ms"] == 4000],
                "damager victim fatal enemy_damage enemy_kill",
            ),
            [[28, 28, True, False, False]],
            at=(0, 4),
        )
    if case in ("lag", "duel", "s2"):
        ledger = document("kill_ledger")
        counts = ledger["counts"]
        n = {"s2": 11, "lag": 5, "duel": 2}[case]
        check(
            case + "/ledger",
            [
                counts[k]
                for k in (
                    "character_death_events",
                    "validated_payloads",
                    "complete_main_observations",
                    "matched_pairs",
                    "ambiguous_events",
                    "ambiguous_main_observations",
                )
            ],
            [n, n, n, 3, 1, 2] if case == "s2" else [n, n, n, 2, 0, 0],
        )
        if case == "duel":
            check(
                "duel/point",
                pick(
                    table("damage_events"),
                    "time_ms victim_actor_net_guid damager_player_state damage_taken killed",
                ),
                [[t, 46, 20, 100, True] for t in (3000, 4050)],
                at=(1, 0),
            )
        if case == "s2":
            check(
                "s2/updates",
                [
                    counts["state"][key]
                    for key in ("main_complete", "main_partial", "main_revisions")
                ],
                [11, 1, 1],
            )
            folder = directory("combat")
            population(
                folder,
                "fatal_body complete_elements assist_entries assist_reports credit_conflicts",
                [12, 11, 6, 1, 1],
            )
            deaths = lines(folder, "deaths")
            dealers = [20] * 6 + [30, 20, 22, 22, 22, 22]
            credits = dealers.copy()
            credits[9] = 24
            check(
                "s2/credit",
                pick(
                    deaths,
                    "time_ms damager_player_state_net_guid credit_player_state_net_guid damager_opposes_victim",
                ),
                [[t, dealers[i], credits[i], i != 8] for i, t in enumerate(FACTS["hit_times"])],
                at=(9, 2),
            )
            check(
                "s2/score-witnesses",
                [
                    [
                        len(entry["aggregate_kill_row_ordinals"]),
                        len(entry["aggregate_death_row_ordinals"]),
                    ]
                    for entry in deaths
                ],
                [[1, 1]] * 8 + [[0, 1], [1, 1], [0, 0], [0, 0]],
                at=(8, 0),
            )
            possession(work, out, directory("effect_states"), tool)
            (assist,) = deaths[5]["assists"]
            (report,) = assist["reports"]
            check(
                "s2/conflicting-assist",
                [
                    assist["AssistType"],
                    assist["Assister"],
                    assist["tag_name"],
                    assist["report_type_agrees"],
                    report["type"],
                    report["killer_player_state_net_guid"],
                    report["adjacent_writes"],
                ],
                [3, 22, "Assist.Heal", False, 4, 20, True],
                at=(4,),
            )
            population(
                directory("engagements"),
                "assist_entries assist_type_disagreements contacts",
                [6, 1, 12],
            )
            # This strict table cannot represent an ambiguous lethal pairing.
            dest = work / "damage_events.parquet"
            failure = tool(
                work, "extract_damage_events", "--export", out, "--out", dest, fails=True
            )
            check(
                "s2/strict-damage-refusal",
                [
                    b"kill feed does not pair one to one with characterDeath"
                    in failure.stdout + failure.stderr,
                    dest.exists(),
                ],
                [True, False],
            )
    if case == "s3":
        check(
            "s3/custody",
            pick(
                table("spike_carrier", "--strict"),
                "from_ms to_ms bomb_net_guid owner_net_guid carrier_pawn_guid in_hand",
            ),
            [
                [4100, 44100, 60, 40, 40, True],
                [44100, 44100, 60, 62, 40, False],
                [44100, 45000, 60, 62, 42, False],
                [46010, 48001, 64, 40, 40, False],
            ],
            at=(2, 4),
        )
        report = document("spike_interactions")
        # Interaction RPC windows do not infer endpoints from native events.
        check(
            "s3/holds",
            pick(report["plant_attempts"], "start_time_ms end_time_ms outcome planter_net_guid"),
            [[45000, 47000, "superseded", 42], [47000, None, "open_at_end", 40]],
        )
        check(
            "s3/sections",
            pick(
                report["defuse_attempts"],
                "start_time_ms end_time_ms outcome section_at_start section_at_end sections_written",
            ),
            [[49000, 52600, "cancelled", None, 1, [0, 1]], [54000, None, "open_at_end", 1, 2, [2]]],
            at=(0, 5, 0),
        )
    if case == "rival-armor":
        armor = directory("armor")
        population(armor, "decoded set_owner clear_owner", [11, 2, 1])
        check(
            "rival-armor/P/identities",
            [
                [r["event"]["section_net_guid"], r["event"]["value"]]
                for r in lines(armor, "observations")
                if r["event"]["kind"] == "set_life"
            ],
            [[900, 25], [900, 17], [900, 9], [900, 12], [902, 8]],
            at=(4, 0),
        )
    if case == "s4":
        armor = directory("armor")
        population(armor, "decoded set_owner clear_owner", [11, 2, 1])
        check(
            "s4/armor-on-wire",
            [
                [r["parameters"][0]["time_ms"], r["event"]["kind"], r["event"]["value"]]
                for r in lines(armor, "observations")
                if r["event"]["kind"] != "owner"
            ],
            [
                [1400, "set_owner", 400],
                [1400, "set_life", 25],
                [1400, "pool", 50],
                [3500, "set_life", 17],
                [3600, "clear_owner", 0],
                [3650, "set_life", 9],
                [3700, "set_owner", 400],
                [3750, "set_life", 12],
                [3750, "pool", 47],
            ],
            at=(5, 2),
        )
        ult = directory("ultimate_balance")
        population(ult, "writes balances first_pairs grants removed", [8, 4, 1, 4, 3])
        check(
            "s4/balances",
            pick(lines(ult, "balances"), "time_ms held acquired"),
            [[1200, 2, 2], [4000, 3, 3], [6000, 0, 3], [8000, 1, 4]],
            at=(2, 1),
        )
        check(
            "s4/rewards",
            pick(
                table("round_rewards"),
                "player_state_net_guid first_ms reward_name credits instances",
            ),
            [[20, 4800, "WinRound", 3000, 1]],
            at=(0, 3),
        )
        econ = document("economy")
        check("s4/no-invented-purchase", [econ["round_snapshots"], econ["purchases"]], [[], []])
    if case == "s5":
        casts = document("ability_stats")
        check(
            "s5/P/casts",
            pick(casts["casts"], "first_seen_ms slot cast_x cast_y cast_z"),
            [[2250, 4, x, 100, 0] for x in (20, 25)],
            at=(1, 2),
        )
        blind = directory("blinds")
        population(blind, "entries played open_ended", [6, 2, 0])
        check(
            "s5/P/blinds",
            [
                [r["time_ms"], r["end"]["time_ms"], bool(r["inherited"])]
                for r in lines(blind, "entries")
            ],
            [[lo, hi, lo == 6094] for lo, hi, *_ in FACTS["blinds"]],
            at=(5, 2),
        )
        walls = document("wall_paths")
        check(
            "s5/wall-segments",
            [walls["counts"][k] for k in ("actors", "segments", "rejected")],
            [2, 4, 0],
        )
        check(
            "s5/walls",
            pick(walls["points"], "time_ms actor_net_guid translation"),
            [
                [5000 + 500 * i + 125 * j, 72 + 2 * i, [x, 100 * (1 + i), 0]]
                for i in range(2)
                for j, x in enumerate((0, 125, 375))
            ],
            at=(4, 2, 1),
        )
        population(
            directory("ground_volumes"),
            "items_complete items_partial rows_bare_patch_volume",
            [3, 0, 2],
        )
        patch = directory("patch_geometry")
        population(
            patch, "components components_with_cells cell_writes windows pairs", [2, 1, 3, 2, 1]
        )
        check(
            "s5/cells",
            [
                [
                    r["component_net_guid"],
                    r["history"]["windows"],
                    r["history"]["cell_writes"],
                    r["history"]["network_items"],
                    r["final"]["value"],
                    r["close_ms"],
                ]
                for r in lines(patch, "components")
            ],
            [[530, 0, 0, 0, 0, 8250], [534, 2, 3, 2, 1, 8250]],
            at=(0, 4),
        )
        smoke = directory("smoke_aim")
        population(smoke, "projectiles flight_samples zones", [1, 3, 1])
        check(
            "s5/smoke",
            pick(
                lines(smoke, "projectiles"), "actor_net_guid time_ms stop_ms close_ms zone_net_guid"
            ),
            [[88, 8000, 8300, 9400, 90]],
        )
        check(
            "s5/zone",
            pick(lines(smoke, "zones"), "actor_net_guid time_ms close_ms projectile_net_guid"),
            [[90, 9300, 10750, 88]],
        )
        trajectory(work, out, tool)


def possession(work, out, registrations, tool):
    population(registrations, "registrations controlled_pawns", [1, 1])
    (registration,) = lines(registrations, "registrations")
    proof = registration["evidence"]
    body = proof["source_body"]
    check(
        "s2/controlled",
        [
            proof["pawn_net_guid"],
            body["character_net_guid"],
            body["player_state_net_guid"],
            proof["shared_owner_net_guid"],
        ],
        [60, 40, 20, 4],
        at=(3,),
    )
    table = pq.read_table(out / "fields.parquet")
    rows = table.to_pylist()

    def damage(field):
        return [r for r in rows if r["field_name"] == "MulticastNotifyDamage_Point." + field]

    check(
        "s2/instigators",
        pick(damage("EventInstigatorPawn"), "time_ms value_i64"),
        [
            [t, id]
            for t, id in zip(
                FACTS["hit_times"], [46] * 5 + [60, 50, 40, 44, 42, 42, 42], strict=True
            )
        ],
        at=(5, 1),
    )
    check(
        "s2/fall",
        [r["time_ms"] for r in damage("DamageType") if r["value_i64"] == 507],
        [3000, 4050, 5051, 5950, 6949, 9000],
    )
    # Preserve all values and physical ordinals except for the common owner.
    # Change both the typed and packed representation so the field is valid.
    (owner,) = [r for r in rows if r["actor_net_guid"] == 60 and r["field_name"] == "Owner"]
    check(
        "s2/owner", [owner["value_i64"], owner["bit_count"], list(owner["raw_bits"])], [4, 8, [8]]
    )
    owner.update(value_i64=6, raw_bits=bytes([12]))
    mutant = work / "other-owner"
    shutil.copytree(out, mutant)
    pq.write_table(pa.Table.from_pylist(rows, schema=table.schema), mutant / "fields.parquet")
    dest = work / "unlinked"
    tool(work, "extract_effect_states", "--export-dir", mutant, "--out-dir", dest)
    population(dest, "registrations controlled_pawns", [1, 0])
    check("s2/owner-control", [e["evidence"] for e in lines(dest, "registrations")], [None])


def trajectory(work, out, tool):
    import validate_ability_array_evidence as independent

    opts = ["--compare-typed", "--require-blind-shape", "--require-routes"]
    tool(work, "validate_ability_array_evidence", out, *opts)
    table = pq.read_table(out / "fields.parquet")
    rows = table.to_pylist()

    def select(path):
        return [r for r in rows if r["field_name"] == path]

    (path,) = select(independent.PATH[1])
    forecast = independent.projectile_path(path)
    check(
        "s5/forecast",
        [[p.elapsed_seconds, list(p.location), list(p.velocity)] for p in forecast],
        FACTS["forecast"],
        at=(1, 2, 0),
    )
    flight = []
    for r in select("ReplicatedMovement"):
        if r["actor_net_guid"] == 92:
            m = json.loads(r["value_str"])
            flight.append([r["time_ms"], m["location"]["x"], m["linear_velocity"]["x"]])
    check(
        "s5/flight",
        flight,
        [[8500, 0, 800], [8750, 200, 800], [9000, 400, -800], [9250, 200, -800], [9500, 0, 0]],
        at=(2, 2),
    )
    check(
        "s5/trail",
        pick(select("TrailPosition"), "time_ms value_str"),
        [[8500, "(0,100,200)"], [9000, "(400,100,200)"]],
    )
    check(
        "s5/cues",
        pick(select("ClientPlayOneShotEffectAtLocation.248"), "time_ms value_str"),
        [[9000, "(400,100,200)"], [9500, "(0,100,200)"]],
    )
    check(
        "s5/context",
        [
            json.loads(r["value_str"])
            for r in select("ClientPlayOneShotEffectAtLocation.ObjectValues")
        ],
        [[{"tag": 220, "value": 92}]] * 2,
    )
    check(
        "s5/indicator",
        pick(select("MulticastTriggerExplodeIndicator.IndicatorLocation"), "time_ms value_str"),
        [[9000, "(401,100,200)"], [9500, "(1,100,200)"], [10000, "(0,100,200)"]],
    )
    check("s5/ricochet", pick(select("NumCollisions"), "time_ms value_i64"), [[9000, 1], [9500, 2]])
    # Change exactly one typed vector. The untouched parent and the raw child
    # bytes still agree. Require the independent CLI to detect the disagreement.
    mutated = work / "mismatched"
    shutil.copytree(out, mutated)
    (child,) = select(independent.PATH[1] + "[1].Velocity")
    child["value_str"] = "(129,0,0)"
    pq.write_table(pa.Table.from_pylist(rows, schema=table.schema), mutated / "fields.parquet")
    bad = tool(work, "validate_ability_array_evidence", mutated, *opts, fails=True)
    check("s5/typed-refusal", b"[1].Velocity: vector" in bad.stdout + bad.stderr, True)
    tool(work, "validate_ability_array_evidence", out, *opts)
