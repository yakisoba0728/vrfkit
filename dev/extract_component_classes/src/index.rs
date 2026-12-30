#![forbid(unsafe_code)]

//! IoStore v5 directory index. Paths are labels only. They never select a
//! filesystem destination. Traverse each reachable link at most once.

use crate::Result;
use crate::binary::Reader;

const END: u32 = u32::MAX;
const PATH_LIMIT: usize = 256 << 20;

struct Dir {
    name: u32,
    child: u32,
    sibling: u32,
    file: u32,
}

struct FileLink {
    name: u32,
    next: u32,
    entry: u32,
}

pub fn listing(bytes: &[u8]) -> Result<Vec<(String, u32)>> {
    if bytes.is_empty() {
        return Ok(Vec::new());
    }
    walk(bytes, PATH_LIMIT)
}

fn visit(seen: &mut [bool], index: u32, what: &str) -> Result<()> {
    let flag = seen
        .get_mut(index as usize)
        .ok_or_else(|| format!("directory index: {what} {index} out of range"))?;
    if std::mem::replace(flag, true) {
        return Err(format!(
            "directory index: {what} {index} visited more than once"
        ));
    }
    Ok(())
}

pub(crate) fn walk(bytes: &[u8], limit: usize) -> Result<Vec<(String, u32)>> {
    let mut r = Reader::new(bytes, "directory index");
    let mount = r.string()?;
    let nd = r.count(16)?;
    let mut directories = Vec::with_capacity(nd);
    for _ in 0..nd {
        directories.push(Dir {
            name: r.u32()?,
            child: r.u32()?,
            sibling: r.u32()?,
            file: r.u32()?,
        });
    }
    let nf = r.count(12)?;
    let mut files = Vec::with_capacity(nf);
    for _ in 0..nf {
        files.push(FileLink {
            name: r.u32()?,
            next: r.u32()?,
            entry: r.u32()?,
        });
    }
    let ns = r.count(4)?;
    let mut labels = Vec::with_capacity(ns);
    for _ in 0..ns {
        labels.push(r.string()?);
    }
    if r.left() != 0 {
        return Err(format!(
            "directory index: {} bytes left over after the string table",
            r.left()
        ));
    }
    if nd == 0 && nf == 0 {
        return Ok(Vec::new());
    }

    let mut budget = limit;
    let mut charge = |size| -> Result<()> {
        budget = budget
            .checked_sub(size)
            .ok_or_else(|| format!("directory index: paths exceed the {limit}-byte limit"))?;
        Ok(())
    };
    let label = |i: u32| {
        labels
            .get(i as usize)
            .ok_or_else(|| format!("directory index: name {i} out of range ({ns} strings)"))
    };
    let mut seen_dirs = vec![false; nd];
    let mut seen_files = vec![false; nf];
    visit(&mut seen_dirs, 0, "directory")?;
    if directories[0].sibling != END {
        return Err("directory index: the root has a sibling".into());
    }
    charge(mount.len())?;
    let mut pending = vec![(0, mount)];
    let mut paths = Vec::with_capacity(nf);
    while let Some((index, prefix)) = pending.pop() {
        let dir = &directories[index];
        let mut current = dir.file;
        while current != END {
            visit(&mut seen_files, current, "file")?;
            let f = &files[current as usize];
            let name = label(f.name)?;
            charge(prefix.len().saturating_add(name.len()))?;
            paths.push((format!("{prefix}{name}"), f.entry));
            current = f.next;
        }
        // Reverse just the newly added segment so siblings pop in list order.
        let first = pending.len();
        current = dir.child;
        while current != END {
            visit(&mut seen_dirs, current, "directory")?;
            let d = &directories[current as usize];
            if d.name == END {
                return Err(format!(
                    "directory index: child directory {current} has no name"
                ));
            }
            let name = label(d.name)?;
            charge(prefix.len().saturating_add(name.len()).saturating_add(1))?;
            pending.push((current as usize, format!("{prefix}{name}/")));
            current = d.sibling;
        }
        pending[first..].reverse();
    }
    if paths.len() != nf {
        return Err(format!(
            "directory index: walk reached {} of {nf} files",
            paths.len()
        ));
    }
    if let Some(i) = seen_dirs.iter().position(|seen| !seen) {
        return Err(format!("directory index: directory {i} is unreachable"));
    }
    Ok(paths)
}
