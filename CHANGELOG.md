# Change log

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
  [`gameplay::doors`](docs/RUST_API.md#world-doors), following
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
  [`vrfkit.stream_gameplay`](docs/RUST_API.md#python-sdk) in the native ABI3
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
