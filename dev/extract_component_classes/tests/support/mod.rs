#![forbid(unsafe_code)]

//! Tiny independent encoders for the records exercised by the tests.

pub const NULL: u64 = u64::MAX;
pub const ASSET: &str = "/Game/Widgets/Widget";
pub const NATIVE: &str = "/Script/Widgets.NodeComponent";

pub fn put(buf: &mut [u8], offset: usize, value: u32) {
    buf[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

pub fn id(text: &str) -> u64 {
    let bytes: Vec<_> = text
        .to_ascii_lowercase()
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    cityhasher::hash(bytes)
}

pub fn native(name: &str) -> u64 {
    (id(&name.replace(['.', ':'], "/")) & ((1 << 62) - 1)) | (1 << 62)
}

pub fn batch(words: &[&str]) -> Vec<u8> {
    let mut buf = (words.len() as u32).to_le_bytes().to_vec();
    if words.is_empty() {
        return buf;
    }
    buf.extend_from_slice(&[0; 4]);
    buf.extend(0xc1640000u64.to_le_bytes());
    buf.resize(16 + 8 * words.len(), 0);
    let mut raw = Vec::new();
    for word in words {
        let header = if word.is_ascii() {
            raw.extend_from_slice(word.as_bytes());
            word.len() as u16
        } else {
            raw.extend(word.encode_utf16().flat_map(u16::to_le_bytes));
            0x8000 | word.encode_utf16().count() as u16
        };
        buf.extend(header.to_be_bytes());
    }
    put(&mut buf, 4, raw.len() as u32);
    buf.extend(raw);
    buf
}

pub fn scripts() -> Vec<u8> {
    let root = "/Script/Widgets";
    let mut buf = batch(&[root, "BlueprintGeneratedClass", "NodeComponent"]);
    buf.extend(3u32.to_le_bytes());
    for (i, full) in [root, "/Script/Widgets.BlueprintGeneratedClass", NATIVE]
        .into_iter()
        .enumerate()
    {
        buf.extend((i as u64).to_le_bytes());
        buf.extend(native(full).to_le_bytes());
        buf.extend(if i == 0 { NULL } else { native(root) }.to_le_bytes());
        buf.extend(NULL.to_le_bytes());
    }
    buf
}

pub fn package() -> Vec<u8> {
    let mut data = vec![0; 52];
    data.extend(batch(&[
        ASSET,
        "Widget_C",
        "Default__Widget_C",
        "Current_GEN_VARIABLE",
        "Attached",
        "Remote_GEN_VARIABLE",
    ]));
    data.extend(0u64.to_le_bytes());
    let hash = data.len() as u32;
    data.extend(0x71u64.to_le_bytes());
    let exports = data.len() as u32;
    for (i, (number, outer, class, parent, public)) in [
        (
            0u32,
            NULL,
            native("/Script/Widgets.BlueprintGeneratedClass"),
            native(NATIVE),
            0x71u64,
        ),
        (0, NULL, 0, NULL, 0),
        (3, 1, native(NATIVE), NULL, 0),
        (0, 1, 0, NULL, 0),
        (0, NULL, 2u64 << 62, NULL, 0),
    ]
    .into_iter()
    .enumerate()
    {
        data.extend([0; 16]);
        data.extend((i as u32 + 1).to_le_bytes());
        data.extend(number.to_le_bytes());
        for word in [outer, class, parent, NULL, public, 0] {
            data.extend(word.to_le_bytes());
        }
    }
    let end = data.len() as u32;
    for (i, value) in [hash, exports, exports, end, end, end, end]
        .into_iter()
        .enumerate()
    {
        put(&mut data, 24 + i * 4, value);
    }
    data.extend(batch(&[ASSET]));
    data.extend(0u32.to_le_bytes());
    let len = data.len() as u32;
    put(&mut data, 4, len);
    data
}

fn string(out: &mut Vec<u8>, s: &str) {
    out.extend((s.len() as u32 + 1).to_le_bytes());
    out.extend(s.as_bytes());
    out.push(0);
}

pub fn directory(files: &[(&str, u32)]) -> Vec<u8> {
    let mut data = Vec::new();
    string(&mut data, "/");
    let none = u32::MAX;
    let count = files.len() as u32;
    for n in [
        1,
        none,
        none,
        none,
        if count == 0 { none } else { 0 },
        count,
    ] {
        data.extend(n.to_le_bytes());
    }
    for (i, (_, entry)) in files.iter().enumerate() {
        let idx = i as u32;
        data.extend(idx.to_le_bytes());
        data.extend(if idx + 1 == count { none } else { idx + 1 }.to_le_bytes());
        data.extend(entry.to_le_bytes());
    }
    data.extend(count.to_le_bytes());
    for (name, _) in files {
        string(&mut data, name);
    }
    data
}

/// A single stored chunk, fragmented across as many virtual blocks as needed.
pub fn toc(kind: u8, key: u64, n: usize, stride: usize, dir: &[u8]) -> Vec<u8> {
    let mut data = vec![0; 144];
    data[..16].copy_from_slice(b"-==--==--==--==-");
    data[16] = 5;
    let blocks = n.div_ceil(stride);
    for (i, v) in [144, 1, blocks, 12, 0, 32, stride, dir.len(), 1]
        .into_iter()
        .enumerate()
    {
        put(&mut data, 20 + 4 * i, v as u32);
    }
    data[56..64].copy_from_slice(&42u64.to_le_bytes());
    data[80] = if dir.is_empty() { 0 } else { 8 };
    data.extend(key.to_le_bytes());
    data.extend([0, 0, 0, kind]);
    data.extend([0; 5]);
    data.extend_from_slice(&(n as u64).to_be_bytes()[3..]);
    for offset in (0..n).step_by(stride) {
        data.extend_from_slice(&(offset as u64).to_le_bytes()[..5]);
        let size = (n - offset).min(stride) as u32;
        for _ in 0..2 {
            data.extend_from_slice(&size.to_le_bytes()[..3]);
        }
        data.push(0);
    }
    data.extend(dir);
    data.extend([0; 33]);
    data
}
