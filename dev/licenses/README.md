# Attribution ledger

`LICENSE` holds Apache-2.0. The root [NOTICE.md](../../NOTICE.md) carries
the source credits, historical MIT notice, registry and target inventory,
and additional texts. Package these two files together. The common notice
deliberately covers all distributions. A lockfile entry or build dependency
alone does not establish that a binary contains a particular object.

## Inputs and provenance

| Input | Review responsibility |
| --- | --- |
| `review.toml` | Manually reviewed SHA-256 pins for the tables, source attribution, project and vendor inputs. Record non-lock source digests here too. |
| `registry.tsv` | One crates.io name, exact version, archive SHA-256, declared license expression, selected terms and optional text keys per line. A dash uses the common Apache text alone. |
| `texts.tsv` and `texts/` | Keys, SHA-256 digests, upstream filenames and reviewed texts. Identical Arrow and Zstandard notices are shared across packages. |
| `sources.md` | Attribution and distribution overview used verbatim at the start of the notice. |
| `targets.tsv` | Generated input fingerprint and sorted package versions by locked normal/build graph. No local absolute paths. |

The two historical vrfkit MIT releases have identical `LICENSE` bytes.
The preserved copy comes from [v0.2.0](https://github.com/yakisoba0728/vrfkit/blob/v0.2.0/LICENSE).
Michel Giehl's [MIT text](https://github.com/michel-giehl/ValorantReplayParser/blob/df428f6ca4ce050589f77ff0cbb545787440f341/LICENSE)
is pinned at the implementation revision through PRs 27 and 28. Preserve
its exact end of file. The separate public fixture source pin is `b51d6742`.
The same MIT text covers the crosshair, footsteps and vision work through
PR 29. The [BakaFT license](https://github.com/BakaFT/vrfkit/blob/55166e398c1e505ebc9945fcc2bc6d9972f232df/LICENSE)
matches the project Apache-2.0 text. The [China 13.10 MIT text](https://github.com/Monesy696/ValorantReplayParser-CN/blob/a284fc7ddd071c65bbb70e4aa951a8272186be01/LICENSE)
also credits the VECTOR contributors. Preserve it separately.

The published [oozextract 0.5.4 archive](https://crates.io/crates/oozextract/0.5.4)
matches the recorded digest. Its `.cargo_vcs_info.json` specifies
`320dc3aeb7214c114b5475ae02d89dc2f5738df6` and its manifest declares MIT.
The crate does not supply a separate copyright text. Use the repository's
verbatim vendor license and keep that provenance qualification. The local
change log describes the synchronous subset and checked decoder changes.
Do not replace the vendor tree when refreshing attribution.

For registry packages, verify the SHA-256 of the exact `.crate` archive
against the lock and inspect the packaged manifest, license, notice,
nested native sources and other copyright files. Retain combined terms
and exceptions. Use Apache-2.0 where individually selected, including
legacy dual-license expressions. Preserve the MIT component of Arrow
array, the shared Arrow notice, each applicable Unicode license and the
Zstandard wrappers, bindings, native and legacy texts. The SDK lock includes
PyO3 and its build dependencies. The five napi-rs archives omit the
license file. Their recorded source revisions share the same
[MIT notices](https://github.com/napi-rs/napi-rs/blob/f2178312d0e3e07beecc19836b91716a229107d3/LICENSE).
Keep all six workspace locks present during review and generation.
Every registry entry must occur in a lock, including target-specific
dependencies. A matching name alone cannot approve an update.

The Rust 1.86.0 distribution supplies `share/doc/rust/COPYRIGHT-library.html`.
The rendered `compiler_builtins`, Rand, Unicode identifier and width
notices in `texts/` retain the corresponding displayed text. The core
Unicode terms come from `share/doc/rust/licenses/Unicode-3.0.txt`. The
same directory supplies `LLVM-exception.txt` for target-lexicon. Its
exception terms match those in the package's license, with different
line wrapping. The common Apache text accompanies them.
Dual-licensed library components use Apache-2.0. The target-specific
Fuchsia mutex and Fortanix SGX dependency are outside the three shipped
target families. Review a new toolchain or target before release.

The `wasm-bindgen-cli-support` MIT text accompanies generated JavaScript.
The tool and generator archive pins are separate from the runtime
`wasm-bindgen` crate in Cargo.lock. Check the actual module imports,
generated glue, wheel contents and native link dependencies as part of
artifact review. A ledger cannot infer extra binaries copied in by a
packaging tool.

## Refresh after a dependency or manifest change

1. Finish the locked Cargo resolutions. The root lock covers `vrfkit-wasm`.
   Each of `vrfkit-ffi`, `vrfkit-py`, `vrfkit-node`, `vrf-synth-suite` and
   `vrf-resilience-tests` owns a separate lock in its crate directory.
   Each package must have its manifest **and** lock. The isolated
   vendor test graph uses `dev/ci/oozextract.lock`. Resolve a moved or new
   dependency explicitly before proceeding.
2. For every added or changed package review the exact archive as above,
   update `registry.tsv` and the applicable text files and digests.
   Retire obsolete versions only after checking every graph. Use
   `sha256sum` on the reviewed inputs to update `review.toml` manually.
   A change to a digest is a review decision. Neither CLI operation
   approves new source identities.
3. From the checkout root run the commands below with Cargo 1.86.0.
   Generation calls `cargo tree --locked` for each target and writes the
   graph table and root notice as a pair. Review both diffs. Copy the final
   root notice to `crates/vrfkit-py/NOTICE.md` before building the wheel.
   The offline check binds every graph to the manifests and lockfiles.
   `--trees` independently asks Cargo for the current trees.

```sh
python3 -B -S -W error -m vrfkit_tools notices generate
python3 -B -S -W error -m vrfkit_tools notices check
python3 -B -S -W error -m vrfkit_tools notices check --trees
python3 -B -S -W error -m vrfkit_tools audit licenses
python3 -B -S -W error -m vrfkit_tools docs check
```

The CI module entry point `python3 -B -S -m vrfkit_tools.ops.notices --check`
also requests the live comparison. The independent license audit expects
the complete six-workspace checkout and compares both x64 release graphs.

## Preparing package notices

Use `notices generate --bundle DIR` to stage the already verified pair
in a new directory. Keep it at the top level of the Windows ZIP, C
distribution and browser package. The browser archive also carries
`vendor/oozextract/LICENSE` and `THIRD-PARTY-NOTICES.md`. Put the pair
under `.dist-info/licenses/` in the SDK wheel. Keep the same bytes in
every distribution.

```sh
python3 -B -S -m vrfkit_tools notices generate --bundle build/legal
python3 -B -S -m vrfkit_tools notices check --artifact build/legal
```

Pass a Windows ZIP, SDK `.whl`, browser npm `.tgz` or unpacked license
directory to `--artifact` to compare bytes without extracting package
files. Run the separate release provenance and executable smoke checks
before shipping. Optional analytics installations of PyArrow and NumPy
carry their own distribution notices.
