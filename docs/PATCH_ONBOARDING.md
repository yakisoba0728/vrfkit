# Patch and mode onboarding

Start with a question about one receiver, declaration and physical stream.
Identify the exact branch, collect independent witnesses and prove where
the old interpretation stops working. A patch comparison can propose a
route for manual review. No command in this guide enables one.

## Build and scope

`vrf-data` owns the measured catalog. `BuildId` uses the complete,
case-sensitive branch. Each label below follows the literal prefix
`++Ares-Core+release-`, in coverage-column order. The 29 measured catalog
columns below each have independent evidence. The gaps have no
nearest-build fallback.

```text
11.06 11.07 11.08 11.09 11.10 11.11
12.00 12.01 12.02 12.03 12.04 12.05 12.06 12.07 12.08 12.09 12.10 12.11
13.00 13.01 13.02 13.04 13.05 13.06 13.08 13.09 13.10 13.11 china-13.11
```

`vrfkit::SUPPORTED_BRANCHES` lists 35 exact registered branches. The 28 global
branches and China 13.11 above have their own columns. Six more China
branches (13.02, 13.04, 13.05, 13.08, 13.09 and 13.10) explicitly share
the corresponding global columns. Use `BuildId::known_branch` for the
original label and `BuildId::for_branch` for the catalog column. Keep
regional provenance when recording evidence. A matching patch number
alone cannot transfer a receiver witness between regions.

| Coverage character | Mask | Admission |
| --- | ---: | --- |
| `-` | 0 | Unmeasured |
| `M` | 1 | Main ReplayData only |
| `C` | 2 | Checkpoint only |
| `B` | 3 | Both, with independent evidence |

Each column consumes two bits in a `u64`, starting at the least significant
end. The source contract preserves original declarations and precedence.
There are 21 immutable TSV files under `crates/vrf-data/data/`. Four client
tables and 16 reflection tables feed the compiler. The remaining
`reflection/tests/dormant.tsv` is a negative control. **Never activate it**,
include it in a runtime snapshot or treat a match there as a witness.
Keep all 21 files byte-for-byte unchanged.

## The route contract

`crates/vrf-data/build.rs` validates inputs and emits the catalog to Cargo's
`OUT_DIR`. Non-TSV admissions, scoped aliases and checksums remain Rust
policy. The `vrf-decode` example exports a deterministic package resource
at `vrfkit_tools/contracts/routes.v1.json`. It is a catalog of rules,
distinct from an observed replay schema. Do not parse Rust syntax from
Python or create a second handwritten catalog.

| Version 1 section | Invariant |
| --- | --- |
| `schema_version`, `builds` | Integer 1, exact ordered branches |
| `tables` | Runtime paths, hashes, headers and rows in source precedence |
| `enums`, `field_types` | CRC, property, C++ type, parent, bit width, generated and nested flags, observed unsigned codes and valid type references |
| `overlay` | Entries, handle and scoped rules, checksums, group aliases and engine object references |
| `routes` | Branch, main or checkpoint scope, route name, enabled bit, profile, group constraints, required and watched declarations |
| `component_aliases`, `expansions` | Receiver-specific matches and one coverage mask per build |
| `browser_policy`, `valplay` | Browser catalog and limits, shared conversion vectors with their own version |

A declaration identifies group, name, handle, CRC and kind. Respect
alternative groups, receiver scope and property, member, parameter or
function tables. Validate all referenced slots against the same physical
schema. Reject duplicate keys, unknown versions, incomplete matrices,
invalid widths and inconsistent scope. Never combine a property on one
actor with a matching parameter from another snapshot to admit a route.

To check regeneration, choose a fresh scratch file. The example writes
compact UTF-8 JSON with an LF directly to the specified path. This avoids
shell-dependent output encoding.

```sh
mkdir -p build
cargo +1.86.0 run --locked -q -p vrf-decode --example export_contract -- --out build/routes.v1.json
cmp build/routes.v1.json vrfkit_tools/contracts/routes.v1.json
```

The package ships the approved snapshot and `py.typed`. Verify the
installed resource from outside the checkout, without requiring Cargo.

```python
from vrfkit_tools.core.catalog import load_catalog

catalog = load_catalog()
assert len(catalog.builds) == 29
assert catalog.builds[-1] == "++Ares-Core+release-china-13.11"
```

Only the catalog owner updates the tracked snapshot, after reviewing
the generated diff. Recheck the bridge pin after any resource change.

## Compare two builds

Collect a complete baseline and candidate for the same question. Use
explicit observation JSON snapshots, complete native exports or
authorized local replays. Snapshots can contain `replay_build`, replay
version, changelist, `net_field_export_groups` and
`checkpoint_export_groups`. Do not substitute `routes.v1.json` for a
recording. A header alone leaves declaration and payload checks open.

```sh
vrfkit-tools patch onboard --baseline before.json --target after.json --format both --out comparison
vrfkit-tools patch onboard --baseline earlier --target later --out proposal.json
vrfkit-tools patch onboard --baseline a.vrf --target b.vrf --vrfkit target/release/vrfkit
```

For exports and replays install the [Parquet extra](USAGE.md#python-commands).
For replays supply a trusted native executable built with `export` enabled.
Adjust the example path if `CARGO_TARGET_DIR` is set. Comparison runs
redacted inspection and a temporary serial checkpoint export. If export
fails after inspection, the comparison can retain header evidence with
`export_unavailable` and missing declarations. Keep diagnostics local.

Read `header_changes`, `groups`, handle `changes`, `new_unparsed`,
`enum_codes` and the reasons under `routes` before examining `scaffold`.
A changed CRC or shifted handle deserves its own investigation. `UNOBSERVED` means the
required complete witness is missing. `HOLD` blocks an unsupported or
ambiguous inference. `READY` is a route-level cross-check. Even on exit 0,
the overall `decision` stays `HOLD`, `scaffold.admit` is false and newly
proposed routes have `enabled: false`. An unknown branch or unavailable
catalog cannot prove readiness.

When comparing reports across tool versions, check the catalog revision
and route names first. A changed set of routes can change verdict totals
and the transition's `report_sha256` even when the underlying declaration
counts agree. The reporter replaces unknown or private labels with stable
`ref-` tags. Compare them locally and keep the original evidence private.

Use this deliberately empty comparison as a negative control.

```python
from vrfkit_tools.ops import compare_patch

def observation(label):
    return {
        "replay_build": "++Ares-Core+release-" + label,
        "net_field_export_groups": [],
        "checkpoint_export_groups": [],
    }

report = compare_patch(observation("13.10"), observation("13.11"))
assert report["decision"] == "HOLD"
assert report["scaffold"]["admit"] is False
```

## Measure drift

```sh
vrfkit-tools patch drift before.json after.json --jobs 2 --progress --out matrix.json
vrfkit-tools patch drift observations --vrfkit target/release/vrfkit --require-historical --format both --out history
```

Supply at least two distinct comparable releases. Name JSON snapshots
explicitly. Directory discovery stops at exports, skips generated and
linked entries, and can find replay files recursively. `--jobs` accepts
1 through 4, default 1. Progress is separate from the report.

Compare adjacent observed builds within each region and matching
global/regional versions. Retain missing historical branches and
unobserved routes. `--require-historical` requires complete main-stream
and checkpoint evidence for each of the 29 independently measured
branches. The six additional regional keys in the 35-branch registry
share columns and cannot replace a missing historical witness. More
samples can establish coverage but cannot assemble one logical witness
from incompatible schemas.

## Inspect and verify modes

```sh
vrfkit-tools mode inspect saved --expect Bomb --require-checkpoints
vrfkit-tools mode verify dossier.json
```

`mode inspect` reads an export and checks an observed `Bomb` or `Swiftplay`
profile at its measured build. Verify the game state, package link,
sparse writes and the separate population counts. Use `--expect` to require
the observed mode and `--require-checkpoints` to require saved evidence.
Each checkpoint member must agree with its parent group's `path_name_index`,
including groups outside the mode's selected paths. A mismatch produces
`checkpoint_index_conflict` in a patch audit and a declaration refusal in mode inspection.
A refusal returns 1. Successful inspection reports `profile_enabled` as
false because inspection leaves the active rules unchanged.

The [Rust gameplay reader](RUST_API.md#skirmish) also recognizes global
13.11 Skirmish rounds, rosters and score evidence. The Python mode
inspection profiles below cover only Bomb and Swiftplay. A Skirmish
dossier still goes through the independent `mode verify` checks.

- `Bomb` covers 28 catalog builds, all except 13.09.
- `Swiftplay` covers 11.06, 13.01, 13.02, 13.04, 13.05, 13.09, 13.10,
  13.11 and china-13.11.

`mode verify` accepts an uncompressed JSON dossier of at most 64 MiB.
Its top-level fields are `schema` (integer 1), `candidate` and `captures`.
Candidate names are `Team Deathmatch`, `Deathmatch`, `Skirmish`,
`Escalation` and `Custom`. Each capture supplies `role`, `provenance`,
`inventory` and `streams`. Use three independent captures.

1. **Discovery** establishes declarations, code domains, units, clocks
   and lifetimes by physical stream. Record trusted observer or official
   evidence and the exact build, region, ruleset, variant and settings.
2. **Holdout** tests the same cohort independently. Do not reuse the
   discovery trace. Require witnessed layouts, checkpoint coverage and
   exact Rust/Python agreement on windows, outcomes and refusal counters.
3. **Control** challenges the interpretation against a known profile.
   A custom game also needs a matched standard comparison with the same
   map and units. Record the effect of a modifier.

Check main and each indexed checkpoint against the inventory. Seek
mode-specific evidence such as respawns and score transitions, simultaneous
events, warmup resets, explicit zeros, weapon advances and finish conditions.
Preserve raw truth separately from the interpreted outcomes. Missing
witnesses or parity errors must refuse the profile. On success the status
is `ready_for_review` and `profile_enabled` stays false.

## Negative controls before review

For each candidate include a known positive witness and the following
single-change refusals. The mode verifier challenges a witnessed score
window independently, in addition to checking both readers' refusal counts.

| Mutation | What must fail |
| --- | --- |
| `wrong_build`, `neighbor_handle` | Regional, build or adjacent-slot substitution |
| `changed_crc`, `wrong_receiver` | Same spelling with an incompatible checksum or receiver |
| `stale_actor` | Reference after the actor lifetime ended |
| `array_shape` | Incompatible array structure |
| `omitted_value`, `truncated_body` | Missing argument or incomplete wire evidence |

Also test a checkpoint-only witness on main, a mismatched function table,
an unseen enum code, explicit false versus absence and the dormant fixture.
Run the relevant Rust contracts and Python intake tests, check unchanged
native outputs and inspect new raw fallback counts. Keep private paths,
recordings, identities, generated proposals and evidence dossiers outside
version control. Submit only minimal synthetic tests and reviewed
aggregate findings. See [Contributing](../CONTRIBUTING.md) for release gates.
