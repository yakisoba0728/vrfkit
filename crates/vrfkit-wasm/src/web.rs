//! Synchronous ABI for a fresh dedicated worker. No stringified errors,
//! metadata, filesystem access, or Wasm-backed result views cross this API.

use crate::{output, window::Window};
use js_sys::{ArrayBuffer, Function, Uint8Array, WebAssembly::Memory};
use std::io::{self, ErrorKind};
use vrfkit::vrfview::browser::{self, Failure};
use wasm_bindgen::{JsCast, prelude::*};

#[wasm_bindgen]
pub fn abi_version() -> u32 {
    1
}

#[wasm_bindgen(typescript_custom_section)]
const ABI: &str = r#"
export type ReadAt = (offset: number, length: number) => Uint8Array;
export type Progress = (phase: 1 | 2 | 3, done: number, total: number) => void;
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
    if !redact.is_undefined() && redact.as_bool() != Some(true) {
        return Err(JsValue::from(Failure::Privacy as u32));
    }
    convert(file_bytes, read_at, progress).map_err(|e| JsValue::from(e as u32))
}

fn check_memory() -> Result<(), Failure> {
    // 240 MiB soft stop. The final module also has a 4096-page maximum.
    if core::arch::wasm32::memory_size::<0>() >= 3840 {
        return Err(Failure::Budget);
    }
    Ok(())
}

fn convert(size: JsValue, read_at: &Function, progress: &Function) -> Result<Uint8Array, Failure> {
    let size = size.as_f64().ok_or(Failure::InputSize)?;
    check_memory()?;
    let memory = wasm_bindgen::memory().unchecked_into::<Memory>();
    let mut window = Window::new(size, |at: u32, dst: &mut [u8]| -> io::Result<()> {
        check_memory().map_err(|_| ErrorKind::OutOfMemory)?;
        if !read_at.is_function() {
            return Err(ErrorKind::InvalidData.into());
        }
        let want = dst.len() as u32;
        let bytes = read_at
            .call2(&JsValue::UNDEFINED, &at.into(), &want.into())
            .and_then(JsCast::dyn_into::<Uint8Array>)
            .map_err(|_| ErrorKind::InvalidData)?;
        check_memory().map_err(|_| ErrorKind::OutOfMemory)?;
        let buffer = bytes.buffer();
        if bytes.length() != want
            || bytes.byte_offset() != 0
            || !buffer.is_instance_of::<ArrayBuffer>()
            || buffer.byte_length() != want
            || buffer.resizable()
            || JsValue::from(buffer) == memory.buffer()
        {
            return Err(ErrorKind::InvalidData.into());
        }
        bytes.copy_to(dst);
        Ok(())
    })?;
    let bundle = browser::read(&mut window, |phase, done, total| {
        check_memory()?;
        if !progress.is_function() {
            return Err(Failure::Callback);
        }
        let response = progress
            .call3(
                &JsValue::UNDEFINED,
                &(phase as u32).into(),
                &done.into(),
                &total.into(),
            )
            .map_err(|_| Failure::Callback)?;
        if !response.is_undefined() {
            return Err(Failure::Callback);
        }
        check_memory()
    })?;
    drop(window);
    check_memory()?;
    let len = output::count(&bundle)?;
    let bytes = Uint8Array::new_with_length(len);
    output::write(&bundle, len, |at, chunk| {
        bytes.subarray(at, at + chunk.len() as u32).copy_from(chunk);
    })?;
    check_memory()?;
    Ok(bytes)
}
