#![forbid(unsafe_code)]

//! Translate virtual chunk offsets into bounded, independent UCAS block reads.

use crate::{Result, package, toc::Toc};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

const LIMIT: u64 = 64 << 20;

// Keep the original spelling for case-sensitive copies of an installation.
pub type DataFiles = BTreeMap<OsString, Vec<PathBuf>>;

fn regular(path: &Path) -> Result<()> {
    let info = path
        .metadata()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if !info.is_file() {
        return Err(format!("{}: expected a regular file", path.display()));
    }
    Ok(())
}

pub struct Container {
    pub name: String,
    pub path: PathBuf,
    pub toc: Toc,
}

fn check_length(size: u64) -> Result<()> {
    if size > LIMIT {
        return Err(format!(
            "{size} bytes to assemble is over the {LIMIT}-byte limit"
        ));
    }
    Ok(())
}

fn buffer(size: usize) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(size)
        .map_err(|_| format!("cannot reserve {size} bytes"))?;
    bytes.resize(size, 0);
    Ok(bytes)
}

fn inflate(input: &[u8], size: usize) -> Result<Vec<u8>> {
    // Each block starts with a fresh decoder. Never expose partially decoded
    // bytes after a codec error, short write or unwind.
    guard_codec(|| {
        let mut source = input;
        let mut output = buffer(size)?;
        let n = oozextract::Extractor::new()
            .read(&mut source, &mut output)
            .map_err(|e| format!("{e:?}"))?;
        if n != size {
            return Err(format!("decompressed to {n} bytes, declares {size}"));
        }
        if !source.is_empty() {
            return Err(format!(
                "left {} of {} compressed bytes unread",
                source.len(),
                input.len()
            ));
        }
        Ok(output)
    })
}

pub(crate) fn guard_codec<T>(
    decode: impl FnOnce() -> Result<T> + std::panic::UnwindSafe,
) -> Result<T> {
    std::panic::catch_unwind(decode).unwrap_or_else(|cause| {
        let reason = cause
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| cause.downcast_ref::<&str>().copied())
            .unwrap_or("non-string panic payload");
        Err(format!("decoder panicked: {reason}"))
    })
}

impl Container {
    pub fn open(utoc: &Path, data: &DataFiles) -> Result<Self> {
        let prefix = utoc.display();
        regular(utoc)?;
        let bytes = std::fs::read(utoc).map_err(|e| format!("{prefix}: {e}"))?;
        let toc = Toc::parse(&bytes).map_err(|e| format!("{prefix}: {e}"))?;
        let expected = utoc.with_extension("ucas");
        let key = expected
            .file_name()
            .unwrap_or_default()
            .to_ascii_lowercase();
        let path = match data.get(&key).map(Vec::as_slice) {
            Some([only]) => only.clone(),
            Some(files) if !files.contains(&expected) => {
                return Err(format!("{prefix}: ambiguous .ucas file"));
            }
            // A missing UCAS is reported per package, when it is needed.
            _ => expected,
        };
        Ok(Self {
            name: utoc
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            path,
            toc,
        })
    }

    pub fn data(&self) -> Result<File> {
        regular(&self.path)?;
        File::open(&self.path).map_err(|e| format!("{}: {e}", self.path.display()))
    }

    fn block(&self, file: &mut (impl Read + Seek), i: usize) -> Result<Vec<u8>> {
        let name = &self.name;
        let b = self
            .toc
            .blocks
            .get(i)
            .ok_or_else(|| format!("{name}: block {i} out of range"))?;
        let mut raw = buffer(b.stored)?;
        file.seek(SeekFrom::Start(b.offset))
            .and_then(|_| file.read_exact(&mut raw))
            .map_err(|e| format!("{name}: block {i} at {}: {e}", b.offset))?;
        if b.method == 0 {
            if b.decoded != b.stored {
                return Err(format!(
                    "{name}: stored block {i} is {} bytes but declares {} uncompressed",
                    b.stored, b.decoded
                ));
            }
            return Ok(raw);
        }
        let codec = &self.toc.codecs[usize::from(b.method) - 1];
        if codec != "Oodle" {
            return Err(format!(
                "{name}: block {i} uses compression method {codec:?}, which this tool does not read"
            ));
        }
        inflate(&raw, b.decoded).map_err(|e| format!("{name}: block {i}: Oodle: {e}"))
    }

    /// A fixed prefix for the global map, or exactly the declared package
    /// header. Determine the latter size while consuming the first eight bytes.
    pub fn read(
        &self,
        data: &mut (impl Read + Seek),
        entry: usize,
        limit: Option<u64>,
    ) -> Result<Vec<u8>> {
        let chunk = self
            .toc
            .chunks
            .get(entry)
            .ok_or_else(|| format!("{}: chunk {entry} out of range", self.name))?;
        let stride = self.toc.stride;
        let mut at = chunk.start;
        let mut wanted = chunk.size.min(limit.unwrap_or(8));
        check_length(wanted)?;
        let mut summary = limit.is_none() && wanted == 8;
        let mut output = Vec::new();
        while (output.len() as u64) < wanted {
            let index = (at / stride) as usize;
            let mut pos = (at % stride) as usize;
            let decoded = self.block(data, index)?;
            let end = decoded.len().min(stride as usize);
            while pos < end {
                let size = (end - pos).min(wanted as usize - output.len());
                output.try_reserve(size).map_err(|_| {
                    format!(
                        "{}: cannot reserve {size} bytes for block {index}",
                        self.name
                    )
                })?;
                output.extend_from_slice(&decoded[pos..pos + size]);
                pos += size;
                at += size as u64;
                if summary && output.len() == 8 {
                    summary = false;
                    wanted = package::header_size(&output)? as u64;
                    if wanted > chunk.size {
                        return Err(format!(
                            "header size {wanted} exceeds the {}-byte chunk",
                            chunk.size
                        ));
                    }
                    check_length(wanted)?;
                }
                if output.len() >= wanted as usize {
                    output.truncate(wanted as usize);
                    return Ok(output);
                }
            }
            if decoded.len() != stride as usize {
                let need = stride.min(chunk.start + wanted - index as u64 * stride);
                return Err(format!(
                    "{}: block {index} needs {need} virtual bytes, decoded {}",
                    self.name,
                    decoded.len()
                ));
            }
        }
        Ok(output)
    }
}
