//! Native bindings for vrfkit. See include/vrfkit.h for ABI and ownership rules.

mod replay;

use std::ffi::{CStr, c_char};
use std::panic::{UnwindSafe, catch_unwind};
use std::ptr;

// Integer codes also admit unknown values from newer callers.
pub type VrfkitStatus = u32;
pub const VRFKIT_STATUS_OK: VrfkitStatus = 0;
pub const VRFKIT_STATUS_NULL_POINTER: VrfkitStatus = 1;
pub const VRFKIT_STATUS_INVALID_UTF8: VrfkitStatus = 2;
pub const VRFKIT_STATUS_INVALID_RATE: VrfkitStatus = 3;
pub const VRFKIT_STATUS_IO: VrfkitStatus = 4;
pub const VRFKIT_STATUS_REPLAY: VrfkitStatus = 5;
pub const VRFKIT_STATUS_SERIALIZATION: VrfkitStatus = 6;
pub const VRFKIT_STATUS_INTERNAL_PANIC: VrfkitStatus = 7;

#[repr(C)]
pub struct VrfkitBuffer {
    pub ptr: *mut u8,
    pub len: usize,
}

impl Default for VrfkitBuffer {
    fn default() -> Self {
        Self {
            ptr: ptr::null_mut(),
            len: 0,
        }
    }
}

fn guarded<T>(fallback: T, f: impl FnOnce() -> T + UnwindSafe) -> T {
    match catch_unwind(f) {
        Ok(result) => result,
        Err(payload) => {
            // An arbitrary panic payload can itself panic on drop.
            std::mem::forget(payload);
            fallback
        }
    }
}

type Output = Result<Vec<u8>, VrfkitStatus>;

/// # Safety
/// Non-null out must be aligned, writable and exclusive for the call.
unsafe fn output(
    out: *mut VrfkitBuffer,
    make: impl FnOnce() -> Output + UnwindSafe,
) -> VrfkitStatus {
    guarded(VRFKIT_STATUS_INTERNAL_PANIC, || {
        if out.is_null() {
            return VRFKIT_STATUS_NULL_POINTER;
        }
        // SAFETY: Caller supplies an output slot. Never read uninitialized storage.
        unsafe { out.write(VrfkitBuffer::default()) };
        match make() {
            Ok(bytes) => {
                if !bytes.is_empty() {
                    let len = bytes.len();
                    let ptr = Box::into_raw(bytes.into_boxed_slice()).cast::<u8>();
                    // SAFETY: The same slot remains exclusive until return.
                    unsafe { out.write(VrfkitBuffer { ptr, len }) };
                }
                VRFKIT_STATUS_OK
            }
            Err(status) => status,
        }
    })
}

/// # Safety
/// The output contract applies. A non-null path must be a readable, immutable
/// C string in a single allocation, disjoint from out, until return.
unsafe fn with_path(
    path: *const c_char,
    out: *mut VrfkitBuffer,
    read: impl FnOnce(&str) -> Output + UnwindSafe,
) -> VrfkitStatus {
    // SAFETY: Both contracts are forwarded from the path entry points.
    unsafe {
        output(out, || {
            if path.is_null() {
                return Err(VRFKIT_STATUS_NULL_POINTER);
            }
            let path = CStr::from_ptr(path)
                .to_str()
                .map_err(|_| VRFKIT_STATUS_INVALID_UTF8)?;
            read(path)
        })
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn vrfkit_abi_version() -> u32 {
    guarded(0, || 1)
}

#[unsafe(no_mangle)]
pub extern "C" fn vrfkit_status_message(code: VrfkitStatus) -> *const c_char {
    guarded(c"internal panic".as_ptr(), || {
        match code {
            VRFKIT_STATUS_OK => c"ok",
            VRFKIT_STATUS_NULL_POINTER => c"null pointer",
            VRFKIT_STATUS_INVALID_UTF8 => c"invalid UTF-8",
            VRFKIT_STATUS_INVALID_RATE => c"invalid sample rate",
            VRFKIT_STATUS_IO => c"input error",
            VRFKIT_STATUS_REPLAY => c"replay processing failed",
            VRFKIT_STATUS_SERIALIZATION => c"serialization failed",
            VRFKIT_STATUS_INTERNAL_PANIC => c"internal panic",
            _ => c"unknown status",
        }
        .as_ptr()
    })
}

/// Return the binding package version in UTF-8.
/// # Safety
/// Non-null out must be aligned, writable and exclusive for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vrfkit_version(out: *mut VrfkitBuffer) -> VrfkitStatus {
    // SAFETY: The caller supplies the output slot.
    unsafe { output(out, || Ok(env!("CARGO_PKG_VERSION").as_bytes().to_vec())) }
}

/// Read metadata and count checkpoints without decoding replay data.
/// # Safety
/// Non-null out must be aligned, writable and exclusive. A non-null path must
/// be a valid, immutable, disjoint C string for the duration of the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vrfkit_inspect_path(
    path_utf8: *const c_char,
    redact_identifiers: bool,
    out: *mut VrfkitBuffer,
) -> VrfkitStatus {
    // SAFETY: The caller guarantees the path and output contracts.
    unsafe { with_path(path_utf8, out, |p| replay::inspect(p, redact_identifiers)) }
}

/// Return a main-stream validation report. Check block_verdict on success.
/// # Safety
/// Same pointer requirements as [vrfkit_inspect_path].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vrfkit_validate_path(
    path_utf8: *const c_char,
    out: *mut VrfkitBuffer,
) -> VrfkitStatus {
    // SAFETY: The caller guarantees the path and output contracts.
    unsafe { with_path(path_utf8, out, replay::validate) }
}

/// Return a gameplay summary.
/// # Safety
/// Same pointer requirements as [vrfkit_inspect_path].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vrfkit_gameplay_path(
    path_utf8: *const c_char,
    out: *mut VrfkitBuffer,
) -> VrfkitStatus {
    // SAFETY: The caller guarantees the path and output contracts.
    unsafe { with_path(path_utf8, out, replay::gameplay) }
}

/// Return a vrfview v1 bundle, optionally gzip compressed.
/// # Safety
/// Same pointer requirements as [vrfkit_inspect_path].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vrfkit_vrfview_path(
    path_utf8: *const c_char,
    sample_hz: u16,
    gzip: bool,
    out: *mut VrfkitBuffer,
) -> VrfkitStatus {
    // SAFETY: The caller guarantees the path and output contracts.
    unsafe { with_path(path_utf8, out, |p| replay::viewer(p, sample_hz, gzip)) }
}

/// Release one output allocation. Null or empty buffers are ignored.
/// # Safety
/// A nonempty buffer must be an unchanged, live output from this library.
/// Release exactly once, with no concurrent or subsequent accesses.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vrfkit_buffer_free(buf: VrfkitBuffer) {
    guarded((), || {
        if !buf.ptr.is_null() && buf.len != 0 {
            let slice = ptr::slice_from_raw_parts_mut(buf.ptr, buf.len);
            // SAFETY: Reconstitute exactly the boxed slice transferred by output.
            unsafe { drop(Box::from_raw(slice)) };
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unwind_clears_output_and_never_drops_a_hostile_payload() {
        struct Payload;
        impl Drop for Payload {
            fn drop(&mut self) {
                panic!("secondary panic");
            }
        }
        let mut out = VrfkitBuffer {
            ptr: ptr::dangling_mut(),
            len: 99,
        };
        // SAFETY: out is a live exclusive slot. Its previous fields are never read.
        let status = unsafe { output(&mut out, || std::panic::panic_any(Payload)) };
        assert_eq!(status, VRFKIT_STATUS_INTERNAL_PANIC);
        assert!(out.ptr.is_null() && out.len == 0);
    }
}
