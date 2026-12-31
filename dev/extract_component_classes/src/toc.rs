#![forbid(unsafe_code)]

//! The v5 table of contents uses big-endian 40-bit virtual ranges and
//! little-endian 40/24/24-bit physical compression block descriptors.

use crate::Result;
use crate::binary::Reader;

pub const PACKAGE: u8 = 1;
pub const SCRIPTS: u8 = 5;

#[derive(Debug)]
pub struct Chunk {
    pub id: u64,
    pub kind: u8,
    pub start: u64,
    pub size: u64,
}

#[derive(Debug)]
pub struct Block {
    pub offset: u64,
    pub stored: usize,
    pub decoded: usize,
    pub method: u8,
}

#[derive(Debug)]
pub struct Toc {
    pub id: u64,
    pub stride: u64,
    pub chunks: Vec<Chunk>,
    pub blocks: Vec<Block>,
    pub codecs: Vec<String>,
    pub directory: Vec<u8>,
}

fn be40(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0, |n, &b| (n << 8) | u64::from(b))
}

fn le(bytes: &[u8]) -> u64 {
    bytes.iter().rev().fold(0, |n, &b| (n << 8) | u64::from(b))
}

struct Header {
    id: u64,
    stride: u32,
    flags: u8,
    entries: usize,
    blocks: usize,
    methods: usize,
    directory: usize,
    seeds: usize,
    overflow: usize,
}

impl Header {
    fn parse(r: &mut Reader<'_>) -> Result<Self> {
        if r.take(16)? != b"-==--==--==--==-" {
            return Err("utoc: bad magic".into());
        }
        let version = r.byte()?;
        r.skip(3)?;
        if version != 5 {
            return Err(format!(
                "utoc: TOC version {version}; only version 5 has been checked"
            ));
        }
        let size = r.u32()?;
        let entries = r.u32()? as usize;
        let blocks = r.u32()? as usize;
        let width = r.u32()?;
        let methods = r.u32()? as usize;
        let method_size = r.u32()?;
        let stride = r.u32()?;
        let directory = r.u32()? as usize;
        let partitions = r.u32()?;
        let id = r.u64()?;
        let key = r.array::<16>()?;
        let flags = r.byte()?;
        r.skip(3)?;
        let seeds = r.u32()? as usize;
        r.skip(8)?;
        let overflow = r.u32()? as usize;
        r.skip(44)?;
        if size != 144 || r.offset() != 144 {
            return Err(format!("utoc: header size {size}, expected 144"));
        }
        if width != 12 {
            return Err(format!(
                "utoc: compressed block entry size {width}, expected 12"
            ));
        }
        if flags & 2 != 0 {
            return Err("utoc: container is encrypted; this tool does not decrypt".into());
        }
        if key != [0; 16] {
            return Err("utoc: nonzero encryption key GUID on an unencrypted container".into());
        }
        if partitions > 1 {
            return Err(format!(
                "utoc: {partitions} partitions; only single-partition containers are read"
            ));
        }
        if stride == 0 {
            return Err("utoc: compression block size 0".into());
        }
        if stride > 1 << 24 {
            return Err(format!(
                "utoc: compression block size {stride} exceeds the 16777216-byte limit of a 24-bit block size"
            ));
        }
        if methods != 0 && method_size != 32 {
            return Err(format!(
                "utoc: method name width {method_size}, expected 32 for a nonempty table"
            ));
        }
        Ok(Self {
            id,
            stride,
            flags,
            entries,
            blocks,
            methods,
            directory,
            seeds,
            overflow,
        })
    }
}

impl Toc {
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader::new(bytes, "utoc");
        let h = Header::parse(&mut r)?;
        let ids = r.table(h.entries, 12)?.chunks_exact(12);
        let ranges = r.table(h.entries, 10)?.chunks_exact(10);
        r.table(h.seeds, 4)?;
        r.table(h.overflow, 4)?;
        let descriptors = r.table(h.blocks, 12)?.chunks_exact(12);
        let codecs = r
            .table(h.methods, 32)?
            .chunks_exact(32)
            .map(|slot| {
                let text = slot.split(|b| *b == 0).next().unwrap_or_default();
                String::from_utf8_lossy(text).into_owned()
            })
            .collect();
        if h.flags & 4 != 0 {
            let len = r.i32()?;
            if len < 0 {
                return Err(format!("utoc: negative signature size {len}"));
            }
            r.table(2, len as usize)?;
            r.table(h.blocks, 20)?;
        }
        let index = r.take(h.directory)?;
        let meta = h.entries.saturating_mul(33);
        if meta != r.left() {
            return Err(format!(
                "utoc: {} bytes after the directory index, expected {meta} ({} chunks x 33-byte meta); the layout does not match",
                r.left(),
                h.entries
            ));
        }
        let mut blocks = Vec::with_capacity(h.blocks);
        for (i, b) in descriptors.enumerate() {
            let method = b[11];
            if usize::from(method) > h.methods {
                return Err(format!(
                    "utoc: block {i}: compression method {method} out of range ({} declared)",
                    h.methods
                ));
            }
            blocks.push(Block {
                offset: le(&b[..5]),
                stored: le(&b[5..8]) as usize,
                decoded: le(&b[8..11]) as usize,
                method,
            });
        }
        let stride = u64::from(h.stride);
        let mut chunks = Vec::with_capacity(h.entries);
        for (i, (raw, range)) in ids.zip(ranges).enumerate() {
            let start = be40(&range[..5]);
            let size = be40(&range[5..]);
            // Each operand has only 40 bits. Empty chunks need no backing block.
            if size > 0 {
                let last = (start + size - 1) / stride;
                if last >= h.blocks as u64 {
                    return Err(format!(
                        "utoc: chunk {i} ends in block {last}, past the {} blocks declared",
                        h.blocks
                    ));
                }
            }
            chunks.push(Chunk {
                id: le(&raw[..8]),
                kind: raw[11],
                start,
                size,
            });
        }
        let directory = if h.flags & 8 == 0 {
            Vec::new()
        } else {
            index.to_vec()
        };
        Ok(Self {
            id: h.id,
            stride,
            chunks,
            blocks,
            codecs,
            directory,
        })
    }
}
