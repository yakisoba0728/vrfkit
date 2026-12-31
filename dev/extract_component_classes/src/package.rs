#![forbid(unsafe_code)]

//! Read the compact cooked header. Bundle payloads are deliberately left on disk.

use crate::Result;
use crate::binary::{Name, Reader, names, numbered};

#[derive(Debug)]
pub struct Export {
    pub name: Name,
    pub outer: u64,
    pub class: u64,
    pub parent: u64,
    pub public_hash: u64,
}

#[derive(Debug)]
pub struct Package {
    pub path: String,
    pub strings: Vec<String>,
    pub exports: Vec<Export>,
    pub imports: Vec<String>,
    pub hashes: Vec<u64>,
}

pub const SUMMARY: usize = 52;
const RECORD: usize = 72;

pub fn header_size(bytes: &[u8]) -> Result<usize> {
    let mut r = Reader::new(bytes, "package summary");
    let versioned = r.u32()?;
    if versioned != 0 {
        return Err(format!(
            "package summary: versioning info flag {versioned}; cooked packages without it are the only kind checked"
        ));
    }
    Ok(r.u32()? as usize)
}

fn records<'a>(
    body: &'a [u8],
    size: usize,
    label: &str,
) -> Result<std::slice::ChunksExact<'a, u8>> {
    let chunks = body.chunks_exact(size);
    if !chunks.remainder().is_empty() {
        return Err(format!(
            "package summary: {label} is {} bytes, not a multiple of {size}",
            body.len()
        ));
    }
    Ok(chunks)
}

impl Package {
    pub fn parse(data: &[u8]) -> Result<Self> {
        let len = header_size(data)?;
        let header = data.get(..len).ok_or_else(|| {
            format!(
                "package summary: header size {len} but only {} bytes supplied",
                data.len()
            )
        })?;
        let mut r = Reader::new(header, "package summary");
        r.skip(8)?;
        let package_name = Name::read(&mut r)?;
        r.skip(8)?;
        let mut limits = [0usize; 7];
        let mut prev = SUMMARY;
        for boundary in &mut limits {
            let offset = r.i32()?;
            if offset < 0 || !(prev..=len).contains(&(offset as usize)) {
                return Err(format!(
                    "package summary: offset {offset} is out of order (after {prev}, header {len})"
                ));
            }
            *boundary = offset as usize;
            prev = *boundary;
        }
        let [hash, import, export, bundles, _, _, imported] = limits;
        let mut map = Reader::new(&header[SUMMARY..hash], "package name map");
        let strings = names(&mut map)?;
        let path = package_name.render(&strings)?;
        let bulk = i64::from_le_bytes(map.array()?);
        if usize::try_from(bulk) != Ok(map.left()) {
            return Err(format!(
                "package summary: invalid bulk data map size {bulk}, expected {}",
                map.left()
            ));
        }

        let hashes = records(&header[hash..import], 8, "public export hashes")?
            .map(|row| u64::from_le_bytes(row.try_into().expect("eight-byte hash")))
            .collect();
        // Imports carry object indices that are not used here. Still reject partial records.
        let _import_map = records(&header[import..export], 8, "import map")?;
        let mut exports = Vec::new();
        let rows = records(&header[export..bundles], RECORD, "export map")?;
        exports.reserve_exact(rows.len());
        for row in rows {
            let mut entry = Reader::new(row, "export map");
            entry.skip(16)?;
            let name = Name::read(&mut entry)?;
            name.base(&strings)?;
            let outer = entry.u64()?;
            let class = entry.u64()?;
            let parent = entry.u64()?;
            entry.skip(8)?;
            let public_hash = entry.u64()?;
            exports.push(Export {
                name,
                outer,
                class,
                parent,
                public_hash,
            });
        }
        let mut tail = Reader::new(&header[imported..], "imported package names");
        let mut imports = names(&mut tail)?;
        for name in &mut imports {
            let number = tail.u32()?;
            if number != 0 {
                *name = numbered(name, number);
            }
        }
        if tail.left() != 0 {
            return Err(format!(
                "package summary: {} bytes after the imported package names, before the header ends",
                tail.left()
            ));
        }
        Ok(Self {
            path,
            strings,
            exports,
            imports,
            hashes,
        })
    }

    pub fn local(&self, index: u64) -> Option<&Export> {
        if index >> 62 != 0 {
            return None;
        }
        self.exports.get(usize::try_from(index).ok()?)
    }
}
