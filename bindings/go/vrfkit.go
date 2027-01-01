// Package vrfkit reads replays synchronously through the native vrfkit C ABI.
// Results are Go-owned JSON or gzip bytes. Keep input slices unchanged during calls.
package vrfkit

/*
#cgo CFLAGS: -I${SRCDIR}/../../crates/vrfkit-ffi/include
#cgo !windows LDFLAGS: -lvrfkit_ffi
// Select the DLL import library. Plain -lvrfkit_ffi can pick MSVC's static vrfkit_ffi.lib.
#cgo windows LDFLAGS: -lvrfkit_ffi.dll
#include <stdlib.h>
#include <vrfkit.h>
*/
import "C"

import (
	"errors"
	"strings"
	"unsafe"
)

// MaxInputBytes is the inclusive limit for in-memory readers.
const MaxInputBytes = C.VRFKIT_MAX_INPUT_BYTES

// Status is an ABI 1 result code.
type Status uint32

const (
	StatusOK            Status = C.VRFKIT_STATUS_OK
	StatusNullPointer   Status = C.VRFKIT_STATUS_NULL_POINTER
	StatusInvalidUTF8   Status = C.VRFKIT_STATUS_INVALID_UTF8
	StatusInvalidRate   Status = C.VRFKIT_STATUS_INVALID_RATE
	StatusIO            Status = C.VRFKIT_STATUS_IO
	StatusReplay        Status = C.VRFKIT_STATUS_REPLAY
	StatusSerialization Status = C.VRFKIT_STATUS_SERIALIZATION
	StatusInternalPanic Status = C.VRFKIT_STATUS_INTERNAL_PANIC
)

// Error carries the native status without disclosing paths or replay data.
type Error struct{ Status Status }

func (e *Error) Error() string {
	return "vrfkit: " + C.GoString(C.vrfkit_status_message(C.VrfkitStatus(e.Status)))
}

// ErrPathNUL prevents silent path truncation at the C boundary.
var ErrPathNUL = errors.New("vrfkit: path contains NUL")

func result(status C.VrfkitStatus, out *C.VrfkitBuffer) ([]byte, error) {
	if status != C.VRFKIT_STATUS_OK {
		return nil, &Error{Status(status)}
	}
	defer C.vrfkit_buffer_free(*out)
	// A Rust slice fits a native signed word. Preserve size_t throughout
	// instead of narrowing large viewer bundles to a C int.
	src := unsafe.Slice((*byte)(unsafe.Pointer(out.ptr)), out.len)
	return append([]byte(nil), src...), nil
}

func withPath(path string, read func(*C.char, *C.VrfkitBuffer) C.VrfkitStatus) ([]byte, error) {
	if strings.IndexByte(path, 0) >= 0 {
		return nil, ErrPathNUL
	}
	name := C.CString(path)
	defer C.free(unsafe.Pointer(name))
	var out C.VrfkitBuffer
	return result(read(name, &out), &out)
}

func input(data []byte) *C.uint8_t {
	// nil maps to NULL. Give a non-nil empty slice a stable address so the
	// native reader can report malformed input separately from NULL.
	if data != nil && len(data) == 0 {
		return new(C.uint8_t)
	}
	return (*C.uint8_t)(unsafe.Pointer(unsafe.SliceData(data)))
}

// ABIVersion returns the native interface revision.
func ABIVersion() uint32 { return uint32(C.vrfkit_abi_version()) }

// Version returns the native package version.
func Version() (string, error) {
	var out C.VrfkitBuffer
	data, err := result(C.vrfkit_version(&out), &out)
	return string(data), err
}

// InspectPath returns metadata and a checkpoint count. Use redact for public output.
func InspectPath(path string, redact bool) ([]byte, error) {
	return withPath(path, func(p *C.char, out *C.VrfkitBuffer) C.VrfkitStatus {
		return C.vrfkit_inspect_path(p, C.bool(redact), out)
	})
}

// InspectBytes is the in-memory equivalent of InspectPath.
func InspectBytes(data []byte, redact bool) ([]byte, error) {
	var out C.VrfkitBuffer
	return result(C.vrfkit_inspect_bytes(input(data), C.size_t(len(data)), C.bool(redact), &out), &out)
}

// ValidatePath returns the main-stream report. Only block_verdict "passed" indicates success.
func ValidatePath(path string) ([]byte, error) {
	return withPath(path, func(p *C.char, out *C.VrfkitBuffer) C.VrfkitStatus {
		return C.vrfkit_validate_path(p, out)
	})
}

// ValidateBytes is the in-memory equivalent of ValidatePath.
func ValidateBytes(data []byte) ([]byte, error) {
	var out C.VrfkitBuffer
	return result(C.vrfkit_validate_bytes(input(data), C.size_t(len(data)), &out), &out)
}

// GameplayPath returns compact gameplay JSON with replay-local player references.
func GameplayPath(path string) ([]byte, error) {
	return withPath(path, func(p *C.char, out *C.VrfkitBuffer) C.VrfkitStatus {
		return C.vrfkit_gameplay_path(p, out)
	})
}

// GameplayBytes is the in-memory equivalent of GameplayPath.
func GameplayBytes(data []byte) ([]byte, error) {
	var out C.VrfkitBuffer
	return result(C.vrfkit_gameplay_bytes(input(data), C.size_t(len(data)), &out), &out)
}

// VrfviewPath returns redacted viewer JSON or gzip. Use 0 for all timestamps or 1..1000 Hz.
func VrfviewPath(path string, sampleHz uint16, gzip bool) ([]byte, error) {
	return withPath(path, func(p *C.char, out *C.VrfkitBuffer) C.VrfkitStatus {
		return C.vrfkit_vrfview_path(p, C.uint16_t(sampleHz), C.bool(gzip), out)
	})
}

// VrfviewBytes is the in-memory equivalent of VrfviewPath.
func VrfviewBytes(data []byte, sampleHz uint16, gzip bool) ([]byte, error) {
	var out C.VrfkitBuffer
	return result(C.vrfkit_vrfview_bytes(input(data), C.size_t(len(data)), C.uint16_t(sampleHz), C.bool(gzip), &out), &out)
}
