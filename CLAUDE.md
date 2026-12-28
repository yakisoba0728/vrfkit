# Working in this repository

Read [CONTRIBUTING.md](CONTRIBUTING.md) for build commands, CI, environment
variables and the pre-PR checks. Keep the installed game and replay inputs
read-only. Keep input paths, replay filenames, identifiers, exports and raw
payloads out of commits and public reports.

## Start with the contract

| Question | Reference |
|---|---|
| How do I build and run the CLI or choose a tool? | [Usage and schemas](docs/USAGE.md) |
| Which replay evidence supports a value? | [Extractable data](docs/DATA.md) and [replay evidence](docs/REPLAY_EVIDENCE.md) |
| What can a callback retain? | [Rust Reader](docs/RUST_API.md) and [gameplay API](docs/GAMEPLAY_API.md) |
| Which builds and measurements were checked? | [Build audits](docs/BUILD_VERIFICATION.md) and [reference comparison](docs/REFERENCE_COMPARISON.md) |
| Why is the implementation shaped this way? | Relevant tests, adjacent comments, [performance notes](docs/PERFORMANCE_NOTES.md) and Git history |
| Which revision contains a feature? | [Changelog](CHANGELOG.md) and [source pinning](docs/ADOPTION.md#select-and-record-the-source) |

The ten Rust crates in `crates/` implement the parser, Reader, CLI and
exporters. The workspace also includes `dev/vrf-testkit` and
`tools/extract_component_classes`. Python tools maintain type evidence,
check outputs and derive analytical views. When documentation disagrees
with code, verify the exact revision and update the affected guides together.

## Verify the value as well as the framing

- `validate` scores ReplayData blocks. A passing verdict leaves checkpoint
  coverage, type correctness and gameplay interpretation open.
- Pair failure counts with work counts. Zero decode errors can mean the
  decoder never saw an eligible row. Print zero counts explicitly and keep
  missing evidence distinguishable from a measured zero.
- Check full payload consumption, framing and applicable declarations.
  Preserve rejected windows and report the reason. Follow the existing
  contract for fatal errors, recoverable refusals and incomplete reports.
- Test a valid example and a counterexample that would expose a wrong
  decoder or a comparison that always passes. Compare independent evidence
  where possible. Check exit codes, skipped inputs and denominators.
- Treat actor channels, PlayerStates, bodies and accounts as separate
  identities. A dormant actor can wake on a different channel. A reconnect
  can replace a body. Each checkpoint has its own GUID and packet scope.

## Review changes at the right layer

Type corrections to `crates/vrf-decode/src/table.rs` go through
`tools/apply_type_corrections.py` with their evidence. The table is
maintained in the repository. Rebuild and re-export before regenerating
checksum mappings. A descriptor that never appears as a top-level
parameter can still teach a checksum. For example, check the declarations
and `crates/vrfkit/src/sink/rpc.rs` together for `LifeChangeEvents`.
See [generated files](CONTRIBUTING.md#generated-files--never-hand-edit).

The exported [structured-array children](docs/DATA.md#structured-array-children)
and optional [Rust wire observations](docs/RUST_API.md#declaration-checked-wire-values)
have separate registries. Check both when a layout changes. Preserve the main
and checkpoint counter contracts and match Python readers to actual columns.

Keep the implementation constraint beside the code. Put measurement methods,
filters and rejected alternatives in tests, commit messages or documentation.
Run `python tools/check_docs.py --fast` while editing and the full check before
submission. Checked Markdown must contain neither Hangul nor U+FFFD.
