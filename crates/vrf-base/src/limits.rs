#![forbid(unsafe_code)]

//! Wire limits and conversions between byte and bit counts.

use std::fmt;

/// Includes the optional terminator. Negative wire counts describe UTF-16 units.
pub const MAX_ARCHIVE_FSTRING_BYTES: i64 = 1 << 20;
/// Exclusive upper bound used by SerializeInt in a bunch header.
pub const MAX_PACKET_SIZE_BITS: u32 = 16_384;
pub const MAX_PACKET_SIZE_BYTES: i32 = (MAX_PACKET_SIZE_BITS / 8) as i32;
pub const MAX_GUID_COUNT: u32 = 2_048;
pub const MAX_ACTIVE_CHANNELS: usize = 4_096;
pub const MAX_ACTIVE_PARTIAL_BUNCHES: usize = 4_096;
pub const MAX_SINGLE_PARTIAL_BITS: usize = 256 * 1024 * 8;
pub const MAX_BUFFERED_PARTIAL_BITS: usize = 64 * 1024 * 1024 * 8;

/// A count in bits, independent of address width.
#[derive(Clone, Copy, Debug, Default, Eq, Ord, PartialEq, PartialOrd, Hash)]
#[repr(transparent)]
pub struct BitCount(pub u64);

impl BitCount {
    /// Smallest backing byte count that holds every bit.
    pub const fn bytes(self) -> ByteCount {
        ByteCount(self.0.div_ceil(8))
    }
}

/// A byte count on disk. Convert explicitly before indexing memory.
#[derive(Clone, Copy, Debug, Default, Eq, Ord, PartialEq, PartialOrd, Hash)]
#[repr(transparent)]
pub struct ByteCount(pub u64);

impl ByteCount {
    pub const fn bits(self) -> Option<BitCount> {
        match self.0.checked_mul(8) {
            Some(bits) => Some(BitCount(bits)),
            None => None,
        }
    }

    pub fn as_usize(self) -> Option<usize> {
        self.0.try_into().ok()
    }
}

/// Maximum encoded bytes accepted by a bounded read. Zero allows only EOF.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Hash)]
#[repr(transparent)]
pub struct ByteLimit(pub usize);

impl ByteLimit {
    pub const fn new(limit: usize) -> Self {
        Self(limit)
    }

    pub const fn get(self) -> usize {
        self.0
    }

    pub const fn remaining(self, used: usize) -> Option<usize> {
        self.0.checked_sub(used)
    }

    /// Check both address overflow and the quota before updating a counter.
    pub const fn checked_add(self, used: usize, extra: usize) -> Option<usize> {
        match used.checked_add(extra) {
            Some(sum) if sum <= self.0 => Some(sum),
            _ => None,
        }
    }
}

impl From<usize> for ByteLimit {
    fn from(limit: usize) -> Self {
        Self(limit)
    }
}

impl TryFrom<u64> for ByteLimit {
    type Error = std::num::TryFromIntError;

    fn try_from(limit: u64) -> Result<Self, Self::Error> {
        usize::try_from(limit).map(Self)
    }
}

impl fmt::Display for ByteLimit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}
