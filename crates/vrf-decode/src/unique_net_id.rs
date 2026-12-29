#![forbid(unsafe_code)]

//! Borrowed, validated identifiers. Diagnostic formatting always redacts.

use std::fmt;

#[derive(Clone, Copy, Eq, PartialEq)]
pub struct RiotUniqueNetId<'a>(&'a str);

impl<'a> RiotUniqueNetId<'a> {
    pub fn subject(self) -> &'a str {
        self.0
    }
}

impl fmt::Debug for RiotUniqueNetId<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RiotUniqueNetId(<redacted>)")
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum Error {
    #[error("unsupported UniqueId framing or subsystem")]
    Framing,
    #[error("unsupported Riot account identifier shape")]
    Identifier,
}

pub fn decode(raw: &[u8], bit_count: u32) -> Result<RiotUniqueNetId<'_>, Error> {
    let id = subject_bytes(raw, bit_count)?;
    std::str::from_utf8(id)
        .map(RiotUniqueNetId)
        .map_err(|_| Error::Identifier)
}

pub(crate) fn subject_bytes(raw: &[u8], bits: u32) -> Result<&[u8; 36], Error> {
    let rest = raw
        .strip_prefix(b"\xf8\x05\0\0\0Riot\0")
        .ok_or(Error::Framing)?;
    subject_string(rest, bits.checked_sub(80).ok_or(Error::Framing)?)
}

pub(crate) fn subject_string(raw: &[u8], bits: u32) -> Result<&[u8; 36], Error> {
    let [37, 0, 0, 0, body @ .., 0] = raw else {
        return Err(Error::Framing);
    };
    if bits != 328 {
        return Err(Error::Framing);
    }
    let bytes: &[u8; 36] = body.try_into().map_err(|_| Error::Framing)?;
    let valid = bytes.iter().enumerate().all(|(i, b)| {
        if matches!(i, 8 | 13 | 18 | 23) {
            *b == b'-'
        } else {
            matches!(b,b'0'..=b'9'|b'a'..=b'f')
        }
    });
    valid.then_some(bytes).ok_or(Error::Identifier)
}
