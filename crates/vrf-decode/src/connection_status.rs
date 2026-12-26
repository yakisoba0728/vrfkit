//! Opt-in reader for the raw `AllPlayersObfuscatedPlayerInformation` parent
//! array. The caller verifies the group, build, checksum, declarations and
//! identity resolution. No ordinary export uses this reader.
//!
//! The wire is the canonical LSB-first RepLayout property array observed on
//! parent handles 26 and 29 (BaseJanusPlayerState / BaseReplayPlayerState) and
//! 47 and 50 (OwnerExclusivePlayerInfo). A single observer checkpoint also
//! uses handle 29 with only a status member. Member offsets 1..=3 are the account
//! subject, the AFK flag and the connection status. A subject is sensitive.
//! Debug formatting and errors omit its contents.

use std::fmt;

use vrf_bitio::{BitError, BitReader};

use crate::{unique_net_id, wire::window};

#[cfg(test)]
mod tests;

/// A decoded account subject identifier, redacted in `Debug`.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Subject {
    value: [u8; 36],
}

impl Subject {
    /// Decode the measured standalone PlayerState `Subject` field. The caller
    /// checks the declaring group, handle and checksum. Only a complete narrow
    /// 328-bit FString with the observed identifier shape is accepted.
    pub fn from_fstring(raw: &[u8], bit_count: u32) -> Result<Self, unique_net_id::Error> {
        Ok(Self {
            value: *unique_net_id::subject_string(raw, bit_count)?,
        })
    }

    /// The account identifier, for comparison with a separately decoded one.
    pub fn as_str(&self) -> &str {
        std::str::from_utf8(&self.value).expect("Subject is validated ASCII")
    }
}

/// Copy a validated account out of a borrowed UniqueId window without
/// retaining the surrounding bytes or formatting an account string.
impl From<unique_net_id::RiotUniqueNetId<'_>> for Subject {
    fn from(id: unique_net_id::RiotUniqueNetId<'_>) -> Self {
        Self {
            value: id
                .subject()
                .as_bytes()
                .try_into()
                .expect("validated UniqueId has 36 ASCII bytes"),
        }
    }
}

impl fmt::Debug for Subject {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Subject(<redacted>)")
    }
}

/// One changed array slot, in wire order. Omitted members stay `None`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    /// Zero-based slot index within the array capacity.
    pub index: u8,
    /// Member offset 1, present only on routes that include it.
    pub subject: Option<Subject>,
    /// Member offset 2 (`bIsAfk`).
    pub afk: Option<bool>,
    /// Member offset 3 (`ConnectionStatus`), an uninterpreted code in 1..=4.
    pub status: Option<u8>,
}

/// A decoded parent array. Rejecting a malformed window yields no partial delta.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Delta {
    /// The array capacity, including any measured additional slot.
    pub capacity: u8,
    /// At least one changed slot, ordered by strictly increasing index.
    pub changes: Vec<Change>,
}

/// Reject the whole window on any malformed or unmeasured layout.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error(transparent)]
    Bits(#[from] BitError),
    #[error(transparent)]
    Subject(#[from] unique_net_id::Error),
    #[error("unmeasured parent handle")]
    Parent,
    #[error("invalid connection-status window")]
    Window,
    #[error("unexpected connection-status array layout")]
    Layout,
    #[error("invalid connection-status value")]
    Value,
}

const SUBJECT_BITS: u32 = 408;
const AFK_BITS: u32 = 1;
const STATUS_BITS: u32 = 3;

fn layout(parent: u32) -> Result<(u8, bool), Error> {
    match parent {
        26 | 29 => Ok((10, true)),
        47 | 50 => Ok((5, false)),
        _ => Err(Error::Parent),
    }
}

fn packed(r: &mut BitReader<'_>) -> Result<u32, Error> {
    r.read_minimal_int_packed()?.ok_or(Error::Layout)
}

fn read_subject(r: &mut BitReader<'_>) -> Result<Subject, Error> {
    let mut bytes = [0u8; 51];
    r.copy_bits_to(&mut bytes, u64::from(SUBJECT_BITS))?;
    let value = *unique_net_id::subject_bytes(&bytes, SUBJECT_BITS)?;
    Ok(Subject { value })
}

/// Decode one raw parent array window for the given zero-based parent handle.
///
/// The caller checks the group, build, checksum and declarations first. The
/// window must be exactly `bit_count` bits in `ceil(bit_count / 8)` bytes with
/// zero high padding, and the canonical array must consume all of them.
pub fn decode(raw: &[u8], bit_count: u32, parent: u32) -> Result<Delta, Error> {
    read(raw, bit_count, parent, false)
}

/// On 13.04 an independently verified observer can occupy one extra slot.
///
/// Supply the observer's UniqueId from the same stream and checkpoint after
/// checking its Subject against the observer actor and the player roster.
/// A sparse update can leave that slot untouched. Resolve it from earlier
/// writes on this actor, never from an unrelated snapshot.
pub fn decode_with_observer(
    raw: &[u8],
    bit_count: u32,
    parent: u32,
    build: &str,
    observer: unique_net_id::RiotUniqueNetId<'_>,
) -> Result<Delta, Error> {
    if build != "++Ares-Core+release-13.04" || !matches!(parent, 29 | 47) {
        return Err(Error::Parent);
    }
    let delta = read(raw, bit_count, parent, true)?;
    let (max_capacity, _) = layout(parent)?;
    for item in &delta.changes {
        let same = item
            .subject
            .as_ref()
            .is_some_and(|s| s.value == observer.subject().as_bytes());
        if item.index == max_capacity {
            if !same
                || item.afk != Some(false)
                || !matches!((parent, item.status), (_, Some(4)) | (47, Some(3)))
            {
                return Err(Error::Value);
            }
        } else if same {
            return Err(Error::Value);
        }
    }
    Ok(delta)
}

/// Some 13.02 and 13.05 replays have eleven distinct PlayerStates, one with no
/// observed body. Each explicit subject must match one of their UniqueIds.
/// Supply the independently verified roster for this stream and checkpoint.
/// Sparse changes still need the caller's per-actor slot history.
pub fn decode_with_roster(
    raw: &[u8],
    bit_count: u32,
    parent: u32,
    build: &str,
    roster: &[unique_net_id::RiotUniqueNetId<'_>],
) -> Result<Delta, Error> {
    if !matches!(
        build,
        "++Ares-Core+release-13.02" | "++Ares-Core+release-13.05"
    ) || !matches!(parent, 29 | 47)
    {
        return Err(Error::Parent);
    }
    if roster.len() != 11
        || roster
            .iter()
            .enumerate()
            .any(|(i, id)| roster[..i].contains(id))
    {
        return Err(Error::Value);
    }
    let delta = read(raw, bit_count, parent, true)?;
    let mut seen = [false; 11];
    for id in delta.changes.iter().filter_map(|c| c.subject.as_ref()) {
        let index = roster
            .iter()
            .position(|x| x.subject().as_bytes() == id.value)
            .ok_or(Error::Value)?;
        if seen[index] {
            return Err(Error::Value);
        }
        seen[index] = true;
    }
    Ok(delta)
}

fn read(raw: &[u8], bit_count: u32, parent: u32, extended: bool) -> Result<Delta, Error> {
    let (max_capacity, base) = layout(parent)?;
    if bit_count == 0 {
        return Err(Error::Window);
    }
    let mut r = window(raw, bit_count, Error::Window)?;
    let capacity = packed(&mut r)?;
    if capacity == 0 || capacity > u32::from(max_capacity) + u32::from(extended) {
        return Err(Error::Layout);
    }

    // The capacity and final terminator use 16 bits. Each changed slot
    // needs at least four packed bytes (index, handle, width, end) and a bit.
    let possible = bit_count.saturating_sub(16) / 33;
    let mut changes = Vec::with_capacity(capacity.min(possible) as usize);
    let mut previous_index = None;
    loop {
        let encoded_index = packed(&mut r)?;
        if encoded_index == 0 {
            break;
        }
        let index = encoded_index - 1;
        if index >= capacity || previous_index.is_some_and(|prev| index <= prev) {
            return Err(Error::Layout);
        }
        previous_index = Some(index);

        changes.push(read_change(&mut r, parent, base, index as u8)?);
    }
    if changes.is_empty() {
        return Err(Error::Layout);
    }
    if !r.at_end() {
        return Err(Error::Window);
    }
    Ok(Delta {
        capacity: capacity as u8,
        changes,
    })
}

/// Whether this set of present members was measured for `parent`. `mask` bit 0
/// is the subject, bit 1 AFK, bit 2 the status.
fn route_is_measured(parent: u32, base: bool, mask: u8) -> bool {
    matches!(mask, 0b111 | 0b010 | 0b100 | 0b110)
        || (base && matches!(mask, 0b001 | 0b101))
        || (parent == 29 && mask == 0b011)
}

/// One changed slot: fields under strictly increasing handles up to the element
/// terminator, after which the set of members present is checked.
fn read_change(r: &mut BitReader<'_>, parent: u32, base: bool, index: u8) -> Result<Change, Error> {
    let mut change = Change {
        index,
        subject: None,
        afk: None,
        status: None,
    };
    let mut mask = 0u8;
    let mut previous_handle = None;
    loop {
        let encoded_handle = packed(r)?;
        if encoded_handle == 0 {
            break;
        }
        let handle = encoded_handle - 1;
        if previous_handle.is_some_and(|prev| handle <= prev) {
            return Err(Error::Layout);
        }
        previous_handle = Some(handle);
        let offset = handle.checked_sub(parent).ok_or(Error::Layout)?;
        let width = packed(r)?;
        match (offset, width) {
            (1, SUBJECT_BITS) => change.subject = Some(read_subject(r)?),
            (2, AFK_BITS) => change.afk = Some(r.read_bit()?),
            (3, STATUS_BITS) => {
                let code = r.read_bits(STATUS_BITS)? as u8;
                if !(1..=4).contains(&code) {
                    return Err(Error::Value);
                }
                change.status = Some(code);
            }
            _ => return Err(Error::Layout),
        }
        mask |= 1u8 << (offset - 1);
    }
    if !route_is_measured(parent, base, mask) {
        return Err(Error::Layout);
    }
    Ok(change)
}
