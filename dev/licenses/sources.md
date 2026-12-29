# vrfkit notices

Copyright 2026 vrfkit contributors. The project is distributed under the
Apache License, Version 2.0. Keep the accompanying `LICENSE` and this
`NOTICE.md` together. The same notice covers the source tree, native CLI
(including the Windows ZIP), Rust library, C library, Python SDK wheel and
browser distribution. The inventory includes build tools and other targets
so some entries will be absent from a particular binary.

## Origins

- **Earlier releases.** The contributors published vrfkit through
  [v0.2.0](https://github.com/yakisoba0728/vrfkit/tree/v0.2.0) under MIT.
  The original copyright and permission notice follows.
- **Replay format and behavior.** Parts of this work derive from
  Michel Giehl's [michel-giehl/ValorantReplayParser](https://github.com/michel-giehl/ValorantReplayParser/tree/df428f6ca4ce050589f77ff0cbb545787440f341)
  through commit `df428f6ca4ce050589f77ff0cbb545787440f341`. This includes
  [PR #27](https://github.com/michel-giehl/ValorantReplayParser/pull/27)
  on proximity doors and the Ascent window and
  [PR #28](https://github.com/michel-giehl/ValorantReplayParser/pull/28)
  on Oodle block validation and bounded stored writes.
  The [MIT text at that revision](https://github.com/michel-giehl/ValorantReplayParser/blob/df428f6ca4ce050589f77ff0cbb545787440f341/LICENSE)
  follows. Public test data has its own source pin, `b51d6742`. Replays
  are excluded from the distributions.
- **Portable decompressor.** `vendor/oozextract` is based on
  [oozextract 0.5.4](https://github.com/lvlvllvlvllvlvl/oozextract/tree/320dc3aeb7214c114b5475ae02d89dc2f5738df6).
  The crates.io archive SHA-256 is
  `0e0296c8b223f00ed2bc0556de95d20a20a536fd5b79a1b0b59ff579972a5577`.
  Its packaged revision agrees with that commit. The manifest declares
  MIT. The published crate omitted a separate license file and copyright
  line. The verbatim notice below comes from `vendor/oozextract/LICENSE`.
  Local changes include bounded entropy recursion, checked tables, offsets
  and copies, independent archive state and the synchronous portable Rust
  implementation. See `vendor/oozextract/README.md` for the detailed changes.

## Distribution contents

The Windows archive carries `vrfkit.exe`, `build-info.json` and the two
license documents. Native export uses the Zstandard C library bundled
by `zstd-sys`. Its notices cover the library, generated bindings and
legacy decoders. The bundled xxHash adaptation credits Yann Collet and
Meta Platforms, Inc. The Arrow notice also credits chronoutil and
compact-thrift. The optional Snappy feature is separate from the
default Zstandard writer.

The C distribution pairs `vrfkit.h` with a static or shared library.
The `vrfkit-py` wheel includes a `vrfkit._native` extension, Python wrapper,
stubs and typing marker. The `@vrfkit/browser` assets include the Wasm
module and JavaScript glue generated with wasm-bindgen-cli 0.2.126.
The generator support license is reproduced below. Python, system
libraries, separately installed analytics extras and build executables
are outside these payloads.

The reference toolchain is Rust 1.86.0. Copyright belongs to
[the Rust Project Developers](https://thanks.rust-lang.org/) and
respective contributors, including Alex Crichton (backtrace, 2014),
The Crossbeam Project Developers (mpmc, 2019) and Unicode, Inc.
The standard library and dual Apache/MIT dependencies use Apache-2.0
here. Additional texts below cover compiler_builtins, Unicode data and
copyright notices from the toolchain's `COPYRIGHT-library.html`. The
Windows MSVC, Linux GNU and bare Wasm targets exclude Fuchsia and SGX.

VALORANT and Riot Games are trademarks of Riot Games, Inc. This independent
community project has no affiliation with or endorsement from Riot Games.
