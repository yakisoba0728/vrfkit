#![forbid(unsafe_code)]

//! Recognition of an existing export, used before a native transaction
//! replaces the destination. Unknown members are ignored for compatibility.

use std::fmt;
use std::fs::{self, File};
use std::io::{self, BufReader, Read};
use std::marker::PhantomData;
use std::path::Path;

use serde::de::{IgnoredAny, MapAccess, Visitor, value::MapAccessDeserializer};
use serde::{Deserialize, Deserializer};

const LIMIT: u64 = 128 << 20;

#[derive(Deserialize)]
struct Prior {
    #[serde(rename = "source_file")]
    _file: String,
    #[serde(rename = "source_size_bytes")]
    _size: u64,
    #[serde(rename = "replay_build")]
    _build: String,
    #[serde(rename = "quality", deserialize_with = "named")]
    _quality: Quality,
    #[serde(rename = "net_field_export_groups")]
    _groups: Vec<IgnoredAny>,
}

#[derive(Deserialize)]
struct Quality {
    #[serde(rename = "movement_rows")]
    _rows: u64,
}

// A derived struct also accepts a positional sequence. Explicitly request a
// map so an unrelated array cannot authorize replacement of a directory.
fn named<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<T, D::Error> {
    struct Named<T>(PhantomData<T>);

    impl<'de, T: Deserialize<'de>> Visitor<'de> for Named<T> {
        type Value = T;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("an object with vrfkit metadata")
        }

        fn visit_map<M: MapAccess<'de>>(self, map: M) -> Result<T, M::Error> {
            T::deserialize(MapAccessDeserializer::new(map))
        }
    }

    d.deserialize_map(Named(PhantomData))
}

/// Check a candidate manifest. Directory identity, the input path, and
/// membership of the complete file set must also be checked by the publisher.
pub fn check_prior(path: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    #[cfg(windows)]
    let reparse = std::os::windows::fs::MetadataExt::file_attributes(&metadata) & 0x400 != 0;
    #[cfg(not(windows))]
    let reparse = false;
    if !metadata.is_file() || reparse {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a regular file",
        ));
    }
    let too_large = || io::Error::new(io::ErrorKind::InvalidData, "manifest exceeds 128 MiB");
    if metadata.len() > LIMIT {
        return Err(too_large());
    }
    let mut input = File::open(path)?.take(LIMIT + 1);
    let mut json = serde_json::Deserializer::from_reader(BufReader::new(&mut input));
    named::<_, Prior>(&mut json)
        .and_then(|_| json.end())
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    if input.limit() == 0 {
        return Err(too_large());
    }
    Ok(())
}
