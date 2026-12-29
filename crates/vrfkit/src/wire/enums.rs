//! Numeric enum codes in declared properties, RPC arguments and nested arrays.
//!
//! This projection works on a [`crate::ReplayRecords`] batch. It needs no
//! wire routes and never changes field values, including existing integers.
//! One source field can back several array members or a complete wire call.
//! A code verifies its own field, without claiming the entire RPC succeeded.
//! Individual fields can have a narrower scope than the decoder. For example,
//! MatchTimeoutState is measured at slot 73 on 13.02 and 74 on 13.04-13.05.
//!
//! ```no_run
//! use vrfkit::{ReplayRecords, wire::enums::{Decoder, Scope}};
//! fn inspect(branch: &str, packet: ReplayRecords<'_>) {
//!     let Some(decoder) = Decoder::for_branch(branch) else { return };
//!     for (row, result) in decoder.observations(packet, Scope::Main) {
//!         if let Ok(update) = result {
//!             for code in update.codes().filter(|c| !c.observed()) {
//!                 println!("row {row} {} {}", code.signature.cpp_type, code.value);
//!             }
//!         }
//!     }
//! }
//! ```

mod arrays;
mod context;
mod coverage;
mod signatures;
#[cfg(test)]
mod tests;

use crate::{FieldRecord, PacketSchema, ReplayRecords};
use smallvec::SmallVec;
use vrf_decode::replicated::ModifierLayout;
use vrf_decode::structs::RoundResultLayout;

pub use coverage::Coverage;
pub use signatures::{Signature, particle_time_dilation, particle_variant, signature};
pub use vrf_decode::continuous_effects::SnapshotScope as Scope;

/// All bits in one measured unsigned code, including any unseen value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Code {
    pub signature: &'static Signature,
    pub value: u8,
}

impl Code {
    #[must_use]
    pub fn observed(self) -> bool {
        self.signature.observed(self.value)
    }
}

/// One step down the declared arrays, outermost first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Element {
    pub array_handle: u32,
    pub index: u32,
}

/// One explicit member. Sparse omissions do not become zeroes.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Member {
    path: SmallVec<[Element; 5]>,
    pub handle: u32,
    pub code: Code,
}

impl Member {
    /// Array handles and zero-based transmitted element indices.
    #[must_use]
    pub fn path(&self) -> &[Element] {
        &self.path
    }
}

/// Complete enum projection for one field. An empty array result means
/// the update had no explicit enum members. Non-enum scalar siblings are
/// opaque. Success does not validate their contents.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Update {
    Direct(Code),
    Array(Vec<Member>),
}

impl Update {
    pub fn codes(&self) -> impl Iterator<Item = Code> + '_ {
        let (first, rest) = match self {
            Self::Direct(code) => (Some(*code), &[][..]),
            Self::Array(members) => (None, members.as_slice()),
        };
        first
            .into_iter()
            .chain(rest.iter().map(|member| member.code))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("no recognized checksum for the expected enum or array")]
    Unmatched,
    #[error("unmeasured enum owner, slot or stream")]
    Scope,
    #[error("missing or inconsistent live enum declaration")]
    Declaration,
    #[error("invalid enum width, padding or typed overlay")]
    Value,
    #[error("invalid enum array framing or unconsumed bits")]
    Framing,
    #[error("enum array exceeds the structural limits")]
    Limit,
}

impl From<vrf_bitio::BitError> for Error {
    fn from(_: vrf_bitio::BitError) -> Self {
        Self::Framing
    }
}

/// Branch-specific layouts with no retained replay state. Always use the
/// same packet's schema, separately for the main stream and each checkpoint.
#[derive(Debug, Clone, Copy)]
pub struct Decoder<'a> {
    version: &'a str,
    rounds: RoundResultLayout,
    modifiers: ModifierLayout,
    damage: Option<vrf_decode::damage_assists::Layout>,
}

impl<'a> Decoder<'a> {
    #[must_use]
    pub fn for_branch(branch: &'a str) -> Option<Self> {
        Some(Self {
            version: vrf_decode::measured_version(branch)?,
            rounds: RoundResultLayout::for_branch(branch)?,
            modifiers: ModifierLayout::for_branch(branch)?,
            damage: vrf_decode::damage_assists::Layout::for_branch(branch),
        })
    }

    /// The seven-bit `AbilityCastsThisRound[].Effects[].Statistic` descriptor.
    /// Its C++ spelling changed in 12.03. This selects the expected descriptor
    /// only. Use [`Self::decode`] to check the actual array and declarations.
    #[must_use]
    pub fn ability_statistic(self) -> &'static Signature {
        let crc = match self.version {
            "11.06" | "11.07" | "11.08" | "11.09" | "11.10" | "11.11" | "12.00" | "12.01"
            | "12.02" => 2_902_927_578,
            _ => 1_046_360_960,
        };
        signature(crc).expect("both statistic layouts are registered")
    }

    /// Decode one row with a measured declaration checksum. Unrelated rows
    /// return `None`. A refusal preserves the original row without publishing
    /// a prefix of an invalid array.
    pub fn decode(
        self,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        scope: Scope,
    ) -> Option<Result<Update, Error>> {
        let crc = row.compatible_checksum?;
        // Older inventory arrays carry component pointers. The codes are
        // separate properties on those components until the inline layout.
        if crc == 94312920 && self.modifiers == ModifierLayout::Components {
            return None;
        }
        let spec = signature(crc);
        if spec.is_none() && arrays::root(crc).is_none() {
            return None;
        }
        Some(self.project(schema, row, scope, spec))
    }

    /// Rows with recognized checksums in physical order, including refusals.
    /// Use [`Self::candidates`] to audit missing or changed checksums.
    pub fn observations(
        self,
        packet: ReplayRecords<'_>,
        scope: Scope,
    ) -> impl Iterator<Item = (usize, Result<Update, Error>)> {
        packet
            .fields
            .iter()
            .enumerate()
            .filter_map(move |(i, row)| self.decode(packet.schema, row, scope).map(|v| (i, v)))
    }

    fn project(
        self,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        scope: Scope,
        spec: Option<&'static Signature>,
    ) -> Result<Update, Error> {
        let field = schema.declaration(row).ok_or(Error::Declaration)?;
        if spec.is_some_and(|s| !s.nested && !s.accepts(field.name)) {
            return Err(Error::Declaration);
        }
        if !self.context(schema, row, field, scope) {
            return Err(Error::Scope);
        }
        if let Some(signature) = spec {
            if signature.nested {
                return Err(Error::Declaration);
            }
            let value =
                super::declarations::code(row, signature.width.into()).map_err(|_| Error::Value)?;
            return Ok(Update::Direct(Code { signature, value }));
        }
        if arrays::root(field.compatible_checksum) != Some(field.name) {
            return Err(Error::Declaration);
        }
        let group = schema.group(field.group_path).ok_or(Error::Declaration)?;
        arrays::decode(self, group, row, field, scope).map(Update::Array)
    }
}
