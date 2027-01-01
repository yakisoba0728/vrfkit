#![deny(unsafe_op_in_unsafe_fn)]
#![deny(clippy::undocumented_unsafe_blocks)]

//! Native ABI 1. The C declarations and caller obligations are in
//! `include/vrfkit.h`. Only this module handles foreign pointers.

mod replay;
#[cfg(test)]
mod tests;

use replay::Source;
use std::ffi::{CStr, c_char};
use std::panic::{UnwindSafe, catch_unwind};
use std::ptr;

pub const VRFKIT_ABI_VERSION: u32 = 1;
/// Maximum input size accepted by the in-memory entry points.
pub const VRFKIT_MAX_INPUT_BYTES: usize = 256 << 20;

/// An integer so that even an unknown value is valid across the ABI.
pub type VrfkitStatus = u32;
pub const VRFKIT_STATUS_OK: VrfkitStatus = 0;
pub const VRFKIT_STATUS_NULL_POINTER: VrfkitStatus = 1;
pub const VRFKIT_STATUS_INVALID_UTF8: VrfkitStatus = 2;
pub const VRFKIT_STATUS_INVALID_RATE: VrfkitStatus = 3;
pub const VRFKIT_STATUS_IO: VrfkitStatus = 4;
pub const VRFKIT_STATUS_REPLAY: VrfkitStatus = 5;
pub const VRFKIT_STATUS_SERIALIZATION: VrfkitStatus = 6;
pub const VRFKIT_STATUS_INTERNAL_PANIC: VrfkitStatus = 7;

/// A single allocation released by passing the pair to [vrfkit_buffer_free].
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

type Output = Result<Vec<u8>, VrfkitStatus>;

fn guard<T: Copy>(failure: T, call: impl FnOnce() -> T + UnwindSafe) -> T {
    match catch_unwind(call) {
        Ok(value) => value,
        Err(payload) => {
            // Ordinary panic! strings can be reclaimed. Other payloads can
            // unwind again from Drop, so never run their destructors here.
            if !payload.is::<&'static str>() && !payload.is::<String>() {
                std::mem::forget(payload);
            }
            failure
        }
    }
}

/// # Safety
/// A non-null slot must be aligned, exclusive and writable for one buffer.
unsafe fn output(
    out: *mut VrfkitBuffer,
    produce: impl FnOnce() -> Output + UnwindSafe,
) -> VrfkitStatus {
    guard(VRFKIT_STATUS_INTERNAL_PANIC, || {
        if out.is_null() {
            return VRFKIT_STATUS_NULL_POINTER;
        }
        // SAFETY: The slot may be uninitialized. Write without reading or
        // dropping the old contents, before any fallible work.
        unsafe { out.write(VrfkitBuffer::default()) };
        let bytes = match produce() {
            Ok(bytes) => bytes,
            Err(code) => return code,
        };
        if !bytes.is_empty() {
            // A boxed slice needs just its length to recover the allocation.
            let len = bytes.len();
            let ptr = Box::into_raw(bytes.into_boxed_slice()).cast::<u8>();
            // SAFETY: The caller still grants exclusive access to this slot.
            unsafe { out.write(VrfkitBuffer { ptr, len }) };
        }
        VRFKIT_STATUS_OK
    })
}

/// # Safety
/// The slot follows [output]. A non-null path must be a readable C string,
/// immutable and disjoint from the output for the duration of the call.
unsafe fn path_output(
    path: *const c_char,
    out: *mut VrfkitBuffer,
    read: impl FnOnce(Source<'_>) -> Output + UnwindSafe,
) -> VrfkitStatus {
    let produce = || {
        if path.is_null() {
            return Err(VRFKIT_STATUS_NULL_POINTER);
        }
        // SAFETY: The caller keeps the string alive through the synchronous read.
        let name = unsafe { CStr::from_ptr(path) };
        read(Source::Path(
            name.to_str().map_err(|_| VRFKIT_STATUS_INVALID_UTF8)?,
        ))
    };
    // SAFETY: The slot contract is identical and produce cannot access it.
    unsafe { output(out, produce) }
}

/// # Safety
/// The slot follows [output]. For an accepted length, a non-null input must
/// cover one immutable, initialized allocation disjoint from the output.
unsafe fn bytes_output(
    data: *const u8,
    len: usize,
    out: *mut VrfkitBuffer,
    read: impl FnOnce(Source<'_>) -> Output + UnwindSafe,
) -> VrfkitStatus {
    let produce = || {
        if data.is_null() {
            return Err(VRFKIT_STATUS_NULL_POINTER);
        }
        // As for ReadError::InputLimit, report a replay error. Reject before
        // constructing a slice, including for unrepresentable lengths.
        if len > VRFKIT_MAX_INPUT_BYTES {
            return Err(VRFKIT_STATUS_REPLAY);
        }
        // SAFETY: The caller provides the live range, u8 has alignment one,
        // and the cap is below isize::MAX on supported native platforms.
        let bytes = unsafe { std::slice::from_raw_parts(data, len) };
        read(Source::Bytes(bytes))
    };
    // SAFETY: The caller provides a valid slot or null, disjoint from data.
    unsafe { output(out, produce) }
}

// SAFETY: The unmangled names below are reserved for this library.

/// Return the revision of the C interface.
#[unsafe(no_mangle)]
pub extern "C" fn vrfkit_abi_version() -> u32 {
    guard(0, || VRFKIT_ABI_VERSION)
}

/// Borrow a static ASCII message for any status. Never free this pointer.
#[unsafe(no_mangle)]
pub extern "C" fn vrfkit_status_message(code: VrfkitStatus) -> *const c_char {
    guard(c"internal panic".as_ptr(), || {
        let message = match code {
            VRFKIT_STATUS_OK => c"ok",
            VRFKIT_STATUS_NULL_POINTER => c"null pointer",
            VRFKIT_STATUS_INVALID_UTF8 => c"invalid UTF-8",
            VRFKIT_STATUS_INVALID_RATE => c"invalid sample rate",
            VRFKIT_STATUS_IO => c"input error",
            VRFKIT_STATUS_REPLAY => c"replay processing failed",
            VRFKIT_STATUS_SERIALIZATION => c"serialization failed",
            VRFKIT_STATUS_INTERNAL_PANIC => c"internal panic",
            _ => c"unknown status",
        };
        message.as_ptr()
    })
}

/// Write the package version without a terminator.
///
/// # Safety
/// A non-null output must be aligned, exclusive, writable and free of any
/// outstanding allocation. On success, release the result with [vrfkit_buffer_free].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vrfkit_version(out: *mut VrfkitBuffer) -> VrfkitStatus {
    // SAFETY: The caller supplies a valid output slot or null.
    unsafe { output(out, || Ok(env!("CARGO_PKG_VERSION").as_bytes().to_vec())) }
}

/// Return metadata and a checkpoint count as UTF-8 JSON.
///
/// # Safety
/// The output follows [vrfkit_version]. A non-null path must be readable
/// through its NUL in one allocation of at most isize::MAX bytes. Keep it
/// immutable and disjoint from the output until the call returns.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vrfkit_inspect_path(
    path_utf8: *const c_char,
    redact_identifiers: bool,
    out: *mut VrfkitBuffer,
) -> VrfkitStatus {
    let inspect = |source: Source<'_>| replay::inspect(source, redact_identifiers);
    // SAFETY: The caller guarantees both path and slot requirements.
    unsafe { path_output(path_utf8, out, inspect) }
}

/// Return a report. Inspect its `block_verdict` to determine validation success.
///
/// # Safety
/// The path and output must satisfy [vrfkit_inspect_path].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vrfkit_validate_path(
    path_utf8: *const c_char,
    out: *mut VrfkitBuffer,
) -> VrfkitStatus {
    // SAFETY: The caller upholds the shared path and slot contract.
    unsafe { path_output(path_utf8, out, replay::validate) }
}

/// Request the gameplay JSON projection.
///
/// # Safety
/// The path and output must satisfy [vrfkit_inspect_path].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vrfkit_gameplay_path(
    path_utf8: *const c_char,
    out: *mut VrfkitBuffer,
) -> VrfkitStatus {
    // SAFETY: Both pointers follow the same contract as the metadata call.
    unsafe { path_output(path_utf8, out, replay::gameplay) }
}

/// Request a viewer bundle at 0 (all distinct timestamps) or 1..=1000 Hz.
///
/// # Safety
/// The path and output must satisfy [vrfkit_inspect_path].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vrfkit_vrfview_path(
    path_utf8: *const c_char,
    sample_hz: u16,
    gzip: bool,
    out: *mut VrfkitBuffer,
) -> VrfkitStatus {
    let viewer = |source: Source<'_>| replay::viewer(source, sample_hz, gzip);
    // SAFETY: Neither scalar option changes the path or slot preconditions.
    unsafe { path_output(path_utf8, out, viewer) }
}

/// Inspect a borrowed replay with the same redaction as [vrfkit_inspect_path].
///
/// # Safety
/// The output follows [vrfkit_version]. For len <= [VRFKIT_MAX_INPUT_BYTES],
/// non-null data must be readable for len initialized bytes in one allocation,
/// immutable and disjoint from out until return. Null data is always rejected.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vrfkit_inspect_bytes(
    data: *const u8,
    len: usize,
    redact_identifiers: bool,
    out: *mut VrfkitBuffer,
) -> VrfkitStatus {
    // SAFETY: The caller guarantees the input range and output slot.
    unsafe {
        bytes_output(data, len, out, |source| {
            replay::inspect(source, redact_identifiers)
        })
    }
}

/// Return the same main-stream report as [vrfkit_validate_path].
///
/// # Safety
/// The buffer and output must satisfy [vrfkit_inspect_bytes].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vrfkit_validate_bytes(
    data: *const u8,
    len: usize,
    out: *mut VrfkitBuffer,
) -> VrfkitStatus {
    // SAFETY: The caller guarantees the input range and output slot.
    unsafe { bytes_output(data, len, out, replay::validate) }
}

/// Return the same gameplay projection as [vrfkit_gameplay_path].
///
/// # Safety
/// The buffer and output must satisfy [vrfkit_inspect_bytes].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vrfkit_gameplay_bytes(
    data: *const u8,
    len: usize,
    out: *mut VrfkitBuffer,
) -> VrfkitStatus {
    // SAFETY: The caller guarantees the input range and output slot.
    unsafe { bytes_output(data, len, out, replay::gameplay) }
}

/// Return JSON or gzip with the same options as [vrfkit_vrfview_path].
///
/// # Safety
/// The buffer and output must satisfy [vrfkit_inspect_bytes].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vrfkit_vrfview_bytes(
    data: *const u8,
    len: usize,
    sample_hz: u16,
    gzip: bool,
    out: *mut VrfkitBuffer,
) -> VrfkitStatus {
    // SAFETY: The caller guarantees the input range and output slot.
    unsafe {
        bytes_output(data, len, out, |source| {
            replay::viewer(source, sample_hz, gzip)
        })
    }
}

/// Release an output by value. A null pointer or zero length is inert.
///
/// # Safety
/// Otherwise supply a live, unchanged pair from this instance exactly once.
/// No one may access the allocation during or after this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vrfkit_buffer_free(buf: VrfkitBuffer) {
    guard((), || {
        if buf.ptr.is_null() || buf.len == 0 {
            return;
        }
        let allocation = ptr::slice_from_raw_parts_mut(buf.ptr, buf.len);
        // SAFETY: The original pointer and length reconstruct the unique
        // Box<[u8]> transferred by output, using the same allocator.
        unsafe { drop(Box::from_raw(allocation)) };
    });
}

#[cfg(test)]
fn validate_slot(path: &CStr, out: Option<&mut VrfkitBuffer>) -> VrfkitStatus {
    let slot = out.map_or(ptr::null_mut(), ptr::from_mut);
    // SAFETY: The path is a live, immutable C string. The slot is either
    // null or an exclusive, disjoint reference for the duration of the call.
    unsafe { vrfkit_validate_path(path.as_ptr(), slot) }
}

#[test]
fn a_panicking_reader_cannot_unwind_through_the_c_abi() {
    struct PanicOnDrop;

    impl Drop for PanicOnDrop {
        fn drop(&mut self) {
            panic!("unexpected payload drop");
        }
    }

    // An uncaught unwind through this non-unwinding ABI aborts the test.
    extern "C" fn probe(out: &mut VrfkitBuffer) -> VrfkitStatus {
        // SAFETY: The literal stays live and separate from the exclusive slot.
        unsafe {
            path_output(c"test".as_ptr(), out, |_| {
                std::panic::panic_any(PanicOnDrop)
            })
        }
    }

    let mut out = VrfkitBuffer {
        ptr: ptr::dangling_mut(),
        len: 1,
    };
    assert_eq!(probe(&mut out), VRFKIT_STATUS_INTERNAL_PANIC);
    assert!(out.ptr.is_null() && out.len == 0);
}

#[test]
fn bytes_boundary_checks_size_before_borrow_and_contains_panics() {
    let mut out = VrfkitBuffer::default();
    let data = [0u8];
    // SAFETY: Oversized inputs require no backing bytes. The final call
    // uses the actual array length. All calls have an exclusive output.
    unsafe {
        for len in [VRFKIT_MAX_INPUT_BYTES + 1, usize::MAX] {
            assert_eq!(
                bytes_output(data.as_ptr(), len, &mut out, |_| panic!("unexpected read")),
                VRFKIT_STATUS_REPLAY
            );
            assert!(out.ptr.is_null() && out.len == 0);
        }
        assert_eq!(
            bytes_output(data.as_ptr(), data.len(), &mut out, |_| panic!("reader")),
            VRFKIT_STATUS_INTERNAL_PANIC
        );
        assert!(out.ptr.is_null() && out.len == 0);
    }
}
