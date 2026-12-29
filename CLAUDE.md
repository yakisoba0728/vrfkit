# Working on vrfkit

Read [AGENTS.md](AGENTS.md) for the canonical ownership map, invariants
and test matrix. Use the [AI guide](docs/AI_GUIDE.md) to choose between
a finished match, a subscription and record-level evidence.

- Preserve the CLI and wire contracts. Keep the project license, vendored
  decoder and 21 empirical TSV files unchanged. The dormant reflection
  fixture stays outside runtime data.
- Forbid unsafe code in authored Rust targets. Only the standalone C
  library root owns the eight-export ABI boundary. Use ASCII Rust and LF.
- Work within the assigned paths and use a separate Cargo target directory.
  Keep real recordings, identities, paths and private results out of Git
  and shared messages. Use synthetic fixtures.
- Distinguish missing evidence from a measured zero. Commit derived results
  only after successful completion. Preserve physical order and independent
  checkpoint scope.

Run the relevant checks from the checkout. The full release matrix and
adapter regeneration order are in [Contributing](CONTRIBUTING.md).

```sh
cargo +1.86.0 fmt --all --check
cargo +1.86.0 test --workspace --all-features --locked
python3 -B -S -W error -m unittest discover -s tests/stdlib
python3 -B -S -W error -m vrfkit_tools docs check
python3 -B -m vrfkit_tools audit shims --check
```
