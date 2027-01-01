# vrfkit notices

Copyright 2026 vrfkit contributors. The project is distributed under the
Apache License, Version 2.0. Keep the accompanying `LICENSE` and this
`NOTICE.md` together. The same notice covers the source tree, native CLI
(including the Windows ZIP), Rust library, C library, Python SDK wheel,
Node addon and browser distribution. The inventory includes build tools and other targets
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
  The MIT project also informed crosshair decoding, footstep events and
  vision effects, including Breach wall exits and projectile tracking in
  [PR #29](https://github.com/michel-giehl/ValorantReplayParser/pull/29).
  The [MIT text at that revision](https://github.com/michel-giehl/ValorantReplayParser/blob/df428f6ca4ce050589f77ff0cbb545787440f341/LICENSE)
  follows. Public test data has its own source pin, `b51d6742`. Replays
  are excluded from the distributions.
- **China regional transforms.** The payload profiles and boundary vectors
  for China 13.02, 13.04, 13.05, 13.08 and 13.09 adapt
  [BakaFT/vrfkit](https://github.com/BakaFT/vrfkit/tree/55166e398c1e505ebc9945fcc2bc6d9972f232df)
  under [Apache-2.0](https://github.com/BakaFT/vrfkit/blob/55166e398c1e505ebc9945fcc2bc6d9972f232df/LICENSE).
  Local changes integrate these profiles with the shared catalog and
  main-stream and checkpoint readers.
- **China 13.10.** The transform and test vectors follow
  [Monesy696/ValorantReplayParser-CN](https://github.com/Monesy696/ValorantReplayParser-CN)
  under [MIT](https://github.com/Monesy696/ValorantReplayParser-CN/blob/a284fc7ddd071c65bbb70e4aa951a8272186be01/LICENSE).
  The notice for Michel Giehl and the VECTOR contributors follows.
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

The C distribution pairs `vrfkit.h` and `vrfkit_bytes.h` with the static
and shared libraries. Go and C# clients use this ABI. The `@vrfkit/node`
package uses Node-API through napi-rs.
The `vrfkit-py` wheel includes a `vrfkit._native` extension, Python wrapper,
DataFrame adapters, stubs and typing marker. The `@vrfkit/browser` assets include the Wasm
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

### vrfkit through v0.2.0 / LICENSE

```text
MIT License

Copyright (c) 2026 vrfkit contributors

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

### Michel Giehl / ValorantReplayParser / LICENSE

```text
MIT License

Copyright (c) 2026 Michel Giehl

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

### Monesy696 / ValorantReplayParser-CN / LICENSE

```text
MIT License

Copyright (c) 2026 Michel Giehl
Copyright (c) 2026 VECTOR contributors (China 13.10 adaptation)

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

### oozextract 0.5.4 / vendor/oozextract/LICENSE

```text
MIT License

Copyright (c) the oozextract authors and contributors

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## Locked dependency inventory

Each row gives the crates.io package and exact version, its declared license, the terms selected here, lock coverage and target membership. Apache-2.0 is supplied in `LICENSE`. Text references identify the additional notices below. A dash in the target column denotes a lock-only entry. These are normal and build dependency trees, including procedural macros. Tree membership alone cannot identify which objects survived linking.

The root tree includes the Wasm member. The vendor-test lock is for the isolated portable codec tests. Standalone lock labels use package names. The Windows ZIP uses the `win` graph.

| Target | Root package | Triple | Facade features |
| --- | --- | --- | --- |
| win | vrfkit | x86_64-pc-windows-msvc | default |
| linux | vrfkit | x86_64-unknown-linux-gnu | default |
| core | vrfkit | x86_64-unknown-linux-gnu | core |
| view | vrfkit | x86_64-unknown-linux-gnu | vrfview |
| gzip | vrfkit | x86_64-unknown-linux-gnu | vrfview-gzip |
| portable | vrfkit | wasm32-unknown-unknown | core |
| browser | vrfkit-wasm | wasm32-unknown-unknown | vrfview-browser |
| ffi-win | vrfkit-ffi | x86_64-pc-windows-msvc | vrfview-gzip |
| ffi-linux | vrfkit-ffi | x86_64-unknown-linux-gnu | vrfview-gzip |
| py-win | vrfkit-py | x86_64-pc-windows-msvc | vrfview-gzip |
| py-linux | vrfkit-py | x86_64-unknown-linux-gnu | vrfview-gzip |
| node-win | vrfkit-node | x86_64-pc-windows-msvc | vrfview-gzip |
| node-linux | vrfkit-node | x86_64-unknown-linux-gnu | vrfview-gzip |

| Package | Version | Declared | Selected | Locks | Targets | Texts |
| --- | --- | --- | --- | --- | --- | --- |
| adler2 | 2.0.1 | 0BSD OR MIT OR Apache-2.0 | Apache-2.0 | root, vrfkit-ffi, vrfkit-py, vrfkit-node, vrf-synth-suite, vrf-resilience-tests | win, linux, gzip, ffi-win, ffi-linux, py-win, py-linux, node-win, node-linux | - |
| ahash | 0.8.17 | MIT OR Apache-2.0 | Apache-2.0 | root, vrf-synth-suite, vrf-resilience-tests | win, linux | - |
| android_system_properties | 0.1.7 | MIT OR Apache-2.0 | Apache-2.0 | root, vrf-synth-suite, vrf-resilience-tests | - | - |
| arrow-array | 59.1.0 | Apache-2.0 AND MIT | Apache-2.0 AND MIT | root, vrf-synth-suite, vrf-resilience-tests | win, linux | arrow-notice, arrow-chronoutil |
| arrow-buffer | 59.1.0 | Apache-2.0 | Apache-2.0 | root, vrf-synth-suite, vrf-resilience-tests | win, linux | arrow-notice |
| arrow-data | 59.1.0 | Apache-2.0 | Apache-2.0 | root, vrf-synth-suite, vrf-resilience-tests | win, linux | arrow-notice |
| arrow-ipc | 59.1.0 | Apache-2.0 | Apache-2.0 | root, vrf-synth-suite, vrf-resilience-tests | win, linux | arrow-notice |
| arrow-schema | 59.1.0 | Apache-2.0 | Apache-2.0 | root, vrf-synth-suite, vrf-resilience-tests | win, linux | arrow-notice |
| arrow-select | 59.1.0 | Apache-2.0 | Apache-2.0 | root, vrf-synth-suite, vrf-resilience-tests | win, linux | arrow-notice |
| autocfg | 1.5.2 | Apache-2.0 OR MIT | Apache-2.0 | root, vrf-synth-suite, vrf-resilience-tests | win, linux | - |
| base64 | 0.22.1 | MIT OR Apache-2.0 | Apache-2.0 | root, vrf-synth-suite, vrf-resilience-tests | win, linux | - |
| bitflags | 2.13.3 | MIT OR Apache-2.0 | Apache-2.0 | root, vrfkit-node, vrf-synth-suite, vrf-resilience-tests | win, linux, node-win, node-linux | - |
| bumpalo | 3.20.4 | MIT OR Apache-2.0 | Apache-2.0 | root, vrf-synth-suite, vrf-resilience-tests | browser | - |
| bytemuck | 1.25.2 | Zlib OR Apache-2.0 OR MIT | Apache-2.0 | root, vendor-test, vrfkit-ffi, vrfkit-py, vrfkit-node, vrf-synth-suite, vrf-resilience-tests | win, linux, core, view, gzip, portable, browser, ffi-win, ffi-linux, py-win, py-linux, node-win, node-linux | - |
| bytes | 1.12.2 | MIT | MIT | root, vrf-synth-suite, vrf-resilience-tests | win, linux | bytes |
| cc | 1.16.0 | MIT OR Apache-2.0 | Apache-2.0 | root, vrf-synth-suite, vrf-resilience-tests | win, linux | - |
| cfg-if | 1.0.5 | MIT OR Apache-2.0 | Apache-2.0 | root, vrfkit-ffi, vrfkit-py, vrfkit-node, vrf-synth-suite, vrf-resilience-tests | win, linux, gzip, browser, ffi-win, ffi-linux, py-win, py-linux, node-win, node-linux | - |
| chrono | 0.4.46 | MIT OR Apache-2.0 | Apache-2.0 | root, vrf-synth-suite, vrf-resilience-tests | win, linux | - |
| cityhasher | 0.1.0 | MIT OR Apache-2.0 | Apache-2.0 | root | - | - |
| const-random | 0.1.20 | MIT OR Apache-2.0 | Apache-2.0 | root, vrf-synth-suite, vrf-resilience-tests | - | - |
| const-random-macro | 0.1.18 | MIT OR Apache-2.0 | Apache-2.0 | root, vrf-synth-suite, vrf-resilience-tests | - | - |
| convert_case | 0.6.0 | MIT | MIT | vrfkit-node | node-win, node-linux | convert-case |
| core-foundation-sys | 0.8.7 | MIT OR Apache-2.0 | Apache-2.0 | root, vrf-synth-suite, vrf-resilience-tests | - | - |
| crc32fast | 1.5.6 | MIT OR Apache-2.0 | Apache-2.0 | root, vrfkit-ffi, vrfkit-py, vrfkit-node, vrf-synth-suite, vrf-resilience-tests | win, linux, gzip, ffi-win, ffi-linux, py-win, py-linux, node-win, node-linux | - |
| crunchy | 0.2.4 | MIT | MIT | root, vrf-synth-suite, vrf-resilience-tests | - | crunchy |
| ctor | 0.2.9 | Apache-2.0 OR MIT | Apache-2.0 | vrfkit-node | node-win, node-linux | - |
| find-msvc-tools | 0.1.18 | MIT OR Apache-2.0 | Apache-2.0 | root, vrf-synth-suite, vrf-resilience-tests | win, linux | - |
| flatbuffers | 25.12.19 | Apache-2.0 | Apache-2.0 | root, vrf-synth-suite, vrf-resilience-tests | win, linux | - |
| flate2 | 1.2.0 | MIT OR Apache-2.0 | Apache-2.0 | root, vrfkit-ffi, vrfkit-py, vrfkit-node, vrf-synth-suite, vrf-resilience-tests | win, linux, gzip, ffi-win, ffi-linux, py-win, py-linux, node-win, node-linux | - |
| futures-core | 0.3.34 | MIT OR Apache-2.0 | Apache-2.0 | root, vrf-synth-suite, vrf-resilience-tests | - | - |
| futures-task | 0.3.34 | MIT OR Apache-2.0 | Apache-2.0 | root, vrf-synth-suite, vrf-resilience-tests | - | - |
| futures-util | 0.3.34 | MIT OR Apache-2.0 | Apache-2.0 | root, vrf-synth-suite, vrf-resilience-tests | - | - |
| getrandom | 0.4.4 | MIT OR Apache-2.0 | Apache-2.0 | root, vrf-synth-suite, vrf-resilience-tests | win, linux | - |
| half | 2.7.1 | MIT OR Apache-2.0 | Apache-2.0 | root, vrf-synth-suite, vrf-resilience-tests | win, linux | - |
| hashbrown | 0.17.2 | MIT OR Apache-2.0 | Apache-2.0 | root, vrf-synth-suite, vrf-resilience-tests | win, linux | - |
| heck | 0.5.0 | MIT OR Apache-2.0 | Apache-2.0 | vrfkit-py | py-win, py-linux | - |
| iana-time-zone | 0.1.65 | MIT OR Apache-2.0 | Apache-2.0 | root, vrf-synth-suite, vrf-resilience-tests | linux | - |
| iana-time-zone-haiku | 0.1.2 | MIT OR Apache-2.0 | Apache-2.0 | root, vrf-synth-suite, vrf-resilience-tests | - | - |
| itoa | 1.0.19 | MIT OR Apache-2.0 | Apache-2.0 | root, vrfkit-ffi, vrfkit-py, vrfkit-node, vrf-synth-suite, vrf-resilience-tests | win, linux, view, gzip, browser, ffi-win, ffi-linux, py-win, py-linux, node-win, node-linux | - |
| jobserver | 0.1.36 | MIT OR Apache-2.0 | Apache-2.0 | root, vrf-synth-suite, vrf-resilience-tests | win, linux | - |
| js-sys | 0.3.103 | MIT OR Apache-2.0 | Apache-2.0 | root, vrf-synth-suite, vrf-resilience-tests | browser | - |
| libc | 0.2.192 | MIT OR Apache-2.0 | Apache-2.0 | root, vrfkit-py, vrf-synth-suite, vrf-resilience-tests | win, linux, py-win, py-linux | - |
| libloading | 0.8.9 | ISC | ISC | vrfkit-node | node-win, node-linux | libloading |
| libm | 0.2.16 | MIT | MIT | root, vrf-synth-suite, vrf-resilience-tests | win, linux | libm |
| log | 0.4.35 | MIT OR Apache-2.0 | Apache-2.0 | root, vendor-test, vrfkit-ffi, vrfkit-py, vrfkit-node, vrf-synth-suite, vrf-resilience-tests | win, linux, core, view, gzip, portable, browser, ffi-win, ffi-linux, py-win, py-linux, node-win, node-linux | - |
| memchr | 2.8.4 | Unlicense OR MIT | MIT | root, vrfkit-ffi, vrfkit-py, vrfkit-node, vrf-synth-suite, vrf-resilience-tests | win, linux, view, gzip, browser, ffi-win, ffi-linux, py-win, py-linux, node-win, node-linux | memchr |
| miniz_oxide | 0.9.1 | MIT OR Zlib OR Apache-2.0 | MIT | root, vrfkit-ffi, vrfkit-py, vrfkit-node, vrf-synth-suite, vrf-resilience-tests | win, linux, gzip, ffi-win, ffi-linux, py-win, py-linux, node-win, node-linux | miniz |
| napi | 2.16.17 | MIT | MIT | vrfkit-node | node-win, node-linux | napi-rs |
| napi-build | 2.2.4 | MIT | MIT | vrfkit-node | node-win, node-linux | napi-rs |
| napi-derive | 2.16.13 | MIT | MIT | vrfkit-node | node-win, node-linux | napi-rs |
| napi-derive-backend | 1.0.75 | MIT | MIT | vrfkit-node | node-win, node-linux | napi-rs |
| napi-sys | 2.4.0 | MIT | MIT | vrfkit-node | node-win, node-linux | napi-rs |
| num-bigint | 0.4.8 | MIT OR Apache-2.0 | Apache-2.0 | root, vrf-synth-suite, vrf-resilience-tests | win, linux | - |
| num-complex | 0.4.6 | MIT OR Apache-2.0 | Apache-2.0 | root, vrf-synth-suite, vrf-resilience-tests | win, linux | - |
| num-integer | 0.1.47 | MIT OR Apache-2.0 | Apache-2.0 | root, vrf-synth-suite, vrf-resilience-tests | win, linux | - |
| num-traits | 0.2.19 | MIT OR Apache-2.0 | Apache-2.0 | root, vrf-synth-suite, vrf-resilience-tests | win, linux | - |
| once_cell | 1.21.4 | MIT OR Apache-2.0 | Apache-2.0 | root, vrfkit-py, vrfkit-node, vrf-synth-suite, vrf-resilience-tests | win, linux, browser, py-win, py-linux, node-win, node-linux | - |
| parquet | 59.1.0 | Apache-2.0 | Apache-2.0 | root, vrf-synth-suite, vrf-resilience-tests | win, linux | arrow-notice |
| paste | 1.0.15 | MIT OR Apache-2.0 | Apache-2.0 | root, vrf-synth-suite, vrf-resilience-tests | win, linux | - |
| pin-project-lite | 0.2.19 | Apache-2.0 OR MIT | Apache-2.0 | root, vrf-synth-suite, vrf-resilience-tests | - | - |
| pkg-config | 0.3.34 | MIT OR Apache-2.0 | Apache-2.0 | root, vrf-synth-suite, vrf-resilience-tests | win, linux | - |
| portable-atomic | 1.15.0 | Apache-2.0 OR MIT | Apache-2.0 | vrfkit-py | - | - |
| proc-macro2 | 1.0.113 | MIT OR Apache-2.0 | Apache-2.0 | root, vrfkit-ffi, vrfkit-py, vrfkit-node, vrf-synth-suite, vrf-resilience-tests | win, linux, core, view, gzip, portable, browser, ffi-win, ffi-linux, py-win, py-linux, node-win, node-linux | - |
| pyo3 | 0.29.3 | MIT OR Apache-2.0 | Apache-2.0 | vrfkit-py | py-win, py-linux | - |
| pyo3-build-config | 0.29.3 | MIT OR Apache-2.0 | Apache-2.0 | vrfkit-py | py-win, py-linux | - |
| pyo3-ffi | 0.29.3 | MIT OR Apache-2.0 | Apache-2.0 | vrfkit-py | py-win, py-linux | - |
| pyo3-macros | 0.29.3 | MIT OR Apache-2.0 | Apache-2.0 | vrfkit-py | py-win, py-linux | - |
| pyo3-macros-backend | 0.29.3 | MIT OR Apache-2.0 | Apache-2.0 | vrfkit-py | py-win, py-linux | - |
| quote | 1.0.47 | MIT OR Apache-2.0 | Apache-2.0 | root, vrfkit-ffi, vrfkit-py, vrfkit-node, vrf-synth-suite, vrf-resilience-tests | win, linux, core, view, gzip, portable, browser, ffi-win, ffi-linux, py-win, py-linux, node-win, node-linux | - |
| r-efi | 7.2.0 | MIT OR Apache-2.0 OR LGPL-2.1-or-later | Apache-2.0 | root, vrf-synth-suite, vrf-resilience-tests | - | - |
| rustc_version | 0.4.1 | MIT OR Apache-2.0 | Apache-2.0 | root, vrf-synth-suite, vrf-resilience-tests | win, linux | - |
| rustversion | 1.0.23 | MIT OR Apache-2.0 | Apache-2.0 | root, vrf-synth-suite, vrf-resilience-tests | browser | - |
| safe_arch | 0.7.4 | Zlib OR Apache-2.0 OR MIT | Apache-2.0 | root, vendor-test, vrfkit-ffi, vrfkit-py, vrfkit-node, vrf-synth-suite, vrf-resilience-tests | win, linux, core, view, gzip, portable, browser, ffi-win, ffi-linux, py-win, py-linux, node-win, node-linux | - |
| semver | 1.0.28 | MIT OR Apache-2.0 | Apache-2.0 | root, vrf-synth-suite, vrf-resilience-tests | win, linux | - |
| seq-macro | 0.3.6 | MIT OR Apache-2.0 | Apache-2.0 | root, vrf-synth-suite, vrf-resilience-tests | win, linux | - |
| serde | 1.0.230 | MIT OR Apache-2.0 | Apache-2.0 | root, vrfkit-ffi, vrfkit-py, vrfkit-node, vrf-synth-suite, vrf-resilience-tests | win, linux, view, gzip, browser, ffi-win, ffi-linux, py-win, py-linux, node-win, node-linux | - |
| serde_core | 1.0.230 | MIT OR Apache-2.0 | Apache-2.0 | root, vrfkit-ffi, vrfkit-py, vrfkit-node, vrf-synth-suite, vrf-resilience-tests | win, linux, view, gzip, browser, ffi-win, ffi-linux, py-win, py-linux, node-win, node-linux | - |
| serde_derive | 1.0.230 | MIT OR Apache-2.0 | Apache-2.0 | root, vrfkit-ffi, vrfkit-py, vrfkit-node, vrf-synth-suite, vrf-resilience-tests | win, linux, view, gzip, browser, ffi-win, ffi-linux, py-win, py-linux, node-win, node-linux | - |
| serde_json | 1.0.157 | MIT OR Apache-2.0 | Apache-2.0 | root, vrfkit-ffi, vrfkit-py, vrfkit-node, vrf-synth-suite, vrf-resilience-tests | win, linux, view, gzip, browser, ffi-win, ffi-linux, py-win, py-linux, node-win, node-linux | - |
| shlex | 2.0.1 | MIT OR Apache-2.0 | Apache-2.0 | root, vrf-synth-suite, vrf-resilience-tests | win, linux | - |
| simd-adler32 | 0.3.10 | MIT | MIT | root, vrfkit-ffi, vrfkit-py, vrfkit-node, vrf-synth-suite, vrf-resilience-tests | win, linux, gzip, ffi-win, ffi-linux, py-win, py-linux, node-win, node-linux | simd-adler32 |
| slab | 0.4.12 | MIT | MIT | root, vrf-synth-suite, vrf-resilience-tests | - | slab |
| smallvec | 1.16.7 | MIT OR Apache-2.0 | Apache-2.0 | root, vrfkit-ffi, vrfkit-py, vrfkit-node, vrf-synth-suite, vrf-resilience-tests | win, linux, core, view, gzip, portable, browser, ffi-win, ffi-linux, py-win, py-linux, node-win, node-linux | - |
| snap | 1.1.2 | BSD-3-Clause | BSD-3-Clause | root | - | snap |
| syn | 2.0.119 | MIT OR Apache-2.0 | Apache-2.0 | root, vrfkit-py, vrfkit-node, vrf-synth-suite, vrf-resilience-tests | win, linux, browser, py-win, py-linux, node-win, node-linux | - |
| syn | 3.0.12 | MIT OR Apache-2.0 | Apache-2.0 | root, vrfkit-ffi, vrfkit-py, vrfkit-node, vrf-synth-suite, vrf-resilience-tests | win, linux, core, view, gzip, portable, browser, ffi-win, ffi-linux, py-win, py-linux, node-win, node-linux | - |
| target-lexicon | 0.13.6 | Apache-2.0 WITH LLVM-exception | Apache-2.0 WITH LLVM-exception | vrfkit-py | py-win, py-linux | llvm-exception |
| thiserror | 2.0.27 | MIT OR Apache-2.0 | Apache-2.0 | root, vrfkit-ffi, vrfkit-py, vrfkit-node, vrf-synth-suite, vrf-resilience-tests | win, linux, core, view, gzip, portable, browser, ffi-win, ffi-linux, py-win, py-linux, node-win, node-linux | - |
| thiserror-impl | 2.0.27 | MIT OR Apache-2.0 | Apache-2.0 | root, vrfkit-ffi, vrfkit-py, vrfkit-node, vrf-synth-suite, vrf-resilience-tests | win, linux, core, view, gzip, portable, browser, ffi-win, ffi-linux, py-win, py-linux, node-win, node-linux | - |
| tiny-keccak | 2.0.2 | CC0-1.0 | CC0-1.0 | root, vrf-synth-suite, vrf-resilience-tests | - | tiny-keccak |
| twox-hash | 2.1.5 | MIT | MIT | root, vrf-synth-suite, vrf-resilience-tests | win, linux | twox-hash |
| unicode-ident | 1.0.27 | (MIT OR Apache-2.0) AND Unicode-3.0 | Apache-2.0 AND Unicode-3.0 | root, vrfkit-ffi, vrfkit-py, vrfkit-node, vrf-synth-suite, vrf-resilience-tests | win, linux, core, view, gzip, portable, browser, ffi-win, ffi-linux, py-win, py-linux, node-win, node-linux | unicode-ident |
| unicode-segmentation | 1.14.0 | MIT OR Apache-2.0 | Apache-2.0 | vrfkit-node | node-win, node-linux | - |
| version_check | 0.9.5 | MIT/Apache-2.0 | Apache-2.0 | root, vrf-synth-suite, vrf-resilience-tests | win, linux | - |
| wasm-bindgen | 0.2.126 | MIT OR Apache-2.0 | Apache-2.0 | root, vrf-synth-suite, vrf-resilience-tests | browser | - |
| wasm-bindgen-macro | 0.2.126 | MIT OR Apache-2.0 | Apache-2.0 | root, vrf-synth-suite, vrf-resilience-tests | browser | - |
| wasm-bindgen-macro-support | 0.2.126 | MIT OR Apache-2.0 | Apache-2.0 | root, vrf-synth-suite, vrf-resilience-tests | browser | - |
| wasm-bindgen-shared | 0.2.126 | MIT OR Apache-2.0 | Apache-2.0 | root, vrf-synth-suite, vrf-resilience-tests | browser | - |
| wide | 0.7.33 | Zlib OR Apache-2.0 OR MIT | Zlib | root, vendor-test, vrfkit-ffi, vrfkit-py, vrfkit-node, vrf-synth-suite, vrf-resilience-tests | win, linux, core, view, gzip, portable, browser, ffi-win, ffi-linux, py-win, py-linux, node-win, node-linux | wide |
| windows-core | 0.62.2 | MIT OR Apache-2.0 | Apache-2.0 | root, vrf-synth-suite, vrf-resilience-tests | - | - |
| windows-implement | 0.60.2 | MIT OR Apache-2.0 | Apache-2.0 | root, vrf-synth-suite, vrf-resilience-tests | - | - |
| windows-interface | 0.59.3 | MIT OR Apache-2.0 | Apache-2.0 | root, vrf-synth-suite, vrf-resilience-tests | - | - |
| windows-link | 0.2.1 | MIT OR Apache-2.0 | Apache-2.0 | root, vrfkit-node, vrf-synth-suite, vrf-resilience-tests | win, node-win | - |
| windows-result | 0.4.1 | MIT OR Apache-2.0 | Apache-2.0 | root, vrf-synth-suite, vrf-resilience-tests | - | - |
| windows-strings | 0.5.1 | MIT OR Apache-2.0 | Apache-2.0 | root, vrf-synth-suite, vrf-resilience-tests | - | - |
| zerocopy | 0.8.66 | BSD-2-Clause OR Apache-2.0 OR MIT | Apache-2.0 | root, vrf-synth-suite, vrf-resilience-tests | win, linux | - |
| zerocopy-derive | 0.8.66 | BSD-2-Clause OR Apache-2.0 OR MIT | Apache-2.0 | root, vrf-synth-suite, vrf-resilience-tests | win, linux | - |
| zmij | 1.0.23 | MIT | MIT | root, vrfkit-ffi, vrfkit-py, vrfkit-node, vrf-synth-suite, vrf-resilience-tests | win, linux, view, gzip, browser, ffi-win, ffi-linux, py-win, py-linux, node-win, node-linux | zmij |
| zstd | 0.13.6 | BSD-3-Clause | BSD-3-Clause | root, vrf-synth-suite, vrf-resilience-tests | win, linux | zstd-rs |
| zstd-safe | 7.4.2 | BSD-3-Clause | BSD-3-Clause | root, vrf-synth-suite, vrf-resilience-tests | win, linux | zstd-rs |
| zstd-sys | 2.2.1+zstd.1.6.0 | BSD-3-Clause AND BSD-2-Clause | BSD-3-Clause AND BSD-2-Clause | root, vrf-synth-suite, vrf-resilience-tests | win, linux | zstd-rs, zstd-legacy, zstd-bindings, zstd-native |

## Additional license texts and acknowledgments

### arrow-chronoutil / arrow-array 59.1.0 / LICENSE-MIT

```text
MIT License

Copyright (c) 2020-2022 Oliver Margetts

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

### arrow-notice / Apache Arrow and Parquet 59.1.0 / NOTICE.txt

```text
Apache Arrow
Copyright 2016-2026 The Apache Software Foundation

This product includes software developed at
The Apache Software Foundation (http://www.apache.org/).

This product includes software from the chronoutil crate (MIT)
 * Copyright (c) 2020-2022 Oliver Margetts
 * https://github.com/olliemath/chronoutil

This product includes software from the compact-thrift project (Apache 2.0)
 * Copyright Jörn Horstmann
 * https://github.com/jhorstmann/compact-thrift
```

### bindgen-glue / wasm-bindgen-cli-support 0.2.126 / LICENSE-MIT

```text
Copyright (c) 2014 Alex Crichton

Permission is hereby granted, free of charge, to any
person obtaining a copy of this software and associated
documentation files (the "Software"), to deal in the
Software without restriction, including without
limitation the rights to use, copy, modify, merge,
publish, distribute, sublicense, and/or sell copies of
the Software, and to permit persons to whom the Software
is furnished to do so, subject to the following
conditions:

The above copyright notice and this permission notice
shall be included in all copies or substantial portions
of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF
ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED
TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A
PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT
SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY
CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION
OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR
IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER
DEALINGS IN THE SOFTWARE.
```

### bytes / bytes 1.12.2 / LICENSE

```text
Copyright (c) 2018 Carl Lerche

Permission is hereby granted, free of charge, to any
person obtaining a copy of this software and associated
documentation files (the "Software"), to deal in the
Software without restriction, including without
limitation the rights to use, copy, modify, merge,
publish, distribute, sublicense, and/or sell copies of
the Software, and to permit persons to whom the Software
is furnished to do so, subject to the following
conditions:

The above copyright notice and this permission notice
shall be included in all copies or substantial portions
of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF
ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED
TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A
PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT
SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY
CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION
OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR
IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER
DEALINGS IN THE SOFTWARE.
```

### convert-case / convert_case 0.6.0 / LICENSE

```text
MIT License

Copyright (c) 2020 David Purdum

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

### crunchy / crunchy 0.2.4 / LICENSE

```text
The MIT License (MIT)

Copyright 2017-2023 Eira Fransham.

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

### libloading / libloading 0.8.9 / LICENSE

```text
Copyright © 2015, Simonas Kazlauskas

Permission to use, copy, modify, and/or distribute this software for any purpose with or without
fee is hereby granted, provided that the above copyright notice and this permission notice appear
in all copies.

THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHOR DISCLAIMS ALL WARRANTIES WITH REGARD TO THIS
SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS. IN NO EVENT SHALL THE
AUTHOR BE LIABLE FOR ANY SPECIAL, DIRECT, INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES
WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS, WHETHER IN AN ACTION OF CONTRACT,
NEGLIGENCE OR OTHER TORTIOUS ACTION, ARISING OUT OF OR IN CONNECTION WITH THE USE OR PERFORMANCE OF
THIS SOFTWARE.
```

### libm / libm 0.2.16 / LICENSE.txt

```text
rust-lang/libm as a whole is available for use under the MIT license:

------------------------------------------------------------------------------
Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
------------------------------------------------------------------------------

As a contributor, you agree that your code can be used under either the MIT
license or the Apache-2.0 license:

------------------------------------------------------------------------------
                                 Apache License
                           Version 2.0, January 2004
                        http://www.apache.org/licenses/

   TERMS AND CONDITIONS FOR USE, REPRODUCTION, AND DISTRIBUTION

   1. Definitions.

      "License" shall mean the terms and conditions for use, reproduction,
      and distribution as defined by Sections 1 through 9 of this document.

      "Licensor" shall mean the copyright owner or entity authorized by
      the copyright owner that is granting the License.

      "Legal Entity" shall mean the union of the acting entity and all
      other entities that control, are controlled by, or are under common
      control with that entity. For the purposes of this definition,
      "control" means (i) the power, direct or indirect, to cause the
      direction or management of such entity, whether by contract or
      otherwise, or (ii) ownership of fifty percent (50%) or more of the
      outstanding shares, or (iii) beneficial ownership of such entity.

      "You" (or "Your") shall mean an individual or Legal Entity
      exercising permissions granted by this License.

      "Source" form shall mean the preferred form for making modifications,
      including but not limited to software source code, documentation
      source, and configuration files.

      "Object" form shall mean any form resulting from mechanical
      transformation or translation of a Source form, including but
      not limited to compiled object code, generated documentation,
      and conversions to other media types.

      "Work" shall mean the work of authorship, whether in Source or
      Object form, made available under the License, as indicated by a
      copyright notice that is included in or attached to the work
      (an example is provided in the Appendix below).

      "Derivative Works" shall mean any work, whether in Source or Object
      form, that is based on (or derived from) the Work and for which the
      editorial revisions, annotations, elaborations, or other modifications
      represent, as a whole, an original work of authorship. For the purposes
      of this License, Derivative Works shall not include works that remain
      separable from, or merely link (or bind by name) to the interfaces of,
      the Work and Derivative Works thereof.

      "Contribution" shall mean any work of authorship, including
      the original version of the Work and any modifications or additions
      to that Work or Derivative Works thereof, that is intentionally
      submitted to Licensor for inclusion in the Work by the copyright owner
      or by an individual or Legal Entity authorized to submit on behalf of
      the copyright owner. For the purposes of this definition, "submitted"
      means any form of electronic, verbal, or written communication sent
      to the Licensor or its representatives, including but not limited to
      communication on electronic mailing lists, source code control systems,
      and issue tracking systems that are managed by, or on behalf of, the
      Licensor for the purpose of discussing and improving the Work, but
      excluding communication that is conspicuously marked or otherwise
      designated in writing by the copyright owner as "Not a Contribution."

      "Contributor" shall mean Licensor and any individual or Legal Entity
      on behalf of whom a Contribution has been received by Licensor and
      subsequently incorporated within the Work.

   2. Grant of Copyright License. Subject to the terms and conditions of
      this License, each Contributor hereby grants to You a perpetual,
      worldwide, non-exclusive, no-charge, royalty-free, irrevocable
      copyright license to reproduce, prepare Derivative Works of,
      publicly display, publicly perform, sublicense, and distribute the
      Work and such Derivative Works in Source or Object form.

   3. Grant of Patent License. Subject to the terms and conditions of
      this License, each Contributor hereby grants to You a perpetual,
      worldwide, non-exclusive, no-charge, royalty-free, irrevocable
      (except as stated in this section) patent license to make, have made,
      use, offer to sell, sell, import, and otherwise transfer the Work,
      where such license applies only to those patent claims licensable
      by such Contributor that are necessarily infringed by their
      Contribution(s) alone or by combination of their Contribution(s)
      with the Work to which such Contribution(s) was submitted. If You
      institute patent litigation against any entity (including a
      cross-claim or counterclaim in a lawsuit) alleging that the Work
      or a Contribution incorporated within the Work constitutes direct
      or contributory patent infringement, then any patent licenses
      granted to You under this License for that Work shall terminate
      as of the date such litigation is filed.

   4. Redistribution. You may reproduce and distribute copies of the
      Work or Derivative Works thereof in any medium, with or without
      modifications, and in Source or Object form, provided that You
      meet the following conditions:

      (a) You must give any other recipients of the Work or
          Derivative Works a copy of this License; and

      (b) You must cause any modified files to carry prominent notices
          stating that You changed the files; and

      (c) You must retain, in the Source form of any Derivative Works
          that You distribute, all copyright, patent, trademark, and
          attribution notices from the Source form of the Work,
          excluding those notices that do not pertain to any part of
          the Derivative Works; and

      (d) If the Work includes a "NOTICE" text file as part of its
          distribution, then any Derivative Works that You distribute must
          include a readable copy of the attribution notices contained
          within such NOTICE file, excluding those notices that do not
          pertain to any part of the Derivative Works, in at least one
          of the following places: within a NOTICE text file distributed
          as part of the Derivative Works; within the Source form or
          documentation, if provided along with the Derivative Works; or,
          within a display generated by the Derivative Works, if and
          wherever such third-party notices normally appear. The contents
          of the NOTICE file are for informational purposes only and
          do not modify the License. You may add Your own attribution
          notices within Derivative Works that You distribute, alongside
          or as an addendum to the NOTICE text from the Work, provided
          that such additional attribution notices cannot be construed
          as modifying the License.

      You may add Your own copyright statement to Your modifications and
      may provide additional or different license terms and conditions
      for use, reproduction, or distribution of Your modifications, or
      for any such Derivative Works as a whole, provided Your use,
      reproduction, and distribution of the Work otherwise complies with
      the conditions stated in this License.

   5. Submission of Contributions. Unless You explicitly state otherwise,
      any Contribution intentionally submitted for inclusion in the Work
      by You to the Licensor shall be under the terms and conditions of
      this License, without any additional terms or conditions.
      Notwithstanding the above, nothing herein shall supersede or modify
      the terms of any separate license agreement you may have executed
      with Licensor regarding such Contributions.

   6. Trademarks. This License does not grant permission to use the trade
      names, trademarks, service marks, or product names of the Licensor,
      except as required for reasonable and customary use in describing the
      origin of the Work and reproducing the content of the NOTICE file.

   7. Disclaimer of Warranty. Unless required by applicable law or
      agreed to in writing, Licensor provides the Work (and each
      Contributor provides its Contributions) on an "AS IS" BASIS,
      WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or
      implied, including, without limitation, any warranties or conditions
      of TITLE, NON-INFRINGEMENT, MERCHANTABILITY, or FITNESS FOR A
      PARTICULAR PURPOSE. You are solely responsible for determining the
      appropriateness of using or redistributing the Work and assume any
      risks associated with Your exercise of permissions under this License.

   8. Limitation of Liability. In no event and under no legal theory,
      whether in tort (including negligence), contract, or otherwise,
      unless required by applicable law (such as deliberate and grossly
      negligent acts) or agreed to in writing, shall any Contributor be
      liable to You for damages, including any direct, indirect, special,
      incidental, or consequential damages of any character arising as a
      result of this License or out of the use or inability to use the
      Work (including but not limited to damages for loss of goodwill,
      work stoppage, computer failure or malfunction, or any and all
      other commercial damages or losses), even if such Contributor
      has been advised of the possibility of such damages.

   9. Accepting Warranty or Additional Liability. While redistributing
      the Work or Derivative Works thereof, You may choose to offer,
      and charge a fee for, acceptance of support, warranty, indemnity,
      or other liability obligations and/or rights consistent with this
      License. However, in accepting such obligations, You may act only
      on Your own behalf and on Your sole responsibility, not on behalf
      of any other Contributor, and only if You agree to indemnify,
      defend, and hold each Contributor harmless for any liability
      incurred by, or claims asserted against, such Contributor by reason
      of your accepting any such warranty or additional liability.

   END OF TERMS AND CONDITIONS

   APPENDIX: How to apply the Apache License to your work.

      To apply the Apache License to your work, attach the following
      boilerplate notice, with the fields enclosed by brackets "[]"
      replaced with your own identifying information. (Don't include
      the brackets!)  The text should be enclosed in the appropriate
      comment syntax for the file format. We also recommend that a
      file or class name and description of purpose be included on the
      same "printed page" as the copyright notice for easier
      identification within third-party archives.

   Licensed under the Apache License, Version 2.0 (the "License");
   you may not use this file except in compliance with the License.
   You may obtain a copy of the License at

       http://www.apache.org/licenses/LICENSE-2.0

   Unless required by applicable law or agreed to in writing, software
   distributed under the License is distributed on an "AS IS" BASIS,
   WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
   See the License for the specific language governing permissions and
   limitations under the License.
------------------------------------------------------------------------------

This Rust library contains the following copyrights:

    Copyright (c) 2018 Jorge Aparicio

Portions of this software are derived from third-party works licensed under
terms compatible with the above MIT license:

* musl libc https://www.musl-libc.org/. This library contains the following
  copyright:

      Copyright © 2005-2020 Rich Felker, et al.

* The CORE-MATH project https://core-math.gitlabpages.inria.fr/. CORE-MATH
  routines are available under the MIT license on a per-file basis.

The musl libc COPYRIGHT file also includes the following notice relevant to
math portions of the library:

------------------------------------------------------------------------------
Much of the math library code (src/math/* and src/complex/*) is
Copyright © 1993,2004 Sun Microsystems or
Copyright © 2003-2011 David Schultz or
Copyright © 2003-2009 Steven G. Kargl or
Copyright © 2003-2009 Bruce D. Evans or
Copyright © 2008 Stephen L. Moshier or
Copyright © 2017-2018 Arm Limited
and labelled as such in comments in the individual source files. All
have been licensed under extremely permissive terms.
------------------------------------------------------------------------------

Copyright notices are retained in src/* files where relevant.
```

### llvm-exception / Rust 1.86.0 / licenses/LLVM-exception.txt for target-lexicon

```text
---- LLVM Exceptions to the Apache 2.0 License ----

   As an exception, if, as a result of your compiling your source code, portions
   of this Software are embedded into an Object form of such source code, you
   may redistribute such embedded portions in such Object form without complying
   with the conditions of Sections 4(a), 4(b) and 4(d) of the License.

   In addition, if you combine or link compiled forms of this Software with
   software that is licensed under the GPLv2 ("Combined Software") and if a
   court of competent jurisdiction determines that the patent provision (Section
   3), the indemnity provision (Section 9) or other Section of the License
   conflicts with the conditions of the GPLv2, you may retroactively and
   prospectively choose to deem waived or otherwise exclude such Section(s) of
   the License, but only in their entirety and only with respect to the Combined
   Software.
```

### memchr / memchr 2.8.4 / LICENSE-MIT

```text
The MIT License (MIT)

Copyright (c) 2015 Andrew Gallant

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in
all copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN
THE SOFTWARE.
```

### miniz / miniz_oxide 0.9.1 / LICENSE

```text
MIT License

Copyright 2013-2014 RAD Game Tools and Valve Software
Copyright 2010-2014 Rich Geldreich and Tenacious Software LLC
Copyright (c) 2017 Frommi
Copyright (c) 2017-2024 oyvindln


Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

### napi-rs / napi-rs / LICENSE (MIT notices for LongYinan and GitHub)

```text
MIT License

Copyright (c) 2020-present LongYinan

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.

MIT License

Copyright (c) 2018 GitHub

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

### rust-compiler-builtins / Rust 1.86.0 / compiler_builtins-0.1.146 / LICENSE.txt

```text
compiler-builtins as a whole is available for use under both the MIT license
and the Apache-2.0 license with the LLVM exception (MIT AND Apache-2.0 WITH
LLVM-exception).

As a contributor, you agree that your code can be used under either the MIT
license, or the Apache-2.0 license, or the Apache-2.0 license with the LLVM
exception.

Text of the relevant licenses is provided below:

------------------------------------------------------------------------------
MIT License

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
------------------------------------------------------------------------------
                                 Apache License
                           Version 2.0, January 2004
                        http://www.apache.org/licenses/

    TERMS AND CONDITIONS FOR USE, REPRODUCTION, AND DISTRIBUTION

    1. Definitions.

      "License" shall mean the terms and conditions for use, reproduction,
      and distribution as defined by Sections 1 through 9 of this document.

      "Licensor" shall mean the copyright owner or entity authorized by
      the copyright owner that is granting the License.

      "Legal Entity" shall mean the union of the acting entity and all
      other entities that control, are controlled by, or are under common
      control with that entity. For the purposes of this definition,
      "control" means (i) the power, direct or indirect, to cause the
      direction or management of such entity, whether by contract or
      otherwise, or (ii) ownership of fifty percent (50%) or more of the
      outstanding shares, or (iii) beneficial ownership of such entity.

      "You" (or "Your") shall mean an individual or Legal Entity
      exercising permissions granted by this License.

      "Source" form shall mean the preferred form for making modifications,
      including but not limited to software source code, documentation
      source, and configuration files.

      "Object" form shall mean any form resulting from mechanical
      transformation or translation of a Source form, including but
      not limited to compiled object code, generated documentation,
      and conversions to other media types.

      "Work" shall mean the work of authorship, whether in Source or
      Object form, made available under the License, as indicated by a
      copyright notice that is included in or attached to the work
      (an example is provided in the Appendix below).

      "Derivative Works" shall mean any work, whether in Source or Object
      form, that is based on (or derived from) the Work and for which the
      editorial revisions, annotations, elaborations, or other modifications
      represent, as a whole, an original work of authorship. For the purposes
      of this License, Derivative Works shall not include works that remain
      separable from, or merely link (or bind by name) to the interfaces of,
      the Work and Derivative Works thereof.

      "Contribution" shall mean any work of authorship, including
      the original version of the Work and any modifications or additions
      to that Work or Derivative Works thereof, that is intentionally
      submitted to Licensor for inclusion in the Work by the copyright owner
      or by an individual or Legal Entity authorized to submit on behalf of
      the copyright owner. For the purposes of this definition, "submitted"
      means any form of electronic, verbal, or written communication sent
      to the Licensor or its representatives, including but not limited to
      communication on electronic mailing lists, source code control systems,
      and issue tracking systems that are managed by, or on behalf of, the
      Licensor for the purpose of discussing and improving the Work, but
      excluding communication that is conspicuously marked or otherwise
      designated in writing by the copyright owner as "Not a Contribution."

      "Contributor" shall mean Licensor and any individual or Legal Entity
      on behalf of whom a Contribution has been received by Licensor and
      subsequently incorporated within the Work.

    2. Grant of Copyright License. Subject to the terms and conditions of
      this License, each Contributor hereby grants to You a perpetual,
      worldwide, non-exclusive, no-charge, royalty-free, irrevocable
      copyright license to reproduce, prepare Derivative Works of,
      publicly display, publicly perform, sublicense, and distribute the
      Work and such Derivative Works in Source or Object form.

    3. Grant of Patent License. Subject to the terms and conditions of
      this License, each Contributor hereby grants to You a perpetual,
      worldwide, non-exclusive, no-charge, royalty-free, irrevocable
      (except as stated in this section) patent license to make, have made,
      use, offer to sell, sell, import, and otherwise transfer the Work,
      where such license applies only to those patent claims licensable
      by such Contributor that are necessarily infringed by their
      Contribution(s) alone or by combination of their Contribution(s)
      with the Work to which such Contribution(s) was submitted. If You
      institute patent litigation against any entity (including a
      cross-claim or counterclaim in a lawsuit) alleging that the Work
      or a Contribution incorporated within the Work constitutes direct
      or contributory patent infringement, then any patent licenses
      granted to You under this License for that Work shall terminate
      as of the date such litigation is filed.

    4. Redistribution. You may reproduce and distribute copies of the
      Work or Derivative Works thereof in any medium, with or without
      modifications, and in Source or Object form, provided that You
      meet the following conditions:

      (a) You must give any other recipients of the Work or
          Derivative Works a copy of this License; and

      (b) You must cause any modified files to carry prominent notices
          stating that You changed the files; and

      (c) You must retain, in the Source form of any Derivative Works
          that You distribute, all copyright, patent, trademark, and
          attribution notices from the Source form of the Work,
          excluding those notices that do not pertain to any part of
          the Derivative Works; and

      (d) If the Work includes a "NOTICE" text file as part of its
          distribution, then any Derivative Works that You distribute must
          include a readable copy of the attribution notices contained
          within such NOTICE file, excluding those notices that do not
          pertain to any part of the Derivative Works, in at least one
          of the following places: within a NOTICE text file distributed
          as part of the Derivative Works; within the Source form or
          documentation, if provided along with the Derivative Works; or,
          within a display generated by the Derivative Works, if and
          wherever such third-party notices normally appear. The contents
          of the NOTICE file are for informational purposes only and
          do not modify the License. You may add Your own attribution
          notices within Derivative Works that You distribute, alongside
          or as an addendum to the NOTICE text from the Work, provided
          that such additional attribution notices cannot be construed
          as modifying the License.

      You may add Your own copyright statement to Your modifications and
      may provide additional or different license terms and conditions
      for use, reproduction, or distribution of Your modifications, or
      for any such Derivative Works as a whole, provided Your use,
      reproduction, and distribution of the Work otherwise complies with
      the conditions stated in this License.

    5. Submission of Contributions. Unless You explicitly state otherwise,
      any Contribution intentionally submitted for inclusion in the Work
      by You to the Licensor shall be under the terms and conditions of
      this License, without any additional terms or conditions.
      Notwithstanding the above, nothing herein shall supersede or modify
      the terms of any separate license agreement you may have executed
      with Licensor regarding such Contributions.

    6. Trademarks. This License does not grant permission to use the trade
      names, trademarks, service marks, or product names of the Licensor,
      except as required for reasonable and customary use in describing the
      origin of the Work and reproducing the content of the NOTICE file.

    7. Disclaimer of Warranty. Unless required by applicable law or
      agreed to in writing, Licensor provides the Work (and each
      Contributor provides its Contributions) on an "AS IS" BASIS,
      WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or
      implied, including, without limitation, any warranties or conditions
      of TITLE, NON-INFRINGEMENT, MERCHANTABILITY, or FITNESS FOR A
      PARTICULAR PURPOSE. You are solely responsible for determining the
      appropriateness of using or redistributing the Work and assume any
      risks associated with Your exercise of permissions under this License.

    8. Limitation of Liability. In no event and under no legal theory,
      whether in tort (including negligence), contract, or otherwise,
      unless required by applicable law (such as deliberate and grossly
      negligent acts) or agreed to in writing, shall any Contributor be
      liable to You for damages, including any direct, indirect, special,
      incidental, or consequential damages of any character arising as a
      result of this License or out of the use or inability to use the
      Work (including but not limited to damages for loss of goodwill,
      work stoppage, computer failure or malfunction, or any and all
      other commercial damages or losses), even if such Contributor
      has been advised of the possibility of such damages.

    9. Accepting Warranty or Additional Liability. While redistributing
      the Work or Derivative Works thereof, You may choose to offer,
      and charge a fee for, acceptance of support, warranty, indemnity,
      or other liability obligations and/or rights consistent with this
      License. However, in accepting such obligations, You may act only
      on Your own behalf and on Your sole responsibility, not on behalf
      of any other Contributor, and only if You agree to indemnify,
      defend, and hold each Contributor harmless for any liability
      incurred by, or claims asserted against, such Contributor by reason
      of your accepting any such warranty or additional liability.

    END OF TERMS AND CONDITIONS

    APPENDIX: How to apply the Apache License to your work.

      To apply the Apache License to your work, attach the following
      boilerplate notice, with the fields enclosed by brackets "[]"
      replaced with your own identifying information. (Don't include
      the brackets!)  The text should be enclosed in the appropriate
      comment syntax for the file format. We also recommend that a
      file or class name and description of purpose be included on the
      same "printed page" as the copyright notice for easier
      identification within third-party archives.

    Licensed under the Apache License, Version 2.0 (the "License");
    you may not use this file except in compliance with the License.
    You may obtain a copy of the License at

       http://www.apache.org/licenses/LICENSE-2.0

    Unless required by applicable law or agreed to in writing, software
    distributed under the License is distributed on an "AS IS" BASIS,
    WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
    See the License for the specific language governing permissions and
    limitations under the License.


---- LLVM Exceptions to the Apache 2.0 License ----

As an exception, if, as a result of your compiling your source code, portions
of this Software are embedded into an Object form of such source code, you
may redistribute such embedded portions in such Object form without complying
with the conditions of Sections 4(a), 4(b) and 4(d) of the License.

In addition, if you combine or link compiled forms of this Software with
software that is licensed under the GPLv2 ("Combined Software") and if a
court of competent jurisdiction determines that the patent provision (Section
3), the indemnity provision (Section 9) or other Section of the License
conflicts with the conditions of the GPLv2, you may retroactively and
prospectively choose to deem waived or otherwise exclude such Section(s) of
the License, but only in their entirety and only with respect to the Combined
Software.
------------------------------------------------------------------------------

Portions of this software are derived from third-party works licensed under
terms compatible with the above Apache-2.0 WITH LLVM-exception AND MIT
license:

* compiler-builtins is derived from LLVM's compiler-rt (https://llvm.org/).
  Work derived from compiler-rt prior to 2019-01-19 is usable under the MIT
  license, with the following copyright:

      Copyright (c) 2009-2016 by the contributors listed in CREDITS.TXT

  The relevant CREDITS.TXT is located at
  https://github.com/llvm/llvm-project/blob/main/compiler-rt/CREDITS.TXT.

* Work derived from compiler-rt after 2019-01-19 is usable under the
  Apache-2.0 license with the LLVM exception.

* The bundled `math` module is from rust-lang/libm, usable under the MIT
  license. See https://github.com/rust-lang/libm for details.

Additionally, some source files may contain comments with specific copyrights
or licenses.
```

### rust-rand / Rust 1.86.0 / rand 0.9.0, rand_core 0.9.0 and rand_xorshift 0.4.0 / COPYRIGHT

```text
Copyrights in the Rand project are retained by their contributors. No
copyright assignment is required to contribute to the Rand project.

For full authorship information, see the version control history.

Except as otherwise noted (below and/or in individual files), Rand is
licensed under the Apache License, Version 2.0 <LICENSE-APACHE> or
<http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
<LICENSE-MIT> or <http://opensource.org/licenses/MIT>, at your option.

The Rand project includes code from the Rust project
published under these same licenses.
```

### rust-unicode / Rust 1.86.0 / licenses/Unicode-3.0.txt

```text
UNICODE LICENSE V3

COPYRIGHT AND PERMISSION NOTICE

Copyright © 1991-2024 Unicode, Inc.

NOTICE TO USER: Carefully read the following legal agreement. BY
DOWNLOADING, INSTALLING, COPYING OR OTHERWISE USING DATA FILES, AND/OR
SOFTWARE, YOU UNEQUIVOCALLY ACCEPT, AND AGREE TO BE BOUND BY, ALL OF THE
TERMS AND CONDITIONS OF THIS AGREEMENT. IF YOU DO NOT AGREE, DO NOT
DOWNLOAD, INSTALL, COPY, DISTRIBUTE OR USE THE DATA FILES OR SOFTWARE.

Permission is hereby granted, free of charge, to any person obtaining a
copy of data files and any associated documentation (the "Data Files") or
software and any associated documentation (the "Software") to deal in the
Data Files or Software without restriction, including without limitation
the rights to use, copy, modify, merge, publish, distribute, and/or sell
copies of the Data Files or Software, and to permit persons to whom the
Data Files or Software are furnished to do so, provided that either (a)
this copyright and permission notice appear with all copies of the Data
Files or Software, or (b) this copyright and permission notice appear in
associated Documentation.

THE DATA FILES AND SOFTWARE ARE PROVIDED "AS IS", WITHOUT WARRANTY OF ANY
KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF
MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT OF
THIRD PARTY RIGHTS.

IN NO EVENT SHALL THE COPYRIGHT HOLDER OR HOLDERS INCLUDED IN THIS NOTICE
BE LIABLE FOR ANY CLAIM, OR ANY SPECIAL INDIRECT OR CONSEQUENTIAL DAMAGES,
OR ANY DAMAGES WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS,
WHETHER IN AN ACTION OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION,
ARISING OUT OF OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THE DATA
FILES OR SOFTWARE.

Except as contained in this notice, the name of a copyright holder shall
not be used in advertising or otherwise to promote the sale, use or other
dealings in these Data Files or Software without prior written
authorization of the copyright holder.
```

### rust-unicode-ident-1.0.16 / Rust 1.86.0 / unicode-ident-1.0.16 / LICENSE-UNICODE

```text
UNICODE LICENSE V3

COPYRIGHT AND PERMISSION NOTICE

Copyright © 1991-2023 Unicode, Inc.

NOTICE TO USER: Carefully read the following legal agreement. BY
DOWNLOADING, INSTALLING, COPYING OR OTHERWISE USING DATA FILES, AND/OR
SOFTWARE, YOU UNEQUIVOCALLY ACCEPT, AND AGREE TO BE BOUND BY, ALL OF THE
TERMS AND CONDITIONS OF THIS AGREEMENT. IF YOU DO NOT AGREE, DO NOT
DOWNLOAD, INSTALL, COPY, DISTRIBUTE OR USE THE DATA FILES OR SOFTWARE.

Permission is hereby granted, free of charge, to any person obtaining a
copy of data files and any associated documentation (the "Data Files") or
software and any associated documentation (the "Software") to deal in the
Data Files or Software without restriction, including without limitation
the rights to use, copy, modify, merge, publish, distribute, and/or sell
copies of the Data Files or Software, and to permit persons to whom the
Data Files or Software are furnished to do so, provided that either (a)
this copyright and permission notice appear with all copies of the Data
Files or Software, or (b) this copyright and permission notice appear in
associated Documentation.

THE DATA FILES AND SOFTWARE ARE PROVIDED "AS IS", WITHOUT WARRANTY OF ANY
KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF
MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT OF
THIRD PARTY RIGHTS.

IN NO EVENT SHALL THE COPYRIGHT HOLDER OR HOLDERS INCLUDED IN THIS NOTICE
BE LIABLE FOR ANY CLAIM, OR ANY SPECIAL INDIRECT OR CONSEQUENTIAL DAMAGES,
OR ANY DAMAGES WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS,
WHETHER IN AN ACTION OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION,
ARISING OUT OF OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THE DATA
FILES OR SOFTWARE.

Except as contained in this notice, the name of a copyright holder shall
not be used in advertising or otherwise to promote the sale, use or other
dealings in these Data Files or Software without prior written
authorization of the copyright holder.
```

### rust-unicode-width / Rust 1.86.0 / unicode-width-0.1.14 / COPYRIGHT

```text
Licensed under the Apache License, Version 2.0
<LICENSE-APACHE or
http://www.apache.org/licenses/LICENSE-2.0> or the MIT
license <LICENSE-MIT or http://opensource.org/licenses/MIT>,
at your option. All files in the project carrying such
notice may not be copied, modified, or distributed except
according to those terms.
```

### simd-adler32 / simd-adler32 0.3.10 / LICENSE.md

```text
MIT License

Copyright (c) [2021] [Marvin Countryman]

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

### slab / slab 0.4.12 / LICENSE

```text
Copyright (c) 2019 Carl Lerche

Permission is hereby granted, free of charge, to any
person obtaining a copy of this software and associated
documentation files (the "Software"), to deal in the
Software without restriction, including without
limitation the rights to use, copy, modify, merge,
publish, distribute, sublicense, and/or sell copies of
the Software, and to permit persons to whom the Software
is furnished to do so, subject to the following
conditions:

The above copyright notice and this permission notice
shall be included in all copies or substantial portions
of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF
ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED
TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A
PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT
SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY
CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION
OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR
IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER
DEALINGS IN THE SOFTWARE.
```

### snap / snap 1.1.2 / COPYING

```text
Copyright 2011, The Snappy-Rust Authors. All rights reserved.

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are
met:

    * Redistributions of source code must retain the above copyright
notice, this list of conditions and the following disclaimer.
    * Redistributions in binary form must reproduce the above
copyright notice, this list of conditions and the following disclaimer
in the documentation and/or other materials provided with the
distribution.
    * Neither the name of the copyright holder nor the names of its
contributors may be used to endorse or promote products derived from
this software without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS
"AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR
A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT
OWNER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT
LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,
DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY
THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
(INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
```

### tiny-keccak / tiny-keccak 2.0.2 / LICENSE

```text
Creative Commons Legal Code

CC0 1.0 Universal

    CREATIVE COMMONS CORPORATION IS NOT A LAW FIRM AND DOES NOT PROVIDE
    LEGAL SERVICES. DISTRIBUTION OF THIS DOCUMENT DOES NOT CREATE AN
    ATTORNEY-CLIENT RELATIONSHIP. CREATIVE COMMONS PROVIDES THIS
    INFORMATION ON AN "AS-IS" BASIS. CREATIVE COMMONS MAKES NO WARRANTIES
    REGARDING THE USE OF THIS DOCUMENT OR THE INFORMATION OR WORKS
    PROVIDED HEREUNDER, AND DISCLAIMS LIABILITY FOR DAMAGES RESULTING FROM
    THE USE OF THIS DOCUMENT OR THE INFORMATION OR WORKS PROVIDED
    HEREUNDER.

Statement of Purpose

The laws of most jurisdictions throughout the world automatically confer
exclusive Copyright and Related Rights (defined below) upon the creator
and subsequent owner(s) (each and all, an "owner") of an original work of
authorship and/or a database (each, a "Work").

Certain owners wish to permanently relinquish those rights to a Work for
the purpose of contributing to a commons of creative, cultural and
scientific works ("Commons") that the public can reliably and without fear
of later claims of infringement build upon, modify, incorporate in other
works, reuse and redistribute as freely as possible in any form whatsoever
and for any purposes, including without limitation commercial purposes.
These owners may contribute to the Commons to promote the ideal of a free
culture and the further production of creative, cultural and scientific
works, or to gain reputation or greater distribution for their Work in
part through the use and efforts of others.

For these and/or other purposes and motivations, and without any
expectation of additional consideration or compensation, the person
associating CC0 with a Work (the "Affirmer"), to the extent that he or she
is an owner of Copyright and Related Rights in the Work, voluntarily
elects to apply CC0 to the Work and publicly distribute the Work under its
terms, with knowledge of his or her Copyright and Related Rights in the
Work and the meaning and intended legal effect of CC0 on those rights.

1. Copyright and Related Rights. A Work made available under CC0 may be
protected by copyright and related or neighboring rights ("Copyright and
Related Rights"). Copyright and Related Rights include, but are not
limited to, the following:

  i. the right to reproduce, adapt, distribute, perform, display,
     communicate, and translate a Work;
 ii. moral rights retained by the original author(s) and/or performer(s);
iii. publicity and privacy rights pertaining to a person's image or
     likeness depicted in a Work;
 iv. rights protecting against unfair competition in regards to a Work,
     subject to the limitations in paragraph 4(a), below;
  v. rights protecting the extraction, dissemination, use and reuse of data
     in a Work;
 vi. database rights (such as those arising under Directive 96/9/EC of the
     European Parliament and of the Council of 11 March 1996 on the legal
     protection of databases, and under any national implementation
     thereof, including any amended or successor version of such
     directive); and
vii. other similar, equivalent or corresponding rights throughout the
     world based on applicable law or treaty, and any national
     implementations thereof.

2. Waiver. To the greatest extent permitted by, but not in contravention
of, applicable law, Affirmer hereby overtly, fully, permanently,
irrevocably and unconditionally waives, abandons, and surrenders all of
Affirmer's Copyright and Related Rights and associated claims and causes
of action, whether now known or unknown (including existing as well as
future claims and causes of action), in the Work (i) in all territories
worldwide, (ii) for the maximum duration provided by applicable law or
treaty (including future time extensions), (iii) in any current or future
medium and for any number of copies, and (iv) for any purpose whatsoever,
including without limitation commercial, advertising or promotional
purposes (the "Waiver"). Affirmer makes the Waiver for the benefit of each
member of the public at large and to the detriment of Affirmer's heirs and
successors, fully intending that such Waiver shall not be subject to
revocation, rescission, cancellation, termination, or any other legal or
equitable action to disrupt the quiet enjoyment of the Work by the public
as contemplated by Affirmer's express Statement of Purpose.

3. Public License Fallback. Should any part of the Waiver for any reason
be judged legally invalid or ineffective under applicable law, then the
Waiver shall be preserved to the maximum extent permitted taking into
account Affirmer's express Statement of Purpose. In addition, to the
extent the Waiver is so judged Affirmer hereby grants to each affected
person a royalty-free, non transferable, non sublicensable, non exclusive,
irrevocable and unconditional license to exercise Affirmer's Copyright and
Related Rights in the Work (i) in all territories worldwide, (ii) for the
maximum duration provided by applicable law or treaty (including future
time extensions), (iii) in any current or future medium and for any number
of copies, and (iv) for any purpose whatsoever, including without
limitation commercial, advertising or promotional purposes (the
"License"). The License shall be deemed effective as of the date CC0 was
applied by Affirmer to the Work. Should any part of the License for any
reason be judged legally invalid or ineffective under applicable law, such
partial invalidity or ineffectiveness shall not invalidate the remainder
of the License, and in such case Affirmer hereby affirms that he or she
will not (i) exercise any of his or her remaining Copyright and Related
Rights in the Work or (ii) assert any associated claims and causes of
action with respect to the Work, in either case contrary to Affirmer's
express Statement of Purpose.

4. Limitations and Disclaimers.

 a. No trademark or patent rights held by Affirmer are waived, abandoned,
    surrendered, licensed or otherwise affected by this document.
 b. Affirmer offers the Work as-is and makes no representations or
    warranties of any kind concerning the Work, express, implied,
    statutory or otherwise, including without limitation warranties of
    title, merchantability, fitness for a particular purpose, non
    infringement, or the absence of latent or other defects, accuracy, or
    the present or absence of errors, whether or not discoverable, all to
    the greatest extent permissible under applicable law.
 c. Affirmer disclaims responsibility for clearing rights of other persons
    that may apply to the Work or any use thereof, including without
    limitation any person's Copyright and Related Rights in the Work.
    Further, Affirmer disclaims responsibility for obtaining any necessary
    consents, permissions or other rights required for any use of the
    Work.
 d. Affirmer understands and acknowledges that Creative Commons is not a
    party to this document and has no duty or obligation with respect to
    this CC0 or use of the Work.
```

### twox-hash / twox-hash 2.1.5 / LICENSE.txt

```text
The MIT License (MIT)

Copyright (c) 2015 Jake Goulding

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

### unicode-ident / unicode-ident 1.0.27 / LICENSE-UNICODE

```text
UNICODE LICENSE V3

COPYRIGHT AND PERMISSION NOTICE

Copyright © 1991-2023 Unicode, Inc.

NOTICE TO USER: Carefully read the following legal agreement. BY
DOWNLOADING, INSTALLING, COPYING OR OTHERWISE USING DATA FILES, AND/OR
SOFTWARE, YOU UNEQUIVOCALLY ACCEPT, AND AGREE TO BE BOUND BY, ALL OF THE
TERMS AND CONDITIONS OF THIS AGREEMENT. IF YOU DO NOT AGREE, DO NOT
DOWNLOAD, INSTALL, COPY, DISTRIBUTE OR USE THE DATA FILES OR SOFTWARE.

Permission is hereby granted, free of charge, to any person obtaining a
copy of data files and any associated documentation (the "Data Files") or
software and any associated documentation (the "Software") to deal in the
Data Files or Software without restriction, including without limitation
the rights to use, copy, modify, merge, publish, distribute, and/or sell
copies of the Data Files or Software, and to permit persons to whom the
Data Files or Software are furnished to do so, provided that either (a)
this copyright and permission notice appear with all copies of the Data
Files or Software, or (b) this copyright and permission notice appear in
associated Documentation.

THE DATA FILES AND SOFTWARE ARE PROVIDED "AS IS", WITHOUT WARRANTY OF ANY
KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF
MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT OF
THIRD PARTY RIGHTS.

IN NO EVENT SHALL THE COPYRIGHT HOLDER OR HOLDERS INCLUDED IN THIS NOTICE
BE LIABLE FOR ANY CLAIM, OR ANY SPECIAL INDIRECT OR CONSEQUENTIAL DAMAGES,
OR ANY DAMAGES WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS,
WHETHER IN AN ACTION OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION,
ARISING OUT OF OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THE DATA
FILES OR SOFTWARE.

Except as contained in this notice, the name of a copyright holder shall
not be used in advertising or otherwise to promote the sale, use or other
dealings in these Data Files or Software without prior written
authorization of the copyright holder.
```

### wide / wide 0.7.33 / LICENSE-ZLIB.md

```text
Copyright (c) 2020 Daniel "Lokathor" Gee.

This software is provided 'as-is', without any express or implied warranty. In no event will the authors be held liable for any damages arising from the use of this software.

Permission is granted to anyone to use this software for any purpose, including commercial applications, and to alter it and redistribute it freely, subject to the following restrictions:

1. The origin of this software must not be misrepresented; you must not claim that you wrote the original software. If you use this software in a product, an acknowledgment in the product documentation would be appreciated but is not required.

2. Altered source versions must be plainly marked as such, and must not be misrepresented as being the original software.

3. This notice may not be removed or altered from any source distribution.
```

### zmij / zmij 1.0.23 / LICENSE-MIT

```text
Permission is hereby granted, free of charge, to any
person obtaining a copy of this software and associated
documentation files (the "Software"), to deal in the
Software without restriction, including without
limitation the rights to use, copy, modify, merge,
publish, distribute, sublicense, and/or sell copies of
the Software, and to permit persons to whom the Software
is furnished to do so, subject to the following
conditions:

The above copyright notice and this permission notice
shall be included in all copies or substantial portions
of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF
ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED
TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A
PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT
SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY
CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION
OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR
IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER
DEALINGS IN THE SOFTWARE.
```

### zstd-bindings / zstd-sys 2.2.1+zstd.1.6.0 / LICENSE.BSD-3-Clause

```text
The auto-generated bindings are under the 3-clause BSD license:

BSD License

For Zstandard software

Copyright (c) Meta Platforms, Inc. and affiliates. All rights reserved.

Redistribution and use in source and binary forms, with or without modification,
are permitted provided that the following conditions are met:

 * Redistributions of source code must retain the above copyright notice, this
   list of conditions and the following disclaimer.

 * Redistributions in binary form must reproduce the above copyright notice,
   this list of conditions and the following disclaimer in the documentation
   and/or other materials provided with the distribution.

 * Neither the name Facebook, nor Meta, nor the names of its contributors may
   be used to endorse or promote products derived from this software without
   specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS" AND
ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE IMPLIED
WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE FOR
ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES
(INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES;
LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON
ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
(INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF THIS
SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
```

### zstd-legacy / zstd-sys 2.2.1+zstd.1.6.0 / LICENSE.BSD-2-Clause

```text
The decoders for legacy formats, in zstd/lib/legacy/, include code under the
2-clause BSD license:

BSD 2-Clause License

Copyright (C) 2013-2016, Yann Collet.

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are
met:

    * Redistributions of source code must retain the above copyright
notice, this list of conditions and the following disclaimer.
    * Redistributions in binary form must reproduce the above
copyright notice, this list of conditions and the following disclaimer
in the documentation and/or other materials provided with the
distribution.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS
"AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR
A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT
OWNER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT
LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,
DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY
THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
(INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
```

### zstd-native / zstd-sys 2.2.1+zstd.1.6.0 / zstd/LICENSE

```text
BSD License

For Zstandard software

Copyright (c) Meta Platforms, Inc. and affiliates. All rights reserved.

Redistribution and use in source and binary forms, with or without modification,
are permitted provided that the following conditions are met:

 * Redistributions of source code must retain the above copyright notice, this
   list of conditions and the following disclaimer.

 * Redistributions in binary form must reproduce the above copyright notice,
   this list of conditions and the following disclaimer in the documentation
   and/or other materials provided with the distribution.

 * Neither the name Facebook, nor Meta, nor the names of its contributors may
   be used to endorse or promote products derived from this software without
   specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS" AND
ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE IMPLIED
WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE FOR
ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES
(INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES;
LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON
ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
(INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF THIS
SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
```

### zstd-rs / zstd, zstd-safe and zstd-sys / LICENSE

```text
BSD 3-Clause License

Copyright (c) 2026, Alexandre Bury

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are met:

1. Redistributions of source code must retain the above copyright notice, this
   list of conditions and the following disclaimer.

2. Redistributions in binary form must reproduce the above copyright notice,
   this list of conditions and the following disclaimer in the documentation
   and/or other materials provided with the distribution.

3. Neither the name of the copyright holder nor the names of its
   contributors may be used to endorse or promote products derived from
   this software without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS"
AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE
FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR
SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER
CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY,
OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
```
