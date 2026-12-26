//! An opt-in view of the observed Riot `FUniqueNetIdRepl` representation.
//!
//! The returned account identifier is sensitive. Keep it local. No value
//! from this reader is added to the export, and neither diagnostics nor the
//! view's Debug implementation print the identifier.

use std::fmt;

/// A PlayerState account identifier borrowed from the original raw window.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct RiotUniqueNetId<'a>(&'a str);

impl<'a> RiotUniqueNetId<'a> {
    /// The account identifier, comparable to a separately replicated Subject.
    pub fn subject(self) -> &'a str {
        self.0
    }
}

impl fmt::Debug for RiotUniqueNetId<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RiotUniqueNetId(<redacted>)")
    }
}

/// Rejection of a PlayerState UniqueId. The source is never in the error.
#[derive(Debug, thiserror::Error, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    #[error("unsupported UniqueId framing or subsystem")]
    Framing,
    #[error("unsupported Riot account identifier shape")]
    Identifier,
}

/// Decode one complete PlayerState UniqueId (handle 20, checksum 1496955607).
/// The caller checks that the field belongs to the measured PlayerState
/// groups. Only the observed 408-bit uncompressed string form is supported.
pub fn decode(raw: &[u8], bit_count: u32) -> Result<RiotUniqueNetId<'_>, Error> {
    let bytes = subject_bytes(raw, bit_count)?;
    let value = std::str::from_utf8(bytes).map_err(|_| Error::Identifier)?;
    Ok(RiotUniqueNetId(value))
}

/// A connection-status change stores the validated ASCII bytes inline.
pub(crate) fn subject_bytes(raw: &[u8], bit_count: u32) -> Result<&[u8; 36], Error> {
    // Flags byte followed by two narrow FStrings. Both signed lengths
    // include their NUL. Check these before borrowing any identifier.
    if bit_count != 408
        || raw.len() != 51
        || raw[0] != 0xf8
        || raw[1..5] != 5_i32.to_le_bytes()
        || &raw[5..10] != b"Riot\0"
    {
        return Err(Error::Framing);
    }
    subject_string(&raw[10..], 328)
}

/// Both a PlayerState Subject and the second string in UniqueId use this
/// exact ASCII FString with the trailing NUL included in its length.
pub(crate) fn subject_string(raw: &[u8], bit_count: u32) -> Result<&[u8; 36], Error> {
    if bit_count != 328 || raw.len() != 41 || raw[..4] != 37_i32.to_le_bytes() || raw[40] != 0 {
        return Err(Error::Framing);
    }
    let identifier: &[u8; 36] = raw[4..40].try_into().map_err(|_| Error::Framing)?;
    for (index, byte) in identifier.iter().copied().enumerate() {
        let valid = match index {
            8 | 13 | 18 | 23 => byte == b'-',
            _ => byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte),
        };
        if !valid {
            return Err(Error::Identifier);
        }
    }
    Ok(identifier)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Vec<u8> {
        let mut bytes = vec![248];
        let fake = [8, 4, 4, 4, 12].map(|n| "a".repeat(n)).join("-");
        for value in ["Riot", &fake] {
            bytes.extend_from_slice(&((value.len() + 1) as i32).to_le_bytes());
            bytes.extend_from_slice(value.as_bytes());
            bytes.push(0);
        }
        bytes
    }

    #[test]
    fn borrows_only_the_account_string_and_redacts_debug() {
        let bytes = fixture();
        let id = decode(&bytes, 408).unwrap();
        let expected = &bytes[14..50];
        assert_eq!(id.subject().as_bytes(), expected);
        assert_eq!(id.subject().as_ptr(), expected.as_ptr());
        assert_eq!(format!("{id:?}"), "RiotUniqueNetId(<redacted>)");
    }

    #[test]
    fn standalone_subject_requires_the_exact_fstring_and_redacts_debug() {
        use crate::connection_status::Subject;

        let bytes = fixture();
        let raw = &bytes[10..];
        let subject = Subject::from_fstring(raw, 328).unwrap();
        assert_eq!(subject.as_str(), decode(&bytes, 408).unwrap().subject());
        assert_eq!(subject, Subject::from(decode(&bytes, 408).unwrap()));
        assert_eq!(format!("{subject:?}"), "Subject(<redacted>)");
        for bits in 0_u32..328 {
            assert_eq!(
                Subject::from_fstring(&raw[..bits.div_ceil(8) as usize], bits),
                Err(Error::Framing)
            );
        }
        assert_eq!(Subject::from_fstring(&bytes, 328), Err(Error::Framing));
        assert_eq!(Subject::from_fstring(raw, 329), Err(Error::Framing));
    }

    #[test]
    fn rejects_short_long_and_misaligned_windows() {
        let mut bytes = fixture();
        for n in 0..408_u32 {
            assert_eq!(
                decode(&bytes[..n.div_ceil(8) as usize], n),
                Err(Error::Framing)
            );
        }
        assert_eq!(decode(&bytes[..50], 408), Err(Error::Framing));
        bytes.push(0);
        for n in [408, 409, 416] {
            assert_eq!(decode(&bytes, n), Err(Error::Framing));
        }
    }

    #[test]
    fn checks_both_string_lengths_terminators_and_all_identifier_positions() {
        let mut bytes = fixture();
        for i in 0..bytes.len() {
            let old = bytes[i];
            bytes[i] = if old == b'-' { b'0' } else { 0xff };
            let expected = if (14..50).contains(&i) {
                Error::Identifier
            } else {
                Error::Framing
            };
            assert_eq!(decode(&bytes, 408), Err(expected), "byte {i}");
            bytes[i] = old;
        }
        for invalid in [b'g', b'A', 0, b' ', b'-'] {
            bytes[14] = invalid;
            assert_eq!(decode(&bytes, 408), Err(Error::Identifier));
        }
        for valid in [b'0', b'9', b'b', b'f'] {
            bytes[14] = valid;
            assert!(decode(&bytes, 408).is_ok());
        }
    }
}
