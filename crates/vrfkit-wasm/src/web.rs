#![forbid(unsafe_code)]

//! Bind only primitive arguments and the two synchronous callbacks.

use crate::{
    Failure, output,
    window::{Window, convert_bounded_stream},
};
use js_sys::{ArrayBuffer, Function, Uint8Array, WebAssembly::Memory};
use std::io::{self, ErrorKind};
use wasm_bindgen::{JsCast, prelude::*};

#[wasm_bindgen]
pub fn abi_version() -> u32 {
    1
}

#[wasm_bindgen(typescript_custom_section)]
const TYPES: &str = r#"
export type Progress = (phase: 1 | 2 | 3, done: number, total: number) => void;
export type ReadAt = (offset: number, length: number) => Uint8Array;
export function convert_vrf_to_vrfview_json(
    fileBytes: number, readAt: ReadAt, progress: Progress, redact?: true
): Uint8Array;
"#;

#[wasm_bindgen(skip_typescript)]
pub fn convert_vrf_to_vrfview_json(
    file_bytes: JsValue,
    read_at: &Function,
    progress: &Function,
    redact: JsValue,
) -> Result<Uint8Array, JsValue> {
    let result = if redact.is_undefined() || redact.as_bool() == Some(true) {
        run(file_bytes, read_at, progress)
    } else {
        Err(Failure::Privacy)
    };
    result.map_err(|code| (code as u32).into())
}

fn budget() -> Result<(), Failure> {
    if core::arch::wasm32::memory_size::<0>() >= 3840 {
        return Err(Failure::Budget);
    }
    Ok(())
}

fn ranges(read: &Function) -> impl FnMut(u32, &mut [u8]) -> io::Result<()> + '_ {
    let memory: Memory = wasm_bindgen::memory().unchecked_into();
    // The import allowlist excludes WeakSet. Keep only JS handles for the
    // two forward passes, dropped with the window before allocating output.
    let mut seen: Vec<JsValue> = Vec::new();
    move |offset, dest| {
        budget().map_err(|_| ErrorKind::OutOfMemory)?;
        if !read.is_function() {
            return Err(ErrorKind::InvalidData.into());
        }
        let size = dest.len() as u32;
        let view = read
            .call2(&JsValue::UNDEFINED, &offset.into(), &size.into())
            .and_then(JsCast::dyn_into::<Uint8Array>)
            .map_err(|_| ErrorKind::InvalidData)?;
        budget().map_err(|_| ErrorKind::OutOfMemory)?;
        let buffer = view.buffer();
        if view.length() != size
            || view.byte_offset() != 0
            || !buffer.is_instance_of::<ArrayBuffer>()
            || buffer.byte_length() != size
            || buffer.resizable()
        {
            return Err(ErrorKind::InvalidData.into());
        }
        let handle = JsValue::from(buffer);
        if handle == memory.buffer() || seen.contains(&handle) {
            return Err(ErrorKind::InvalidData.into());
        }
        // Forward traversal and checkpoint skips cannot require more
        // than two complete sets of windows, including each short tail.
        if seen.len()
            >= 2 * vrfkit::browser::MAX_INPUT_BYTES as usize / vrfkit::browser::MAX_WINDOW_BYTES
        {
            return Err(ErrorKind::OutOfMemory.into());
        }
        seen.try_reserve(1).map_err(|_| ErrorKind::OutOfMemory)?;
        seen.push(handle);
        view.copy_to(dest);
        Ok(())
    }
}

fn run(size: JsValue, read: &Function, notify: &Function) -> Result<Uint8Array, Failure> {
    let size = size.as_f64().ok_or(Failure::InputSize)?;
    budget()?;
    let source = Window::new(size, ranges(read))?;
    let (bundle, size) = convert_bounded_stream(source, |phase, done, total| {
        budget()?;
        if !notify.is_function() {
            return Err(Failure::Callback);
        }
        let value = notify
            .call3(
                &JsValue::UNDEFINED,
                &phase.into(),
                &done.into(),
                &total.into(),
            )
            .map_err(|_| Failure::Callback)?;
        if !value.is_undefined() {
            return Err(Failure::Callback);
        }
        budget()
    })?;
    budget()?;
    let result = Uint8Array::new_with_length(size);
    output::write(
        |sink| bundle.write_json(sink).map_err(io::Error::other),
        size,
        |offset, data| {
            result
                .subarray(offset, offset + data.len() as u32)
                .copy_from(data);
        },
    )?;
    budget()?;
    Ok(result)
}
