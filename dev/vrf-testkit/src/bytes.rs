//! Little-endian primitives for the byte-aligned replay archive.
#![forbid(unsafe_code)]

pub(crate) fn count(len: usize) -> u32 {
    len.try_into().expect("fixture count must fit u32")
}

pub(crate) fn size(len: usize) -> i32 {
    len.try_into().expect("fixture size must fit i32")
}

pub(crate) fn packed_bytes(mut value: u32) -> impl Iterator<Item = u8> {
    let mut pending = true;
    std::iter::from_fn(move || {
        if !pending {
            return None;
        }
        let low = (value as u8) << 1;
        value >>= 7;
        pending = value != 0;
        Some(low | u8::from(pending))
    })
}

pub fn add_int_packed(out: &mut Vec<u8>, value: u32) {
    out.extend(packed_bytes(value));
}

macro_rules! number {
    ($name:ident, $type:ty) => {
        #[doc = concat!("Append a little-endian ", stringify!($type), ".")]
        pub fn $name(out: &mut Vec<u8>, value: $type) {
            out.extend(value.to_le_bytes());
        }
    };
}

number!(add_u16, u16);
number!(add_u32, u32);
number!(add_u64, u64);
number!(add_i32, i32);
number!(add_i64, i64);
number!(add_f32, f32);
number!(add_f64, f64);

pub fn add_guid(out: &mut Vec<u8>, words: [u32; 4]) {
    for word in words {
        add_u32(out, word);
    }
}

/// Positive byte length, including the terminating NUL.
pub fn add_fstring(out: &mut Vec<u8>, text: &str) {
    add_i32(out, size(text.len() + 1));
    out.extend_from_slice(text.as_bytes());
    out.push(0);
}

/// Negative count of UTF-16 code units, including the terminating NUL.
pub fn add_fstring_utf16(out: &mut Vec<u8>, text: &str) {
    let start = out.len();
    out.extend([0; 4]);
    for unit in text.encode_utf16().chain([0]) {
        add_u16(out, unit);
    }
    let units = size((out.len() - start - 4) / 2);
    out[start..start + 4].copy_from_slice(&(-units).to_le_bytes());
}

pub(crate) fn add_blob(out: &mut Vec<u8>, bytes: &[u8]) {
    add_i32(out, size(bytes.len()));
    out.extend_from_slice(bytes);
}
