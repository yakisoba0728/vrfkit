# Command guide

Start in a checkout with Rust 1.86.0. These commands use an authorized local
input named `match.vrf`. Keep inputs unchanged and choose fresh destinations
in a private working directory. Avoid posting raw terminal output.

```sh
cargo +1.86.0 install --locked --path crates/vrfkit
vrfkit --version
vrfkit inspect --json --redact-identifiers -- match.vrf
vrfkit validate --redact-identifiers -- match.vrf
vrfkit gameplay --json -- match.vrf > gameplay.json
```

Check each exit status. A shell redirection can create an empty file even
when the command fails. For a finished report, start with [gameplay](#gameplay).
To see events before the read finishes, use [Rust streaming](RUST_API.md#subscribe-to-gameplay)
or [Python callbacks](BINDINGS.md#sdk-signatures).
For tables and tools, jump to [export](#export) or [Python commands](#python-commands).

## Native CLI

The default binary provides eight commands. A build with
`--no-default-features` retains `scan`, `inspect`, `validate`, `diag`,
`gameplay` and `timeline`. Earlier binaries with seven commands omit
`timeline` and offer only text output for `validate`.
Use `vrfkit help`, `vrfkit --help` or `-h` for the complete command list.
`--help`, `-h`, `--version` and `-V` also work after a subcommand, before
the argument separator. Each command displays the same help.
Supply one UTF-8 file path, except for `scan`, which takes an optional
directory. Options may surround the path, each at most once.
Use `--key=value` or `--key value` for options taking a value. A standalone
`--` ends option parsing, even when the filename begins with a dash.

### scan

```sh
vrfkit scan --redact
vrfkit scan --recursive --json --redact -- . > inventory.json
```

List regular `.vrf` files in path order without decompressing replay data.
The default directory is `%LOCALAPPDATA%\VALORANT\Saved\Demos` on Windows
and the current directory elsewhere. `--recursive` includes subdirectories.
`--redact` replaces paths with indices and suppresses unrecognized map
names and branch strings outside the release naming pattern. A branch
that matches the pattern can still be absent from the registry.

The text table marks compression and encryption with `CE`. `H/D/C/E/U`
counts headers, ReplayData, checkpoints, events and unknown chunks.
Use `--json` for a version 1 object with a `files` array. Check each row's
`status` and `compatibility`. A malformed input can leave an `invalid` row
in a successful scan. A supported header still needs [validation](#validate).

### inspect

```sh
vrfkit inspect --redact-identifiers -- match.vrf
vrfkit inspect --redact-identifiers --json -- match.vrf > header.json
```

Read replay information, header, version branch and chunk inventory without
decoding gameplay. Text is the default. `--json` emits a document to stdout.
Redaction hides the friendly name, timestamp and session identifier.
The CLI keeps the input branch and platform even for an unknown build.
Treat these strings as untrusted and keep raw reports local.

#### Redacted inspection by API

The value of `header.replay_version.branch` depends on the reader.
The [35 registered branches](PATCH_ONBOARDING.md#build-and-scope)
include regional names that share a measured column.

| Redacted call | Registered branch | Unregistered branch |
| --- | --- | --- |
| CLI `inspect --json --redact-identifiers` | Input string | Input string |
| Python SDK `inspect` or `inspect_json` (default) | Exact registered name | `None` in Python, `null` in JSON |
| WASM `inspect_vrf_json` | Exact registered name | `null` with `supported: false` |
| Node `inspectPath` or `inspectBytes`, including sync forms (default) | `null` | `null` |
| C `vrfkit_inspect_path` or `vrfkit_inspect_bytes` with redaction set to `true` | `null` | `null` |

Go and .NET follow the C rule. Pass `true` in Go. .NET defaults to
redaction. Use [scan](#scan) for a directory inventory and
[validate](#validate) for framing. Each command filters different fields.

### validate

```sh
vrfkit validate --redact-identifiers -- match.vrf
vrfkit validate --json -- match.vrf > validation.json
```

Check main ReplayData content framing. The command counts and skips
checkpoints. `--diagnostics` provides private malformed or skipped event
context and conflicts with `--redact-identifiers`. The latter suppresses
paths, branch and detailed event text.

Use `--json` for a compact schema version 1 report without private
identifiers. It can be combined with `--redact-identifiers` and conflicts
with `--diagnostics`. Check `verdict` and `exit_code` before interpreting
the counts. In this JSON, `content_blocks` includes deletions and
`total_blocks` counts only the classified blocks used as the denominator
for `passed_blocks`. A failed verdict can still have a full block score.

If no block was classified as RepLayout or ClassNetCache, the verdict
is `no_content_blocks` (exit 2), even with counted losses. Otherwise the
verdict fails (exit 1) for lost blocks, malformed packets, unfinished
partial chains, channel or partial resource limits, bunch header failures,
bunches on unopened channels, package map exports or unread ReplayData
bytes. A pass covers framing only. Rejected completed partials, preserved
unresolved payloads and typed decoding errors may still appear in the
evidence. See [exit codes](#exit-codes).

### diag

```sh
vrfkit diag --redact-identifiers -- match.vrf
vrfkit diag --redact-identifiers --json diagnostic.json -- match.vrf
```

Walk the main stream **and all checkpoints**. Emit bounded JSON counters
by failure kind and cause, group, function count and handle. There are no
Parquet tables. Here `--json` takes an output path. Without it, JSON goes
to stdout. `--include-payloads` retains bounded raw samples and conflicts
with `--redact-identifiers`. Use redaction to suppress paths, branch and
raw samples.

### gameplay

```sh
vrfkit gameplay -- match.vrf
vrfkit gameplay --json -- match.vrf > gameplay.json
```

Text gives a quick summary. JSON v1 supplies replay-local player references,
played rounds, unplayed awards, spike custody, native deaths, kill evidence
and reward updates from the main stream. Names and account identifiers are
omitted. The build and timing remain. Treat an apparently anonymous
sequence as potentially recognizable.

For [Skirmish on global 13.11](RUST_API.md#skirmish), use the same
commands. The reader recognizes the mode from the replay. Check round
results and player links before counting kills across respawns. Leave
missing Spike or economy observations unresolved.

1. Check `schema_version`, `replay_build` and `coverage.block_verdict`.
2. Read `partial_rows`, `decode_errors`, `unknown_events` and
   `skipped_checkpoints` under `coverage` alongside the result.
3. Compare `coverage.kill_data_supported` and `coverage.kill_data_parents`
   before reasoning about `counts.matched`. Unsupported, supported with no
   observations and observed with no match are different outcomes.
4. Use `counts.played` for played-round totals. Keep `counts.awarded`
   separate. Preserve unknown carriers and unmatched deaths. The gameplay
   command omits [world doors](HISTORIES.md#world-doors).

### timeline

```sh
vrfkit timeline --json --categories footsteps,firing,damage -- match.vrf > encounters.json
vrfkit timeline --json --categories regions,doors --partial -- match.vrf > positions.json
```

Both `--json` and `--categories` are required. Choose distinct names
separated by commas, or use one preset. `all` retains the original 23
categories and JSON schema version 1. `everything` selects all 34.
Selecting any of the 11 additional categories produces schema version 2.
See [histories and masks](HISTORIES.md#fulltimeline) for the full list,
ordering and coverage. The command reads the main stream once and
skips checkpoints.

By default a category refusal fails the read. With `--partial`, the
command names refused categories on standard error and writes completed
categories to standard output. Keep the diagnostics with the JSON.
A missing count indicates an omitted category. An explicit zero means
the collector observed no rows in a completed category.

### vrfview

```sh
vrfkit vrfview --out viewer.json -- match.vrf
vrfkit vrfview --sample-hz 0 --out distinct.json -- match.vrf
vrfkit vrfview --sample-hz 12 --gzip --out viewer.json.gz -- match.vrf
```

Produce a redacted vrfview v1 timeline for a 2D viewer. The default is
12 Hz. Use integer rates 1 through 1000 Hz or 0 to keep every distinct
timestamp. Duplicate timestamps can still collapse at 0. Movement is
sampled separately for each player. Preserve resets and forced samples
when comparing tracks.

Plain output is UTF-8 JSON ending in LF. Only `--gzip` chooses compression,
regardless of suffix. The reproducible gzip stream encloses the same JSON
and LF. Gzip to a terminal is refused. Without `--out` the destination is
stdout. With it, output is staged and published as a new file. `--force`
requires `--out` and permits replacement of a regular file. Replays and
symbolic links are protected.

### export

```sh
vrfkit export --out main -- match.vrf
vrfkit export --out saved --checkpoints --low-resource --progress --cancel-file stop.flag -- match.vrf
```

`--out DIR` is required. Native export uses Arrow schemas, bounded Parquet
writers with Zstandard compression and a `manifest.json` containing schema,
producer and coverage evidence. **Exports can contain identifiers and raw
payloads.** Use them only in an authorized local environment.

| Scope | Parquet table stems |
| --- | --- |
| Main | `fields`, `movement`, `actors`, `net_guids`, `events`, `partials` |
| With `--checkpoints` | `checkpoint_fields`, `checkpoint_actors`, `checkpoint_net_guids`, `checkpoint_blocks`, `checkpoint_guid_entries`, `checkpoint_export_groups`, `checkpoint_export_fields` |

Each stem ends in `.parquet` on disk. Enabling checkpoints keeps the first
five main tables unchanged. Any checkpoint rejections follow the main
`partials` rows. Treat each snapshot as a separate population even when
numeric actor or field references coincide.

Use `--low-resource` for serial work, `--progress` for extra stderr progress and
`--cancel-file PATH` to stop before publication when that file appears.
Even without progress, stderr can include the source path and branch.
The destination may be new, empty or contain only recognized export
output. Foreign entries, links, aliases and redirected destinations are
refused. Publication follows writer close, cancellation and destination
checks. Check the process status before consuming a manifest.

On Windows, choose ordinary file and directory names without trailing
dots or spaces, reserved devices or alternate data streams. Keep reparse
points out of output paths. For eight flat gameplay tables in CSV or
Parquet, or a line-oriented `ndjson-v10` stream, use the separate Rust
[analytics export](RUST_API.md#analytics-export).

## Python commands

The `vrfkit-tools` distribution imports as `vrfkit_tools`. It is separate
from the native [`vrfkit-py` SDK](BINDINGS.md#python-sdk). Use Python 3.11+
in a virtual environment. Run the first command directly from a checkout.
For a console script install `.` or install the Parquet extra once for
columnar readers, extraction and conversion. If this checkout also hosts
the generated adapters, follow the [bridge installation](../CONTRIBUTING.md#bridge-installation)
instead of building the package in place.

```sh
python3 -B -S -m vrfkit_tools --help
python -m pip install ".[parquet]"
vrfkit-tools --help
```

From the checkout you can substitute `python -m vrfkit_tools` for the
console script. Use this module form for maintenance, smoke tests and
release packaging. These commands find repository files relative to the
imported package. An installed wheel lacks the checkout's manifests.
Append `-h` or `--help` to any route to see accepted values.
The examples with `-S` run from the checkout without site-packages. Omit
`-S` when you need installed packages. The tools import Arrow and NumPy
only as needed. Inputs are local files or report directories. Never pass
an untrusted path as a native executable or bridge tools directory.

### Analytics

```sh
vrfkit-tools aggregate --gameplay-json gameplay.json --role attack --metrics win,plant --output pooled.json
vrfkit-tools tactical --gameplay-json gameplay.json --format both --output tactics
vrfkit-tools card gameplay.json --format html --lang ko --output card.html
vrfkit-tools export-formats --gameplay-json gameplay.json --format sqlite --output rounds.sqlite
vrfkit-tools diff gameplay.json candidate.json --kind gameplay --format json
vrfkit-tools map viewer.json --bin-cm 200 --top-k 5 --format both --output locations
vrfkit-tools session --gameplay-json gameplay.json --lang en --csv --ndjson --output session
```

| Route | What to supply and how to interpret it |
| --- | --- |
| `aggregate` | Repeat `--gameplay-json FILE` or `--match-report DIR` within one source kind. Use a new `--output` file. `--role` defaults to `both`. Choose `attack` or `defense` for `--format compare` (default format `aggregate`). Set `--team 1=Blue` or `1=Red` once per input index to select a perspective. `--duplicates` defaults to `collapse`, or use `error`. Select compatible `--metrics` as described below. |
| `tactical` | Combine repeated `--gameplay-json FILE` and `--match-report DIR` in input order. `--output` is required. Choose `--format json` (default), `markdown` or `both`. The last writes `.json` and `.md`. |
| `card` | Supply one gameplay file, report directory or `-` for stdin, either positionally or via `--input`. Choose `--lang en` (default) or `ko` and `--format markdown` (default), `html`, `ansi` or `json`. Omit `--output` for stdout. |
| `export-formats` | Repeat either `--gameplay-json FILE` or `--match-report DIR`. Choose `--format csv` or `ndjson` with an `--output` directory, or `sqlite` with a database path. SQLite adds `v_player_kda`, `v_site_outcomes` and `v_round_summary`. |
| `diff` | Give baseline and candidate paths. Choose `--kind gameplay`, `vrfview` or `match-report`, or use detection. `--pos-tol-cm` and `--time-tol-ms` default to zero. Use `--format text` (default), `markdown` or `json` and optionally `--output`. A difference returns 1. |
| `map` | Give spatial inputs for one level. `--map` declares a common level for unnamed inputs. Select `--side attack` or `defense` and `--round-phase buy`, `live`, `post`, `pre-plant` or `post-plant`. Defaults are `--bin-cm 200`, `--top-k 5`, `--format json`. Choose `svg` or `both` for graphics. The latter requires an `--output` stem. |
| `session` | Choose positional inputs or repeated `--gameplay-json` and `--match-report` flags. Repeat `--baseline` to supply prior evidence. If using `--economy` or `--map`, give one value per input. `--lang en` (default) or `ko`, `--csv` and `--ndjson` control a fresh `--output` (`-o`) directory with cards, comparisons, tables and a manifest. |

`aggregate` pools by exact build and role. Pass a comma-separated list
to `--metrics`. Attack supports `win`, `plant` and `post_plant`. Defense
supports `win`, `retake` and `half`. Omit the flag for all applicable
metrics. Check the denominator and withheld count before comparing rates.

For example, two witnessed successful retakes out of three eligible attempts
yield 2/3. A fourth round with an unresolved plant must be reported as
unresolved. It cannot turn that rate into 2/4. With no eligible attempts,
withhold the rate. `aggregate` accepts up to 4,096 inputs, 64 MiB per document
and 16 MiB per record. Each supplied input has its own 8 GiB limit. For a
report directory, all its required files count toward that limit together.

`tactical` verifies the report receipt, match summary, rounds, contacts and
trades. It ignores separate economy and plant files. Sessions and table
exports read those optional files and reject competing economy sources.

#### Mechanics and cross-event analysis

Use `gameplay.json` from [gameplay](#gameplay) for tactical associations.
For mechanics and offline HTML, install the Parquet extra and create
the `main` directory with [export](#export). Open the result locally.

```python
import json
from pathlib import Path
from vrfkit_tools.analytics import analyze_match, tactics
from vrfkit_tools.report.html_report import html_report

gameplay = json.loads(Path("gameplay.json").read_text(encoding="utf-8"))
associations = tactics.analyze_match_tactics(gameplay)
mechanics = analyze_match("main")
with open("review.html", "x", encoding="utf-8") as output:
    output.write(html_report("main"))
```

For a completed `match-report` directory, pass its path to
`analyze_match`. For tactical associations, load the directory with
`vrfkit_tools.analytics.load_match` and pass the returned match to
`tactics.analyze_match_tactics`. Use the full export for movement and
aim measurements.
`vrfkit_tools.analytics.estimate_sensitivity` accepts signed per-tick yaw
deltas in degrees. A sparse input can leave an estimate unresolved.

The `tactics` module analyzes contact latency, crossfires, Spike baits,
utility assists, round strategies, economy impact and map control. Supply
timed observations for each question. A gameplay summary alone can lack
positions, directed shots or visibility intervals. Keep missing rates
null and treat associations as evidence to review, without inferring intent.
Tactical reports preserve physical round order and leave missing round
numbers null. A top-level event without a declared round needs a unique
time window. The opening instant belongs to the round and the closing
instant falls outside it.
For direct replay queries see [DataFrames](BINDINGS.md#dataframes).

#### Local MCP server

On POSIX systems with descriptor paths, set `ROOT` to an approved input
directory and `VRFKIT` to the trusted CLI's absolute path. Run from a
checkout outside that directory. Reserve standard input and output for
the client's JSON-RPC messages.

```sh
python3 -B -S -W error -m vrfkit_tools.mcp_server --root "$ROOT" --vrfkit-bin "$VRFKIT"
```

The server takes a directory snapshot at startup. `vrf_list_replays`
pages through that snapshot. Restart the server and list the new slots
to see files added later. The [agent guide](AGENT_SKILL.md) covers
initialization, read-only tools, input limits and privacy. Keep paths
and raw diagnostics out of chat.

`vrf_validate` returns `verdict`, `total_blocks`, `scored_blocks` and
`passed_blocks` for a recognized [oracle result](#validate). The server
accepts either a JSON object or the text report and checks the verdict
against the process exit code. The MCP field `total_blocks` includes
deletions and corresponds to `content_blocks` in CLI JSON. The MCP
field `scored_blocks` corresponds to the CLI JSON field `total_blocks`.
Other replay losses can still cause a failed verdict when all scored
blocks pass.

### Extraction, conversion and batch work

Use a complete export directory. For `extract`, `match-report`, `jsonl`
and `valplay`, supply the export positionally or with `--export` or
`--export-dir`. Specify a destination with `--out`, `-o`, `--output` or
`--out-dir`. Only `valplay` can omit it. Keep these outputs private.

```sh
vrfkit-tools extract rounds main --out rounds.parquet
vrfkit-tools match-report main --out report --cancel-file stop.flag
vrfkit-tools jsonl main --table events --out events.jsonl
vrfkit-tools valplay main --out valplay
cargo +1.86.0 build --locked --release -p vrfkit
vrfkit-tools export-replays --exe target/release/vrfkit --corpus inputs --out batch --checkpoints
```

| Route | Use |
| --- | --- |
| `extract` | Give a view name first or use `--view NAME`. Hyphens work in place of underscores. For `active_effects`, `--tracks PATH` adds a second Parquet table. Use `--strict` with `spike_carrier`, `--with-directions` with `wall_paths`, `--with-beeps` with `spike_interactions` or `--recover-unresolved` with `map_targeting`. The last needs checkpoint fields. Only the six views listed below accept `--with-checkpoints`. |
| `match-report` | Build a directory with joined evidence and a receipt. Use `--cancel-file PATH` to stop before publication if that file exists. Check for success before using the result. Incomplete evidence can leave a receipt without `match.json`. |
| `jsonl` | Convert a flat `--table` (default `fields`, optional `.parquet` suffix) to reversible JSON Lines. Supply exact `--columns` in output order and a positive `--batch-size` (default 4096 rows). The first object gives the `vrfkit.parquet-jsonl` version 1 descriptor. Subsequent objects contain row `values` with binary data in hex. |
| `valplay` | Create a Valplay v2 bundle with `manifest.json`, `events.ndjson` and `movement.ndjson`. Pass `--verbose` (`-v`) for progress. The default folder under `out/valplay_bundle` beside the package can reveal a source filename. Only an existing bundle for the same source may be replaced. |
| `export-replays` | Supply `--exe`, a top-level `--corpus` directory and separate `--out` root. `--checkpoints` and `--low-resource` forward native options. The batch verifies receipts before reusing unchanged results. `--watch SECONDS` rescans at intervals of at least five seconds. Interrupt to cancel. |

Valplay writes both NDJSON streams with LF line endings on every platform,
including Windows. Earlier Windows exports used CRLF for `movement.ndjson`.
Normalize those movement line endings before comparing bytes or hashes.

The `extract` command offers 24 views. The viewer runs 18 of them and
imports six additional [typed adapters](REVIEW_V1.md#bridge-adapters).
The six CLI-only views are `ability_stats`, `combat`, `economy`,
`kill_ledger`, `round_participants` and `round_rewards`.

| Output | View names |
| --- | --- |
| Parquet | `rounds`, `spike_carrier`, `active_effects`, `damage_events`, `round_rewards` |
| JSON | `map_targeting`, `spike_interactions`, `wall_paths`, `match_observations`, `ability_stats`, `economy`, `kill_ledger` |
| Directory | `engagements`, `ability_resources`, `lives`, `firing`, `blinds`, `ultimate_balance`, `combat`, `round_participants` |
| Directory requiring checkpoint fields | `armor`, `patch_geometry`, `ground_volumes`, `cellular_patches` |

Use an export built with `--checkpoints` for checkpoint evidence.
`--with-checkpoints` opts in for `ability_resources`, `blinds`, `lives`,
`match_observations`, `round_participants` and `ultimate_balance`.

`kill_ledger` always needs checkpoint tables. It distinguishes checkpoint
witnesses from main observations and requires measured KillData declarations.
Of the 29 sampled builds, 12.10, 12.11 and 13.00 fall outside the 26-build
KillData set. The command returns 1 and publishes no ledger for those builds.

Strict spike custody requires the build, actor, owner and inventory
declarations to agree with the observed writes.

The corresponding Python entry points are `vrfkit_tools.extract.write_view`,
`extract.match_report`, `convert.export_jsonl`, `convert.valplay_bundle`
and `ops.export_replays` under the same package. Use explicit keyword
destinations and preserve receipts when moving results. For directory
views, check that `input_sha256_before` and `input_sha256_after` agree.
Verify each stream against `output_sha256`, even when the stream has no
rows. A matching hash proves the bytes agree with that receipt. Check
the exit status and rejection counts separately.

### Review, patch and mode

```sh
vrfkit-tools review viewer.json --profile AUTO --round-trip
vrfkit-tools review enriched.json --profile V1_20_BRIDGE --require-review
vrfkit-tools review enriched.json --inspect
vrfkit-tools review saved --check-exports main --tools tools --round-trip
vrfkit-tools patch onboard --baseline before.json --target after.json --out proposal.json
vrfkit-tools patch drift before.json after.json --jobs 2 --format both --out drift
vrfkit-tools mode inspect saved --expect Bomb --require-checkpoints
vrfkit-tools mode verify dossier.json
```

| Route | Use |
| --- | --- |
| `review` | Supply a viewer bundle, or gameplay JSON for text projection. Choose `--profile AUTO` (default), `V1_16` or `V1_20_BRIDGE`. Use `--require-review` to reject an absent review or `--round-trip` to check serialization. `--inspect` quarantines damaged families. `--gameplay-text` projects supported text. For producer checks pair `--core FILE` with `--main-only FILE`. To rebuild controls, supply a checkpoint export as the input and `--check-exports MAIN_DIR` with optional trusted `--tools DIR` (`--tools-dir`). |
| `patch onboard` | Compare `--baseline` and `--target` evidence snapshots, export directories or replays. Supply `--vrfkit EXE` for replays. Select `--format` and optional `--out` as described below. |
| `patch drift` | Group inputs by branch. Set `--jobs` from 1 (default) to 4, `--progress` for stderr updates or `--require-historical` for the historical comparison. Replay inputs need `--vrfkit EXE`. Choose `--format` and `--out` as for onboarding. |
| `mode inspect` | Examine an export. Use `--expect Bomb` or `--expect Swiftplay` to constrain the observed mode and `--require-checkpoints` to demand checkpoint evidence. |
| `mode verify` | Check a dossier of discovery, holdout and control traces. Even a successful proposal stays disabled. |

For [Review v1](REVIEW_V1.md), choose only one of inspection, text
projection, paired producer controls or export checks. The first two
exclude both `--require-review` and `--round-trip`. Only export checks
accept a tools directory and require the pinned bridge.

Both [patch commands](PATCH_ONBOARDING.md) support `--format json`
(default) or `markdown` on stdout or in `--out FILE`. Use `--format both`
with `--out STEM` to create `STEM.json` and `STEM.md`.

### Maintenance and delivery

Use these commands from a checkout. Regeneration writes tracked outputs.
Review the changes and refresh adapters last after edits to package sources
or the route snapshot.

```sh
python3 -B -S -m vrfkit_tools docs check
python3 -B -S -m vrfkit_tools docs build --out build/manual
python3 -B -S -m vrfkit_tools notices check --trees
python3 -B -S -m vrfkit_tools audit ascii
python3 -B -S -m vrfkit_tools audit privacy
python3 -B -S -m vrfkit_tools audit graph
python3 -B -S -m vrfkit_tools audit licenses
python3 -B -S -m vrfkit_tools audit shims --check
```

| Route | Contract |
| --- | --- |
| `docs check` | Check the Markdown inventory, history and ABI counts, privacy, code fences and reviewed notices offline. Link and anchor checks include crate and binding READMEs. `--integrated` also requires the complete tool routes, adapters, catalog, C headers and Python stubs, then [checks examples with native tools](../CONTRIBUTING.md#verification). |
| `docs build` | Run the same checks, optionally with `--integrated`, and stage a portable Markdown copy in a new `--out DIR`. Default `build/docs`. |
| `notices check` | Check review pins, lock identities, recorded target graphs and `NOTICE.md`. Add `--trees` for a locked Cargo comparison. `--artifact PATH` accepts a directory containing `LICENSE` and `NOTICE.md`, a Windows ZIP, an SDK wheel or a browser tarball. Use `release verify` for a local Linux CLI archive from `release create`. |
| `notices generate` | Refresh the recorded target graphs and root notice after review. `--bundle DIR` instead copies the current verified `LICENSE` and `NOTICE.md` into a new directory. See the [review ledger](../dev/licenses/README.md). |
| `audit ascii` | Check authored Rust source for non-ASCII bytes. |
| `audit privacy` | Scan indexed paths and content for private data. |
| `audit graph` | Audit crate dependencies, targets and the C boundary. |
| `audit licenses` | Check the six Cargo resolutions, immutable inputs and native attribution. |
| `audit shims` | Choose `--check` to detect drift or `--write` to regenerate the 24 adapters. |
| `smoke cli` | Use `--exe EXE` to check a built CLI. |
| `smoke public` | Use `--exe EXE` for the digest-pinned public fixture. `--all-builds` adds the other public cases, `--interop` checks columnar and review consumers, `--ci-output` appends the 12 Hz viewer hash to `GITHUB_OUTPUT`. This command downloads public test input. |
| `smoke corpus` | Provide `--exe EXE --corpus INPUTS --work-dir SCRATCH --output REPORT`. Use new destinations. Repeat `--corpus` if needed. Set positive `--jobs` (default 4) and `--executor thread` (default) or `process` (at most 61 jobs on Windows). Optional `--parser-commit` takes 40 hex digits. `--strict-guid-case` tightens GUID checks and `--evidence FILE` supplies type evidence. Keep the work directory and report private. |

### Release packages

For **final GitHub Release downloads**, check `SHA256SUMS.txt` against
the approved workflow summary and verify the downloaded files as shown
in the [release guide](RELEASE.md#verify-the-github-release).

`vrfkit_tools release verify` checks **local producer archives** made by
`release create`. It requires the original four entries, including
`build-info.json`. Final CLI archives include a README and have a
different layout, even when the filenames match.

From the checkout, set `TAG`, `COMMIT` and `EXE` for the Windows build.
Before the verification command, set `DIGEST` to the archive SHA-256
provided by the producer.

```sh
python3 -B -S -m vrfkit_tools release version
python3 -B -S -m vrfkit_tools release create --tag "$TAG" --commit "$COMMIT" --exe "$EXE" --directory dist/windows
python3 -B -S -m vrfkit_tools release verify --tag "$TAG" --commit "$COMMIT" --directory dist/windows --expected-sha256 "$DIGEST"
```

| Route | Contract |
| --- | --- |
| `release version` | Print the workspace version. |
| `release create` | Supply a matching v-prefixed `--tag`, full lowercase Git revision for `--commit`, built `--exe` and new `--directory`. Choose `--target` and `--format` as below. The command writes an archive and SHA-256 sidecar. |
| `release verify` | Use the same `--tag`, `--commit`, `--directory`, `--target` and `--format`. Pass `--expected-sha256` from a trusted channel for independent verification. On a matching host, `--smoke` runs the verified CLI. Either `--public` (download pinned 12.10) or `--replay FILE` (a digest-checked public input) also runs the CLI. |

The default `x86_64-pc-windows-msvc` target supports only `zip`, with
`vrfkit.exe`, `LICENSE`, `NOTICE.md` and `build-info.json`. For Linux use
`--target x86_64-unknown-linux-gnu` with `tar.gz` (default) or `zip`.
Verify before extraction. Both operations keep the archive local.

## Exit codes

| Program | Status | Meaning |
| --- | --- | --- |
| Native CLI | 0 | Command succeeded. For `validate` the classified content passed. |
| Native CLI | 1 | Command, option, input or output error, or a counted validation failure. |
| Native CLI | 2 | `validate` found no classified content blocks, or the process could not read an argument as UTF-8. |
| Python tools | 0 | Success. Inspect warning lists, held proposals and coverage separately. |
| Python tools | 1 | Failed check or refusal, changed `diff`, failed or empty batch, or an extraction or conversion failure. Some views report problems even after publishing output. |
| Python tools | 2 | Invalid arguments, incompatible scope or invalid input or destination. `diff` maps comparison errors here, including unreadable inputs. |
| Python tools | 3 | Invalid, changed or conflicting evidence. `aggregate` maps input and duplicate conflicts here while keeping usage errors at 2. |
| Python tools | 4 | I/O failures and resource limits reaching the shared error handler, including `aggregate` limits. |
| `export-replays` | 130 | Interrupted or cancelled batch. |

A failed comparison, an unavailable observation and a measured zero carry
different meanings. Record the status and the coverage together.
