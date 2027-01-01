# vrfkit for Go

The module `github.com/yakisoba0728/vrfkit/bindings/go` uses cgo and Go 1.20
or later. It requires the native ABI 1 library with the four byte readers.
The module contains no native binaries.

## Build and test

Run from the repository root on Linux with a C compiler and Rust 1.86.0.

```sh
export CARGO_TARGET_DIR="$PWD/target/ffi"
cargo +1.86.0 build --manifest-path crates/vrfkit-ffi/Cargo.toml --release --locked
export CGO_ENABLED=1
export CGO_LDFLAGS="-L$CARGO_TARGET_DIR/release"
export LD_LIBRARY_PATH="$CARGO_TARGET_DIR/release${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
cd bindings/go
go test -count=1 ./...
```

On Windows x64, use the MSVC Rust toolchain and put x64 MinGW-w64 GCC on
`PATH` for cgo. Run in PowerShell from the repository root.

```powershell
if (!$env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR = "$PWD\target\ffi" }
cargo +1.86.0 build --manifest-path crates/vrfkit-ffi/Cargo.toml --release --locked
$lib = (Resolve-Path "$env:CARGO_TARGET_DIR\release").Path
$env:CGO_ENABLED = '1'
$env:CGO_LDFLAGS = '"-L' + $lib.Replace('\', '/') + '"'
$env:PATH = "$lib;$env:PATH"
go -C bindings/go test -count=1 ./...
```

MinGW uses `-lvrfkit_ffi.dll` to find the MSVC import library
`vrfkit_ffi.dll.lib` at link time. Keep it in the directory named by `-L`.
At run time Windows needs `vrfkit_ffi.dll` beside the executable or on `PATH`.
The same Cargo build also produces `vrfkit_ffi.lib`, a static archive.

The checkout supplies the include directory. For use from a downloaded Go
module, install both `vrfkit.h` and `vrfkit_bytes.h` in the compiler search
path or set `CGO_CFLAGS="-I/path/to/include"`. Make the matching shared
library available to the runtime loader. On macOS use `DYLD_LIBRARY_PATH`.
Linking requires a library for the same architecture as the Go process.

## Read a replay

```go
import (
    "errors"
    "fmt"

    vrfkit "github.com/yakisoba0728/vrfkit/bindings/go"
)

func inspect(data []byte) ([]byte, error) {
    doc, err := vrfkit.InspectBytes(data, true)
    var native *vrfkit.Error
    if errors.As(err, &native) {
        return nil, fmt.Errorf("status %d: %w", native.Status, err)
    }
    return doc, err
}
```

| File | Memory | Result |
| --- | --- | --- |
| `InspectPath(path, redact)` | `InspectBytes(data, redact)` | Metadata JSON. Use `true` to redact identifiers. |
| `ValidatePath(path)` | `ValidateBytes(data)` | Validation JSON. Check that `block_verdict` is `"passed"`. |
| `GameplayPath(path)` | `GameplayBytes(data)` | Compact gameplay JSON with local player references. |
| `VrfviewPath(path, hz, gzip)` | `VrfviewBytes(data, hz, gzip)` | Redacted JSON or gzip. Use 12 Hz by default, 0 for all timestamps, or 1 to 1000 Hz. |

Each call returns `([]byte, error)`. Input is borrowed synchronously and
must remain unchanged until return. The wrapper copies the result into
Go memory and frees the native buffer. A nil slice yields `StatusNullPointer`.
Empty input and input over `MaxInputBytes` (256 MiB) yield `StatusReplay`
with valid options. Paths must be UTF-8. Embedded NUL yields `ErrPathNUL`.
`ABIVersion()` and `Version()` query the loaded library.

Tests use the synthetic viewer fixture from the source checkout. See the
[native contract](../../crates/vrfkit-ffi/README.md) for ownership, privacy
and distribution details.
