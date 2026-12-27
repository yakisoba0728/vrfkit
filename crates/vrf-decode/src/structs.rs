//! Sparse RepLayout arrays for rounds and economy.
//!
//! Supply a reader bounded to the blob and the group's member names indexed
//! by handle. Handles vary by build. An undeclared member fails the update.
//! Inline FName strings are limited to 1,024 bytes.
//!
//! - [`RoundResultLayout`] distinguishes both `EliminatedTeams` declarations
//!   and reads the nested `TeamResults` and raw `WinningTeamMode` from 13.09.
//! - [`decode_round_infos`] reads per-player credits and loadout values.
//! - [`decode_team_economy_declared`] reads `BombGameState.TeamEconomy`
//!   through 13.01. From 13.02 team state actors carry these updates.

mod framing;
mod round_infos;
mod round_results;
mod team_economy;

#[cfg(test)]
mod tests;

pub use round_infos::{PlayerRoundInfo, decode_round_infos};
pub use round_results::{
    AresRoundOutcome, AresTeamRole, EliminatedTeam, RoundResult, RoundResultLayout,
    RoundResultUpdate, TeamRoundResult, decode_round_results,
};
pub use team_economy::{TeamEconomyUpdate, decode_team_economy_declared};

/// Errors that can occur while decoding a struct-array blob.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StructBlobError {
    #[error("bit read: {0}")]
    BitIo(#[from] vrf_bitio::BitError),
    #[error("field decode: {0}")]
    Decode(#[from] crate::DecodeError),
    #[error("array count {count} exceeds maximum {max}")]
    ArrayCountTooLarge { count: u32, max: u32 },
    #[error("element index {index} >= declared count {count}")]
    IndexOutOfBounds { index: u32, count: u32 },
    #[error("field payload {bits} bits exceeds remaining {remaining}")]
    PayloadTooLarge { bits: u32, remaining: u64 },
    /// Nothing to select a member with.
    #[error("undeclared field handle {handle} in {context}")]
    UndeclaredHandle { handle: u32, context: &'static str },
    /// The shape a member takes when a build renames or adds it.
    #[error("unsupported member {name} (handle {handle}) in {context}")]
    UnsupportedMember {
        name: String,
        handle: u32,
        context: &'static str,
    },
    /// A second element would export a second row for one index.
    #[error("element index {index} is repeated in {context}")]
    DuplicateIndex { index: u32, context: &'static str },
    /// A second value would silently overwrite the first.
    #[error("member {name} (handle {handle}) is repeated in one element of {context}")]
    DuplicateMember {
        name: String,
        handle: u32,
        context: &'static str,
    },
    #[error("too many fields in element ({context})")]
    TooManyFields { context: &'static str },
    /// Reported, because `None` means "not sent".
    #[error("{enum_name} has no variant for value {value} in {context}")]
    UnknownEnumValue {
        enum_name: &'static str,
        value: u8,
        context: &'static str,
    },
    /// No bits, or more than a byte.
    #[error("{name} enum width {bits} is invalid in {context}")]
    InvalidEnumWidth {
        name: String,
        bits: u64,
        context: &'static str,
    },
    #[error("not fully consumed: {remaining} bits left")]
    NotFullyConsumed { remaining: u64 },
    /// The parent is aligned past the window whatever the member read, so
    /// only this check sees it.
    #[error("{name} (handle {handle}) left {remaining} of its {declared} bits unread in {context}")]
    MemberNotFullyConsumed {
        name: String,
        handle: u32,
        declared: u32,
        remaining: u64,
        context: &'static str,
    },
}

pub type Result<T> = core::result::Result<T, StructBlobError>;
