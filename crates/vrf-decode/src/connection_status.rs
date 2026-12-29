#![forbid(unsafe_code)]

//! Sparse player connection edits. The extra observer slot is only
//! admitted with matching external evidence on the measured builds.

use crate::unique_net_id::{self, RiotUniqueNetId};
use std::fmt;
use vrf_base::{Cursor, Fault};

#[derive(Clone, Eq, PartialEq, Ord, PartialOrd)]
pub struct Subject([u8; 36]);

impl Subject {
    pub fn from_fstring(raw: &[u8], bits: u32) -> Result<Self, unique_net_id::Error> {
        unique_net_id::subject_string(raw, bits).copied().map(Self)
    }
    pub fn as_str(&self) -> &str {
        std::str::from_utf8(&self.0).expect("validated ASCII")
    }
    fn read(r: &mut Cursor<'_>) -> Result<Self, Error> {
        let mut buf = [0; 51];
        r.copy_bits_to(&mut buf, 408)?;
        Ok(Self(*unique_net_id::subject_bytes(&buf, 408)?))
    }
}

impl From<RiotUniqueNetId<'_>> for Subject {
    fn from(id: RiotUniqueNetId<'_>) -> Self {
        Self(
            id.subject()
                .as_bytes()
                .try_into()
                .expect("validated length"),
        )
    }
}

impl fmt::Debug for Subject {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Subject(<redacted>)")
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Delta {
    pub capacity: u8,
    pub changes: Vec<Change>,
}

#[derive(Clone, Debug, Eq, PartialEq, Default)]
pub struct Change {
    pub index: u8,
    pub subject: Option<Subject>,
    pub afk: Option<bool>,
    pub status: Option<u8>,
}

#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Bits(#[from] Fault),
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

fn limit(parent: u32) -> Result<u8, Error> {
    match parent {
        26 | 29 => Ok(10),
        47 | 50 => Ok(5),
        _ => Err(Error::Parent),
    }
}

pub fn decode(raw: &[u8], bits: u32, parent: u32) -> Result<Delta, Error> {
    read(raw, bits, parent, limit(parent)?)
}

pub fn decode_with_observer(
    raw: &[u8],
    bits: u32,
    parent: u32,
    build: &str,
    observer: RiotUniqueNetId<'_>,
) -> Result<Delta, Error> {
    if build != "++Ares-Core+release-13.04" || !matches!(parent, 29 | 47) {
        return Err(Error::Parent);
    }
    let extra = limit(parent)?;
    let delta = read(raw, bits, parent, extra + 1)?;
    for change in &delta.changes {
        let is_observer = change.subject.as_ref().map(Subject::as_str) == Some(observer.subject());
        let last = change.index == extra;
        let valid = change.afk == Some(false)
            && matches!((change.status, parent), (Some(4), _) | (Some(3), 47));
        if last != is_observer || (last && !valid) {
            return Err(Error::Value);
        }
    }
    Ok(delta)
}

pub fn decode_with_roster(
    raw: &[u8],
    bits: u32,
    parent: u32,
    build: &str,
    roster: &[RiotUniqueNetId<'_>],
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
    let delta = read(raw, bits, parent, limit(parent)? + 1)?;
    let mut seen = 0u16;
    for id in delta.changes.iter().filter_map(|v| v.subject.as_ref()) {
        let i = roster
            .iter()
            .position(|v| v.subject() == id.as_str())
            .ok_or(Error::Value)?;
        if seen & (1 << i) != 0 {
            return Err(Error::Value);
        }
        seen |= 1 << i;
    }
    Ok(delta)
}

fn key(r: &mut Cursor<'_>) -> Result<u32, Error> {
    r.read_minimal_int_packed()?.ok_or(Error::Layout)
}

fn read(raw: &[u8], bits: u32, parent: u32, max: u8) -> Result<Delta, Error> {
    if bits == 0 || !crate::is_zero_padded(raw, bits) {
        return Err(Error::Window);
    }
    let mut r = Cursor::with_bit_len(raw, bits.into())?;
    let capacity = key(&mut r)?;
    if !(1..=u32::from(max)).contains(&capacity) {
        return Err(Error::Layout);
    }
    let mut changes = Vec::new();
    let mut min = 0;
    while let Some(index) = key(&mut r)?.checked_sub(1) {
        if index < min || index >= capacity {
            return Err(Error::Layout);
        }
        min = index + 1;
        changes.push(change(&mut r, parent, index as u8)?);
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

fn change(r: &mut Cursor<'_>, parent: u32, index: u8) -> Result<Change, Error> {
    let mut item = Change {
        index,
        ..Default::default()
    };
    let mut last = parent;
    while let Some(h) = key(r)?.checked_sub(1) {
        if h <= last {
            return Err(Error::Layout);
        }
        last = h;
        match (h - parent, key(r)?) {
            (1, 408) => item.subject = Some(Subject::read(r)?),
            (2, 1) => item.afk = Some(r.read_bit()?),
            (3, 3) => {
                let status = r.read_bits(3)? as u8;
                if !(1..=4).contains(&status) {
                    return Err(Error::Value);
                }
                item.status = Some(status);
            }
            _ => return Err(Error::Layout),
        }
    }
    let measured = match (item.subject.is_some(), item.afk, item.status) {
        (_, Some(_), Some(_)) => true,
        (false, a, s) => a.is_some() || s.is_some(),
        (true, None, _) => matches!(parent, 26 | 29),
        (true, Some(_), None) => parent == 29,
    };
    measured.then_some(item).ok_or(Error::Layout)
}
