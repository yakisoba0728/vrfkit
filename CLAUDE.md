# Working on vrfkit

Read [AGENTS.md](AGENTS.md) for the canonical ownership map, invariants
and test matrix. Use the [AI guide](docs/AI_GUIDE.md) to choose between
a finished match, a subscription and record-level evidence.

- Preserve the CLI and wire contracts. Keep the project license, vendored
  decoder and 21 empirical TSV files unchanged. The dormant reflection
  fixture stays outside runtime data.
- Forbid unsafe code in authored Rust targets. Only the standalone C
  library root owns the 12-export C ABI 1 boundary (8 base functions and
  4 byte readers). Use ASCII Rust and LF.
- Work within the assigned paths and use a separate Cargo target directory.
  Keep real recordings, identities, paths and private results out of Git
  and shared messages. Use synthetic fixtures.
- Distinguish missing evidence from a measured zero. Commit derived results
  only after successful completion. Preserve physical order and independent
  checkpoint scope.

Run the relevant checks from the checkout. See [Contributing](CONTRIBUTING.md#verification)
for the full verification matrix and adapter regeneration order. Run
`docs check --integrated` for changes to the quick starts, signatures
or command guide.

```sh
cargo +1.86.0 fmt --all --check
cargo +1.86.0 test --workspace --all-features --locked
python3 -B -S -W error -m unittest discover -s tests/stdlib
python3 -B -S -W error -m vrfkit_tools docs check
python3 -B -S -m vrfkit_tools audit ascii
python3 -B -S -m vrfkit_tools audit privacy
python3 -B -S -m vrfkit_tools audit shims --check
```
