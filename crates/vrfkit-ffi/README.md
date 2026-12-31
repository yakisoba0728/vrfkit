# vrfkit C ABI 1

This standalone Rust package builds a shared library, a static library and an
rlib. The C11 and C++17 declarations are in [vrfkit.h](include/vrfkit.h).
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
python3 -B -S -W error -m dev.ci.bindings ffi
```

The Rust tests exercise report projections and unwinding. The second command
checks the dependency graph, header and eight shared exports, then builds and
runs [one client](tests/c_smoke.c) as C11 with both link modes and as C++17
with dynamic linkage. It generates its own synthetic input in the build
directory. To exercise successful viewer conversion, run each client again
with a replay containing an identified player and movement as its sole
argument. On Windows run from an MSVC developer shell.
