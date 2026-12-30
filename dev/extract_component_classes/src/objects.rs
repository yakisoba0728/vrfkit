#![forbid(unsafe_code)]

//! Script objects use global indices with a 62-bit path hash. Package imports
//! instead carry a pair of indices and retain all 64 bits of the package hash.

use crate::Result;
use crate::binary::{Name, Reader, names};
use std::collections::HashMap;

pub const INDEX: u64 = (1_u64 << 62) - 1;

fn fold(value: char, script: bool) -> char {
    if script && matches!(value, ':' | '.') {
        return '/';
    }
    let mut lower = value.to_lowercase();
    match (lower.next(), lower.next()) {
        (Some(ch), None) => ch,
        _ => value,
    }
}

fn hash(text: &str, script: bool) -> u64 {
    let mut local = [0; 192];
    if text.is_ascii() && text.len() <= local.len() / 2 {
        let words = &mut local[..text.len() * 2];
        for (word, b) in words.chunks_exact_mut(2).zip(text.bytes()) {
            word[0] = if script && matches!(b, b'.' | b':') {
                b'/'
            } else {
                b.to_ascii_lowercase()
            };
        }
        return cityhasher::hash(words);
    }
    let mut data = Vec::with_capacity(text.len() * 2);
    for c in text.chars() {
        for &unit in fold(c, script).encode_utf16(&mut [0; 2]).iter() {
            data.extend_from_slice(&unit.to_le_bytes());
        }
    }
    cityhasher::hash(data)
}

pub fn package_id(name: &str) -> u64 {
    hash(name, false)
}

pub fn script_id(name: &str) -> u64 {
    (hash(name, true) & INDEX) | (1 << 62)
}

pub fn path<S: AsRef<str>>(
    package: Option<&str>,
    mut index: u64,
    find: impl Fn(u64) -> Option<(u64, S)>,
) -> Option<String> {
    let base = usize::from(package.is_some());
    let mut parts = Vec::new();
    while index >> 62 != 3 {
        if base + parts.len() > 64 {
            return None;
        }
        let (outer, name) = find(index)?;
        parts.push(name);
        index = outer;
    }
    if parts.is_empty() {
        return None;
    }
    let mut name = package.unwrap_or_default().to_owned();
    for (depth, part) in (base..).zip(parts.into_iter().rev()) {
        if depth != 0 {
            name.push(if depth == 2 { ':' } else { '.' });
        }
        name.push_str(part.as_ref());
    }
    Some(name)
}

/// Materialize only paths verified against their own stored ID. A parseable
/// entry can still fail a name, outer-chain or hash consistency check.
#[derive(Debug, Default)]
pub struct Scripts {
    paths: HashMap<u64, String>,
    pub total: usize,
    pub resolved: usize,
}

impl Scripts {
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader::new(bytes, "script objects");
        let strings = names(&mut r)?;
        let total = r.count(32)?;
        let mut nodes = HashMap::with_capacity(total);
        for i in 0..total {
            let label = Name::read(&mut r)?.render(&strings)?;
            let index = r.u64()?;
            let outer = r.u64()?;
            r.skip(8)?;
            if index >> 62 != 1 {
                return Err(format!(
                    "script objects: entry {i} ({label}) has global index {index:#x}, not a script import"
                ));
            }
            if nodes.insert(index, (outer, label)).is_some() {
                return Err(format!(
                    "script objects: global index {index:#x} appears twice"
                ));
            }
        }
        if r.left() != 0 {
            return Err(format!(
                "script objects: {} bytes left after {total} entries",
                r.left()
            ));
        }
        let mut paths = HashMap::with_capacity(total);
        let mut resolved = 0;
        for &id in nodes.keys() {
            let Some(full) = path(None, id, |i| nodes.get(&i).map(|(parent, s)| (*parent, s)))
            else {
                continue;
            };
            resolved += 1;
            if script_id(&full) == id {
                paths.insert(id, full);
            }
        }
        Ok(Self {
            paths,
            total,
            resolved,
        })
    }

    pub fn verified(&self) -> usize {
        self.paths.len()
    }

    pub fn get(&self, id: u64) -> Option<&str> {
        self.paths.get(&id).map(String::as_str)
    }
}
