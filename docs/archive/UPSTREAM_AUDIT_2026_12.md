# ValorantReplayParser changes through 2026-12-13

The [three commits since the November audit](https://github.com/michel-giehl/ValorantReplayParser/compare/fbf24b62c5a8b8b7a64df71b4cbaaf0a651ce5b8...3e46cfa12c4bb811c1517c462293e08c3e07c186)
changed seven files on the upstream default branch.

| Upstream files | vrfkit coverage |
|---|---|
| `PayloadTransformRegistry.cs`, `ValorantSeededTransform13_11.cs` | The global 13.11 registry entry and seeded transform are in `crates/vrf-transform/src/lib.rs` at `f9f64f5`. |
| `ValorantSeededTransformTests.cs` | All five published input/output pairs match `crates/vrf-transform/tests/data/recovered_1311_vectors.rs`. Eleven local boundary cases supplement them. |
| `.github/workflows/build.yml`, `build/LibraryPackage.props`, `README.md`, `CHANGELOG.md` | NuGet release metadata, packaging and documentation for 0.1.0-alpha.3. No further parser changes. |

The [integration results](../BUILD_VERIFICATION.md#1311-integration-run) describe
the additional vrfkit work on 13.11 array expansion and checkpoint comparison.
