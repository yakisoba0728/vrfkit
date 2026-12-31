//! The observed code set is separate from the unsigned domain of each field.
//! Numeric FNames are rendered differently from their checksum spellings.

use crate::{enum_checksum, generated_name};
mod arrays;
mod context;
mod facts;
mod names;
pub use arrays::{CONTAINERS, ROOTS, container, container_matches, root};
pub use context::Projection;
pub use facts::{PARTICLES, SIGNATURES, Signature};
pub use names::candidates;

impl Signature {
    pub const fn rendered(&self) -> &'static str {
        match self.compatible_checksum {
            2250887200 => "200",
            1710918439 => "215",
            4109980037 => "216",
            965928656 => "241",
            _ => self.property,
        }
    }

    pub fn verifies(&self, name: &str) -> bool {
        let actual = if name == self.rendered() {
            self.property
        } else {
            name
        };
        let spelling = if self.generated {
            actual
                .strip_prefix(self.property)
                .is_some_and(|tail| generated_name(tail, "_"))
        } else {
            actual == self.property
        };
        spelling
            && enum_checksum(actual, self.cpp_type, self.parent, self.width)
                == Some(self.compatible_checksum)
    }

    pub fn accepts(&self, rendered: &str) -> bool {
        if self.generated {
            self.verifies(rendered)
        } else {
            self.rendered() == rendered
        }
    }

    pub fn observed(&self, code: u8) -> bool {
        self.codes.binary_search(&code).is_ok()
    }
}

use crate::pool::{SliceRef, StrRef, packed};

const fn observed_codes(range: SliceRef) -> &'static [u8] {
    range.get(&CODES)
}

packed!(PackedSignature => Signature {
    compatible_checksum: u32,
    property: StrRef => StrRef::get,
    cpp_type: StrRef => StrRef::get,
    parent: u32,
    width: u8,
    generated: bool,
    nested: bool,
    codes: SliceRef => observed_codes,
});

include!(concat!(env!("OUT_DIR"), "/signatures.rs"));

pub fn signature(crc: u32) -> Option<&'static Signature> {
    use std::sync::OnceLock;
    static CACHE: [OnceLock<Signature>; BY_CHECKSUM.len()] =
        [const { OnceLock::new() }; BY_CHECKSUM.len()];
    let i = BY_CHECKSUM
        .binary_search_by_key(&crc, |s| s.compatible_checksum)
        .ok()?;
    Some(CACHE[i].get_or_init(|| BY_CHECKSUM[i].expand()))
}

pub fn particle_variant(root: u32) -> Option<&'static Signature> {
    signature(PARTICLES.iter().find(|r| r.0 == root)?.2)
}

pub fn particle_time_dilation(root: u32) -> Option<&'static Signature> {
    signature(PARTICLES.iter().find(|r| r.0 == root)?.3)
}
