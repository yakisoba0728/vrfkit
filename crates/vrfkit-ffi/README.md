# vrfkit C ABI 1

This standalone Rust package builds a shared library, a static library and an
rlib. Include [vrfkit.h](include/vrfkit.h) from C11 or C++17. Distribute it
with [vrfkit_bytes.h](include/vrfkit_bytes.h), which it includes.
The binding selects only the facade's `vrfview-gzip` feature. It has no
Arrow, Parquet or Zstd dependency.

## Build and link

Run from the repository root with Rust 1.86.0.

```sh
cargo +1.86.0 build --manifest-path crates/vrfkit-ffi/Cargo.toml --release --locked
```

Find the libraries in `crates/vrfkit-ffi/target/release` or
`$CARGO_TARGET_DIR/release` when overridden. On Linux, link the shared
library with `-lvrfkit_ffi` or name `libvrfkit_ffi.a` explicitly for static
linkage. On MSVC, use `vrfkit_ffi.dll.lib` with `vrfkit_ffi.dll` for dynamic
linkage or `vrfkit_ffi.lib` for static linkage. Static callers must also link
the native libraries reported for their target, in the order printed.

```sh
cargo +1.86.0 rustc --manifest-path crates/vrfkit-ffi/Cargo.toml --release --locked --lib -- --print=native-static-libs
```

Include the repository [license](../../LICENSE) and [notices](../../NOTICE.md)
when distributing the library.

## Inspect a replay

This client requests a redacted report and writes its exact byte range.

```c
#include "vrfkit.h"
#include <stdio.h>

int main(int argc, char **argv) {
    if (argc != 2 || vrfkit_abi_version() != VRFKIT_ABI_VERSION) return 2;
    VrfkitBuffer out;
    VrfkitStatus code = vrfkit_inspect_path(argv[1], true, &out);
    if (code != VRFKIT_STATUS_OK) {
        fprintf(stderr, "%s\n", vrfkit_status_message(code));
        return 1;
    }
    int failed = fwrite(out.ptr, 1, out.len, stdout) != out.len;
    vrfkit_buffer_free(out);
    return failed;
}
```

Pass an immutable, NUL-terminated UTF-8 path and a separate, aligned,
exclusive output slot. Keep the file stable during the call. The slot can
be uninitialized. Release any previous allocation before reuse. A failed
call clears a valid slot to `{NULL, 0}`.

Read exactly `len` bytes. Results have no added terminator. Return the
unchanged pair **by value, once**, to the same library instance with
`vrfkit_buffer_free(out)`. A null pointer or zero length is inert. Copy the
bytes before release if you need to retain them. The caller's stale copy
must never be freed again. Status messages are borrowed NUL-terminated ASCII
strings and remain valid until the library unloads.

## Borrow a replay from memory

The four additive entry points replace the path argument with
`const uint8_t *data, size_t len`. Options, status values, redaction, JSON,
gzip and output ownership match the corresponding file calls.

```c
VrfkitBuffer out;
VrfkitStatus code = vrfkit_inspect_bytes(data, len, true, &out);
if (code == VRFKIT_STATUS_OK) {
    /* Consume out.ptr[0..out.len) here. */
    vrfkit_buffer_free(out);
}
```

Use `vrfkit_validate_bytes`, `vrfkit_gameplay_bytes` or
`vrfkit_vrfview_bytes` for the other reports. Keep one initialized,
immutable allocation alive and disjoint from the output until return.
Null input or output yields `VRFKIT_STATUS_NULL_POINTER`. The inclusive
input limit is `VRFKIT_MAX_INPUT_BYTES` (256 MiB). Larger lengths return
`VRFKIT_STATUS_REPLAY` before any input access. A non-null empty buffer is
a malformed replay. The cap does not constrain file reads or output size.

ABI version 1 also covers older libraries with only file readers. Use a
build exporting all twelve symbols for the [Go](../../bindings/go/README.md)
or [C#](../../bindings/csharp/README.md) wrappers.

## Reports and errors

The version call returns the UTF-8 package version. Inspection, validation
and gameplay use compact UTF-8 JSON with `schema_version` 1 and no trailing LF.

- Inspection indexes checkpoint headers and returns `checkpoint_count`,
  `replay_info` and `header`. Redaction replaces `friendly_name`,
  `timestamp_ticks` and `header.replay_version.branch` with JSON null.
  Encryption keys and session identifiers are always omitted.
- Validation covers the main stream and skips checkpoint bodies. Status 0
  means a report was produced. Only `block_verdict` equal to `passed`
  indicates successful validation. Treat `failed`, `no_content_blocks`
  and unrecognized verdicts as unsuccessful. The report includes frame,
  packet, chunk, decode-error and partial-row counts.
- Gameplay reports `block_verdict`, `players`, `rounds`, `deaths`, `awarded_rounds`
  and `unknown_events`. Players and deaths use replay-local player state
  references. Unresolved references and unavailable round results are null.
- Viewer output is a redacted vrfview v1 bundle. Plain JSON has no trailing
  LF. The deterministic gzip member includes one LF. Pass 12 for the default
  sample rate or 0 to keep all distinct timestamps. Rates above 1000 return
  `VRFKIT_STATUS_INVALID_RATE` before the file is opened.

The C boundary converts Rust unwinds to status 7. It reclaims ordinary
string panic payloads and deliberately retains other payloads whose
destructors could panic. The process panic hook may run before recovery.
Keep unwinding enabled. Invalid pointers, allocator aborts and process
aborts are outside this recovery mechanism.

## Verify

```sh
cargo +1.86.0 test --manifest-path crates/vrfkit-ffi/Cargo.toml --locked
cargo +1.86.0 build --manifest-path crates/vrfkit-ffi/Cargo.toml --locked
lib="${CARGO_TARGET_DIR:-$PWD/crates/vrfkit-ffi/target}/debug"
cc -std=c11 -Wall -Wextra -Werror -Icrates/vrfkit-ffi/include \
  crates/vrfkit-ffi/tests/c_smoke.c -L"$lib" -lvrfkit_ffi -Wl,-rpath,"$lib" -o "$lib/smoke"
"$lib/smoke"
```

The Linux example tests shared linkage. The [client](tests/c_smoke.c) also
supports static linkage and C++17. It creates its own minimal synthetic
input in the working directory. Pass a stable replay containing an identified
player and movement as its sole argument for viewer JSON and gzip parity.
[viewer.txt](tests/viewer.txt) is a hexadecimal rendering of the synthetic
`vrf_testkit::movement::viewer_replay(Build::V1311)` data shared by both
wrapper suites. Rust tests check the fixture against the builder.

### Windows x64

After the release build, run these commands from the repository root in
x64 Developer PowerShell for Visual Studio. Check for twelve undecorated
exports, including the four `_bytes` readers. Both clients link the import
library and run beside the DLL.

```powershell
$crate = (Resolve-Path crates/vrfkit-ffi).Path
$target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { "$crate\target" }
Push-Location -LiteralPath "$target\release" -ErrorAction Stop
try {
    dumpbin /nologo /exports vrfkit_ffi.dll
    $flags = @('/nologo', '/W4', '/WX', '/MD', "/I$crate\include", 'vrfkit_ffi.dll.lib')
    cl @flags /std:c11 "/Tc$crate\tests\c_smoke.c" /Fe:smoke-c.exe
    if ($LASTEXITCODE) { throw 'C11 build failed' }
    .\smoke-c.exe
    if ($LASTEXITCODE) { throw 'C11 smoke failed' }
    cl @flags /std:c++17 /EHsc "/Tp$crate\tests\c_smoke.c" /Fe:smoke-cpp.exe
    if ($LASTEXITCODE) { throw 'C++17 build failed' }
    .\smoke-cpp.exe
    if ($LASTEXITCODE) { throw 'C++17 smoke failed' }
} finally {
    Pop-Location
}
```
