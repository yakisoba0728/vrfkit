# Change log

## v0.11.0 · 35-build support, 28 opt-in histories, 34-category timeline & multi-language bindings

### Replay support and analysis

- Recognize 35 exact branches. The China releases 13.02, 13.04, 13.05,
  13.08, 13.09 and 13.10 join China 13.11 and 28 global releases.
  Expose branch names through `vrfkit::SUPPORTED_BRANCHES`, Python
  `supported_builds()` and Node `supportedBuilds()`. Keep the [29 measured
  catalog columns](docs/PATCH_ONBOARDING.md#build-and-scope) in their
  original order.
- Decode additional global 13.11 fields in table mode. Across 2,243
  measured replays, all 3,292,496,030 eligible payload rows had a typed
  projection and retained their original `raw_bits`.
- Support [global 13.11 Skirmish](docs/RUST_API.md#skirmish) rosters,
  round phases and resets, results, respawns and score evidence. Preserve
  player links for combat reports and kills. Handle overlapping flash
  replacements, paired blind updates and saturated smoke hits in the
  13.11 viewer.
- Add 28 [opt-in gameplay histories](docs/HISTORIES.md#independent-readers),
  including explicit global 13.11 Skirmish recognition in `match_flow`.
  Flash evidence includes Breach exit hits following
  [upstream PR #29](https://github.com/michel-giehl/ValorantReplayParser/pull/29).
- Collect selected categories in one main-stream read with
  [`gameplay::timeline::FullTimeline`](docs/HISTORIES.md#fulltimeline).
  `EventMask::ALL` retains the original 23 categories. `EXTENDED` selects
  the 11 additional categories and `EXTENDED_ALL` selects all 34.
  Use partial reads to distinguish refused categories from zero counts.
  Physical-order callbacks remain available through `gameplay::stream`.
- Add [`vrfkit timeline`](docs/USAGE.md#timeline) for selected categories
  and [`vrfkit validate --json`](docs/USAGE.md#validate) for framing
  verdicts and counts. Keep the text validation report as the default.
- Add [`vrfkit scan`](docs/USAGE.md#scan) for header-only directory
  inventories and [`vrfkit::seek`](docs/RUST_API.md#interval-seeking)
  for checkpoint-backed, inclusive time windows.
- Add [`vrfkit::analytics_export`](docs/RUST_API.md#analytics-export)
  with eight flat Parquet or CSV tables, streaming rows and `ndjson-v10`.

### Bindings and tools

- Add inspection, validation and gameplay JSON to the [browser worker](docs/BINDINGS.md#browser-worker).
  Raise the input limit to 256 MiB, output to 48 MiB and viewer events
  to 131,072. Preserve exact regional names in the browser policy.
- Extend [C ABI 1](docs/BINDINGS.md#c-abi) to 12 symbols with four
  in-memory readers. Ship `vrfkit_bytes.h` beside `vrfkit.h`. Add
  [Go, .NET and native Node.js bindings](docs/BINDINGS.md#nodejs-go-and-net).
- Add [`vrfkit.dataframes`](docs/BINDINGS.md#dataframes) for tick,
  event and match columns with optional PyArrow, Polars, pandas and
  DuckDB integration. `vrfkit_tools.dataframes` supports decoded inputs,
  explicit backend selection, bounded CLI reads and projection provenance.
- Add [mechanics and tactical analysis](docs/USAGE.md#mechanics-and-cross-event-analysis),
  signed yaw sensitivity estimates and self-contained HTML reports.
  Seven cross-event analyses cover contact latency, crossfires, Spike
  baits, utility assists, round strategies, economy impact and map control.
  Keep missing round numbers distinct from physical ordinals and exclude
  events at the end of a round's time window.
- Add a read-only MCP server over stdio and a [local agent skill](docs/AGENT_SKILL.md).
  The validation tool accepts both text and JSON reports.

### Packaging and compatibility

- Reject ambiguous Windows report and export paths, including reserved
  names and reparse points. Update MSVC linkage for C and Go consumers.
- Add a [multi-platform release workflow](docs/RELEASE.md) with checksums,
  gated registry publication and Homebrew, Scoop and Winget templates.
- Verify both C headers, the SDK wheel contents, the Node dependency
  graph and the browser contract. Refresh [notices](NOTICE.md) for
  regional support, gameplay work and the native addon.

## v0.10.0 · architecture rewrite & 100% lossless corpus coverage

This entry describes the integration scope against v0.9.0. The CLI and
manifest producer keep the 0.9.0 contract. See the
[migration notes](docs/RUST_API.md#migrating-from-v090) before upgrading
Rust consumers. Release acceptance and performance comparisons are
separate [verification gates](CONTRIBUTING.md#ci-and-release-evidence).

### Decoder and projections

- Reorganize decoding into 11 production crates with checked primitives,
  a compiled 29-build catalog, typed records and one visitor-based reader.
  Separate checkpoint state, gameplay, viewer and columnar projections.
- Preflight Oodle block and quantum extents for replay data and checkpoints,
  including bounded stored and fill writes, following
  [upstream PR #28](https://github.com/michel-giehl/ValorantReplayParser/pull/28).
- Add opt-in global 13.11 proximity-door observations on Bind, Breeze
  and Fracture plus the Ascent A Heaven window through
  [`gameplay::doors`](docs/HISTORIES.md#world-doors), following
  [upstream PR #27](https://github.com/michel-giehl/ValorantReplayParser/pull/27).
  Default CLI routes remain unchanged.
- Add `GameplayEventSink` and `stream`/`stream_path` for ordered, owned,
  redacted observations. Preserve the completed match API for final
  identity and kill attribution. Separate viewer sampling, reproducible
  gzip and staged Parquet publication.
- Add `Mode::Tables`-only lossless field projections across all 29 measured
  builds (`11.06` through `13.11` plus China `13.11`), reaching 100% typed
  payload-row coverage across the 1,126-replay verification archive
  (1,727,983,811 valid payload rows, 0 raw-only rows remaining, `raw_bits`
  preserved verbatim) with compatible downstream Python and Valplay readers.

### Applications and tools

- Expose synchronous typed callbacks through
  [`vrfkit.stream_gameplay`](docs/BINDINGS.md#python-sdk) in the native ABI3
  SDK. Keep the dedicated-worker browser ABI and eight-symbol C ABI at 1.
  Isolate pointer transfer in the standalone C library.
- Consolidate Python analytics, extraction, conversion, review and
  operations in `vrfkit_tools`. Retain 24 generated `vrfview` bridge
  adapters with provenance checks. Use closed Review v1 profiles and
  family quarantine for inspection.
- Share bounded Parquet scans across related evidence joins. Preserve
  row order, exact integer values and signed zero. Verify nested receipts
  and staged streams before directory publication.
- Generate [`routes.v1.json`](docs/PATCH_ONBOARDING.md#the-route-contract)
  from the Rust catalog for Python consumers. Patch and mode
  reports keep new proposals disabled pending review.

### Delivery

- Split hosted checks across parallel Rust, Python, browser, ABI, bridge
  and release jobs. Run bridge tests against the installed tools wheel
  and reject skipped suites. Verify the packaged Windows binary independently.
- Rebuild [notices](NOTICE.md) from a reviewed package ledger, license
  texts and locked target inventories. Add offline documentation and
  attribution checks plus a portable Markdown build. Check command flags,
  adapter contracts, binding signatures and the
  [five quick starts](README.md#five-quick-starts) against their source.
