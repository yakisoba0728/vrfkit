# Releasing vrfkit

## Prepare the version bump

Use the version in the root `Cargo.toml` for the engine, CLI and browser
package. Align these declarations in the same change.

| Package | Version source |
| --- | --- |
| `vrfkit-tools` | `pyproject.toml` (equivalent Python distribution version) |
| C ABI | `crates/vrfkit-ffi/Cargo.toml` |
| Node addon | `crates/vrfkit-node/Cargo.toml` and `crates/vrfkit-node/package.json` |
| .NET | `bindings/csharp/Vrfkit.Net/Vrfkit.Net.csproj` |

The `vrfkit-py` SDK has an **independent version** in
`crates/vrfkit-py/Cargo.toml`. Bump it for each new PyPI upload. Check
the installed wheel's distribution version against `vrfkit.version()`.
Use Python-compatible prereleases such as `1.2.3-rc.1`, omit SemVer build
metadata and check that all intended registry versions are unused.

Review the expected CLI and producer versions in
`crates/vrfkit/tests/contract/arguments.rs` and
`crates/vrf-export/tests/contract/manifest.rs`. When bumping the SDK,
update its expected distribution version in `crates/vrfkit-py/tests/test_sdk.py`.

After editing versions, refresh the root Cargo lockfile and the five
standalone lockfiles listed in the [license ledger](../dev/licenses/README.md#refresh-after-a-dependency-or-manifest-change).
Review any dependency changes. Then run these commands **in order** from
the repository root, checking each result before continuing.

```sh
python3 -B -S -m vrfkit_tools notices generate
cargo +1.86.0 run --locked -q -p vrf-decode --example export_contract -- --out vrfkit_tools/contracts/routes.v1.json
python3 -B -S dev/ci/build.py contract
python3 -B -S -m vrfkit_tools audit shims --write
python3 -B -S -m vrfkit_tools audit shims --check
```

Review the notice and graph changes and keep `crates/vrfkit-py/NOTICE.md`
in sync with the root notice. Review the [route snapshot](PATCH_ONBOARDING.md#the-route-contract)
even for a version-only bump. Its browser policy embeds `vrfkitVersion`.
Investigate any other differences before regenerating the 24 adapters,
which pin the entire tools package including that snapshot. Run the
[wheel and bridge checks](../CONTRIBUTING.md#verification) on the result.

## Rehearse and tag

1. Protect the `release` environment and restrict who can push `v*` tags.
   Run **Actions > Release > Run workflow** on the candidate branch.
   The default `dry_run` checks CI, builds every target and validates the
   inventory. Clear it to also retain a combined `release-bundle` artifact.
   Manual runs never publish, even on a tag. Individual builds use `ship-*`.
2. From a clean checkout of the reviewed commit on `main`, run the following commands.
   Verify the printed tag and commit before pushing.

```sh
tag="v$(python3 -B -S -m vrfkit_tools release version)"
git status --short
git log -1 --oneline
echo "$tag"
git tag -a "$tag" -m "$tag"
git push origin "refs/tags/$tag"
```

The [workflow](https://github.com/yakisoba0728/vrfkit/blob/main/.github/workflows/release.yml) reruns CI and verifies
the remote tag and its ancestry on `main`. Review the run before approving
the release. The publisher rechecks the remote object after approval and
marks SemVer prereleases on GitHub. Never move a published tag.

## Verify the GitHub release

Set `tag` to the release name, including its leading `v`. Download into
an empty directory. Compare the digest of the checksum list
with the digest in the approved workflow summary. The list covers all 14
distributions. Each also has a matching `.sha256` sidecar.

```sh
mkdir "$tag"
gh release download "$tag" --repo yakisoba0728/vrfkit --dir "$tag"
(
  cd "$tag" || exit 1
  sha256sum SHA256SUMS.txt
  sha256sum --strict --check SHA256SUMS.txt
)
```

On macOS use `shasum -a 256 -c SHA256SUMS.txt`. On Windows compare
`Get-FileHash -Algorithm SHA256 .\vrfkit-*-windows-x64.zip` with the list.

| Distribution | Expected files |
| --- | --- |
| CLI | `vrfkit-<tag>-{linux,macos}-{x64,arm64}.tar.gz` and `vrfkit-<tag>-windows-x64.zip` |
| C ABI | `vrfkit-ffi-<tag>-{linux-x64,macos-arm64}.tar.gz` and `vrfkit-ffi-<tag>-windows-x64.zip` |
| Python SDK | Three `vrfkit_py-*-cp311-abi3-*.whl` files for manylinux 2.28 x64, macOS arm64 and Windows x64 |
| Python tools | `vrfkit_tools-*-py3-none-any.whl` and `vrfkit_tools-*.tar.gz` |
| Browser | `vrfkit-browser-<tag>.tgz` with JS, types, optimized WASM, policy, build receipt and notices |

The Node addon, Go module and .NET wrapper are **source-only bindings**
in this release workflow. CI builds and tests them. The 14 release
artifacts exclude Node tarballs, Go binaries and NuGet packages. The npm
publisher ships only `@vrfkit/browser`. Go and .NET consumers need a
matching native shared library from the C ABI package or a local build.

Extract the CLI on its native host and run `vrfkit --version`. Expect the
workspace version plus `LICENSE`, `NOTICE.md` and `README.md` in the archive.
The [local producer verifier](USAGE.md#release-packages) checks archives
from `release create`. CI uses it on the original Windows ZIP before adding
the README. Final Linux and macOS archives omit `build-info.json`. Use
`SHA256SUMS.txt` for the final downloads on every platform.

FFI packages include both libraries, `include/vrfkit.h`,
`include/vrfkit_bytes.h`, the license and notice, and the MSVC import
library on Windows. Before upload the workflow unpacks each archive,
verifies both headers and all 12 shared exports, and runs C11 static and
shared clients and a C++17 shared client. Keep both headers together.
Older ABI 1 libraries may lack the four byte readers.
See the [C linking guide](https://github.com/yakisoba0728/vrfkit/blob/main/crates/vrfkit-ffi/README.md).

## Enable optional registries

Add only the desired **repository** secrets under **Settings > Secrets and
variables > Actions**. Each publisher waits for a successful tag release.
A missing secret skips its job. Never add token values to manifests.

- **crates.io** uses `CARGO_REGISTRY_TOKEN`. Confirm ownership, new-crate
  permissions and account rate limits before enabling it. Cargo 1.100.1
  verifies the staged packages together. The checkout stays unchanged.
  The staging manifest pins sibling versions and publishes the reviewed
  portable fork first as `vrfkit-oozextract` at the workspace version,
  preserving its MIT license. Approve that additional package name and
  redistribution before configuring the token. Using upstream
  `oozextract` would discard local decoder fixes. Publication continues
  in order through `vrf-base`, `vrf-data`, `vrf-container`, `vrf-records`,
  `vrf-net`, `vrf-decode`, `vrf-engine`, `vrf-game`, `vrf-view`,
  `vrf-export` and `vrfkit`.
- **PyPI** uses `PYPI_API_TOKEN` with upload access to both `vrfkit-py`
  and `vrfkit-tools`. Twine checks and uploads the five Python files.
  Test in a fresh supported CPython environment with `import vrfkit`
  and `python -m vrfkit_tools --help`.
- **npm** uses `NPM_TOKEN` with publish access to `@vrfkit/browser`
  and permission for noninteractive publishing. Check expiry and scope.
  The release copy removes the local private flag and refreshes the
  package receipt. Publication uses public access and the `next` tag
  for prereleases or `latest` for stable versions.

For interrupted publication, check registry versions and uploaded hashes
before retrying. Resume only missing uploads from the verified run. If
bytes need to change, cut a new version. Registry uploads are independent
and do not roll back the GitHub release.

## Update package managers

The files under `packaging/` are templates. All-zero hashes
must be replaced. Use stable releases, versions without the leading `v`
and the hashes of the downloaded archives. Keep the `v` in URLs.

- **Homebrew**. Copy [the formula](https://github.com/yakisoba0728/vrfkit/blob/main/packaging/homebrew/vrfkit.rb) to
  `Formula/vrfkit.rb` in the tap. Update its version and four platform
  digests. Run `brew audit --strict vrfkit`, install from the tap and run
  `brew test vrfkit` on each supported host.
- **Scoop**. Update [the bucket manifest](https://github.com/yakisoba0728/vrfkit/blob/main/packaging/scoop/vrfkit.json)
  with the Windows ZIP URL and hash. Check that autoupdate reads its
  `.sha256` sidecar. Test `scoop install .\vrfkit.json` and
  `vrfkit --version` before submitting the bucket change.
- **Winget**. Update [the singleton](https://github.com/yakisoba0728/vrfkit/blob/main/packaging/winget/yakisoba0728.vrfkit.yaml)
  with the same Windows ZIP digest, version and URLs. Keep `vrfkit.exe`
  at the archive root. Run `winget validate --manifest .\yakisoba0728.vrfkit.yaml`
  and test a local install. Use `wingetcreate` to prepare the required
  multi-file submission for the community repository.
